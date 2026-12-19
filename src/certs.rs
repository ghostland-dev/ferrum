//! Automatic certificates through the DNS-01 challenge.
//!
//! The certificate authority checks a TXT record under `_acme-challenge.<domain>` instead of
//! connecting to the server, so this works for wildcard names, behind load balancers and
//! for servers that aren't reachable from the internet. Records are set through the
//! Cloudflare API or through a program of your own (`ACME_DNS_HOOK`).
//!
//! Certificates are kept in `ACME_CACHE_DIR`, or in Redis with `ACME_STORE=redis`. In Redis,
//! one instance at a time holds a lock and talks to the certificate authority; every
//! instance serves the certificate it finds in the store, so a cluster asks for one
//! certificate, not one per instance.

use std::{
    fmt,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use arc_swap::ArcSwapOption;
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, ChallengeType, Identifier, NewAccount,
    NewOrder, OrderStatus, RetryPolicy,
};
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use tracing::{error, info, warn};

use crate::{
    config::{AcmeStore, Config, DnsProvider},
    keys::{sha256, to_hex},
    limits::Limits,
};

/// Serves whatever certificate the manager installed last.
#[derive(Default)]
pub struct Resolver {
    current: ArcSwapOption<CertifiedKey>,
}

impl fmt::Debug for Resolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Resolver")
    }
}

impl ResolvesServerCert for Resolver {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.current.load_full()
    }
}

/// A certificate chain and its key, as stored.
struct Bundle {
    pem: String,
    key: Arc<CertifiedKey>,
    not_before: u64,
    not_after: u64,
}

impl Bundle {
    fn parse(pem: &str) -> Result<Bundle, String> {
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem.as_bytes())
            .collect::<Result<_, _>>()
            .map_err(|e| format!("stored certificate: {e}"))?;
        let first = certs
            .first()
            .ok_or("stored certificate: no certificate found")?;
        let key = PrivateKeyDer::from_pem_slice(pem.as_bytes())
            .map_err(|e| format!("stored certificate key: {e}"))?;
        let (_, x509) = x509_parser::parse_x509_certificate(first)
            .map_err(|e| format!("stored certificate: {e}"))?;
        let validity = x509.validity();
        let (not_before, not_after) = (
            validity.not_before.timestamp().max(0) as u64,
            validity.not_after.timestamp().max(0) as u64,
        );
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let signing = provider
            .key_provider
            .load_private_key(key)
            .map_err(|e| format!("stored certificate key: {e}"))?;
        Ok(Bundle {
            pem: pem.to_string(),
            key: Arc::new(CertifiedKey::new(certs, signing)),
            not_before,
            not_after,
        })
    }

    /// Renew once two thirds of the lifetime have passed: 30 days before the end of a
    /// 90-day certificate, 2 days before the end of a 6-day one.
    fn renew_at(&self) -> u64 {
        self.not_before + (self.not_after.saturating_sub(self.not_before)) * 2 / 3
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Where the account and certificate are kept.
enum Store {
    Dir(PathBuf),
    Redis {
        limits: Arc<Limits>,
        instance: String,
    },
}

const REDIS_TIMEOUT: Duration = Duration::from_secs(3);
const LOCK_SECS: u64 = 600;

impl Store {
    fn describe(&self) -> &'static str {
        match self {
            Store::Dir(_) => "the cache folder",
            Store::Redis { .. } => "Redis",
        }
    }

    async fn conn(limits: &Limits) -> Result<redis::aio::ConnectionManager, String> {
        limits
            .redis()
            .ok_or_else(|| "not connected to Redis yet".to_string())
    }

    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        match self {
            Store::Dir(dir) => match std::fs::read_to_string(dir.join(name)) {
                Ok(s) => Ok(Some(s)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(format!("{}: {e}", dir.join(name).display())),
            },
            Store::Redis { limits, .. } => {
                let mut c = Self::conn(limits).await?;
                let mut cmd = redis::cmd("GET");
                cmd.arg(format!("{}acme:{name}", limits.prefix()));
                tokio::time::timeout(REDIS_TIMEOUT, cmd.query_async::<Option<String>>(&mut c))
                    .await
                    .map_err(|_| "Redis timed out".to_string())?
                    .map_err(|e| format!("Redis: {e}"))
            }
        }
    }

    async fn put(&self, name: &str, value: &str) -> Result<(), String> {
        match self {
            Store::Dir(dir) => {
                use std::io::Write;
                #[cfg(unix)]
                use std::os::unix::fs::OpenOptionsExt;
                let path = dir.join(name);
                let tmp = dir.join(format!(".{name}.tmp"));
                let mut opts = std::fs::OpenOptions::new();
                opts.write(true).create(true).truncate(true);
                #[cfg(unix)]
                opts.mode(0o600);
                let mut f = opts
                    .open(&tmp)
                    .map_err(|e| format!("{}: {e}", tmp.display()))?;
                f.write_all(value.as_bytes())
                    .and_then(|_| f.sync_all())
                    .map_err(|e| format!("{}: {e}", tmp.display()))?;
                std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
            }
            Store::Redis { limits, .. } => {
                let mut c = Self::conn(limits).await?;
                let mut cmd = redis::cmd("SET");
                cmd.arg(format!("{}acme:{name}", limits.prefix()))
                    .arg(value);
                tokio::time::timeout(REDIS_TIMEOUT, cmd.query_async::<()>(&mut c))
                    .await
                    .map_err(|_| "Redis timed out".to_string())?
                    .map_err(|e| format!("Redis: {e}"))
            }
        }
    }

    /// Only one instance orders a certificate at a time. The lock expires on its own if
    /// that instance dies.
    async fn lock(&self, id: &str) -> Result<bool, String> {
        let Store::Redis { limits, instance } = self else {
            return Ok(true);
        };
        let mut c = Self::conn(limits).await?;
        let mut cmd = redis::cmd("SET");
        cmd.arg(format!("{}acme:lock:{id}", limits.prefix()))
            .arg(instance)
            .arg("NX")
            .arg("EX")
            .arg(LOCK_SECS);
        let r = tokio::time::timeout(REDIS_TIMEOUT, cmd.query_async::<Option<String>>(&mut c))
            .await
            .map_err(|_| "Redis timed out".to_string())?
            .map_err(|e| format!("Redis: {e}"))?;
        Ok(r.is_some())
    }

    async fn unlock(&self, id: &str) {
        if let Store::Redis { limits, instance } = self {
            if let Ok(mut c) = Self::conn(limits).await {
                // Delete the lock only if it is still ours.
                let script = redis::Script::new(
                    "if redis.call('GET', KEYS[1]) == ARGV[1] then return redis.call('DEL', KEYS[1]) end return 0",
                );
                let mut inv = script.key(format!("{}acme:lock:{id}", limits.prefix()));
                inv.arg(instance);
                let _ = tokio::time::timeout(REDIS_TIMEOUT, inv.invoke_async::<i64>(&mut c)).await;
            }
        }
    }
}

/// A TXT record that was created and must be removed afterwards.
enum Record {
    Cloudflare { zone: String, id: String },
    Exec { name: String, value: String },
}

struct Dns {
    provider: DnsProvider,
    http: reqwest::Client,
}

impl Dns {
    async fn cloudflare(
        &self,
        req: reqwest::RequestBuilder,
        token: &str,
    ) -> Result<serde_json::Value, String> {
        let r = req
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| format!("Cloudflare API: {e}"))?;
        let status = r.status();
        let body = r
            .bytes()
            .await
            .map_err(|e| format!("Cloudflare API: {status}: {e}"))?;
        let v: serde_json::Value =
            serde_json::from_slice(&body).map_err(|e| format!("Cloudflare API: {status}: {e}"))?;
        if v["success"].as_bool() != Some(true) {
            return Err(format!("Cloudflare API: {status}: {}", v["errors"]));
        }
        Ok(v)
    }

    async fn set(&self, name: &str, value: &str) -> Result<Record, String> {
        match &self.provider {
            DnsProvider::Cloudflare { token, api } => {
                // The zone is the longest suffix of the name that Cloudflare knows.
                let labels: Vec<&str> = name.split('.').collect();
                let mut zone = None;
                for i in 1..labels.len().saturating_sub(1) {
                    let candidate = labels[i..].join(".");
                    let v = self
                        .cloudflare(
                            // Domain names only hold letters, digits, dots and dashes.
                            self.http.get(format!("{api}/zones?name={candidate}")),
                            token,
                        )
                        .await?;
                    if let Some(id) = v["result"][0]["id"].as_str() {
                        zone = Some(id.to_string());
                        break;
                    }
                }
                let zone = zone.ok_or_else(|| {
                    format!("Cloudflare API: no zone found for {name}; check the token's Zone:Read permission")
                })?;
                let v = self
                    .cloudflare(
                        self.http
                            .post(format!("{api}/zones/{zone}/dns_records"))
                            .header(reqwest::header::CONTENT_TYPE, "application/json")
                            .body(
                                serde_json::json!({
                                    "type": "TXT", "name": name, "content": value, "ttl": 60,
                                    "comment": "ACME challenge, removed by Ferrum"
                                })
                                .to_string(),
                            ),
                        token,
                    )
                    .await?;
                let id = v["result"]["id"]
                    .as_str()
                    .ok_or("Cloudflare API: no record id in the answer")?
                    .to_string();
                Ok(Record::Cloudflare { zone, id })
            }
            DnsProvider::Exec(hook) => {
                run_hook(hook, "set", name, value).await?;
                Ok(Record::Exec {
                    name: name.to_string(),
                    value: value.to_string(),
                })
            }
        }
    }

    async fn unset(&self, r: Record) {
        let res = match (&self.provider, r) {
            (DnsProvider::Cloudflare { token, api }, Record::Cloudflare { zone, id }) => self
                .cloudflare(
                    self.http
                        .delete(format!("{api}/zones/{zone}/dns_records/{id}")),
                    token,
                )
                .await
                .map(|_| ()),
            (DnsProvider::Exec(hook), Record::Exec { name, value }) => {
                run_hook(hook, "unset", &name, &value).await
            }
            _ => Ok(()),
        };
        if let Err(e) = res {
            warn!("could not remove an ACME challenge record: {e}");
        }
    }
}

async fn run_hook(hook: &PathBuf, action: &str, name: &str, value: &str) -> Result<(), String> {
    let out = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::process::Command::new(hook)
            .args([action, name, value])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| format!("ACME_DNS_HOOK {action} {name}: no answer after 120 s"))?
    .map_err(|e| format!("ACME_DNS_HOOK {}: {e}", hook.display()))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let err: String = err.trim().chars().take(300).collect();
        Err(format!(
            "ACME_DNS_HOOK {action} {name} failed ({}): {err}",
            out.status
        ))
    }
}

pub struct Manager {
    domains: Vec<String>,
    directory: String,
    contact: Vec<String>,
    ca_file: Option<PathBuf>,
    wait: Duration,
    dns: Dns,
    store: Store,
    resolver: Arc<Resolver>,
    /// Identifies this set of domains and this ACME server in the store.
    id: String,
    account_id: String,
    installed: Option<(String, u64)>,
}

#[derive(Debug)]
enum Failure {
    /// The store couldn't be read or written: retry soon.
    Store(String),
    /// The certificate authority or the DNS refused: retry slowly, rate limits apply.
    Issue(String),
}

impl Manager {
    pub fn new(
        cfg: &Config,
        limits: Arc<Limits>,
        instance: String,
    ) -> Result<(Manager, Arc<Resolver>), String> {
        let provider = cfg
            .acme_dns
            .clone()
            .ok_or("ACME_CHALLENGE=dns-01 needs ACME_DNS_PROVIDER")?;
        let store = match cfg.acme_store {
            AcmeStore::Dir => {
                std::fs::create_dir_all(&cfg.acme_cache).map_err(|e| {
                    format!(
                        "ACME_CACHE_DIR {}: {e} (it must be writable and persistent)",
                        cfg.acme_cache.display()
                    )
                })?;
                Store::Dir(cfg.acme_cache.clone())
            }
            AcmeStore::Redis => Store::Redis { limits, instance },
        };
        let mut domains = cfg.acme_domains.clone();
        domains.sort();
        let id = to_hex(&sha256(
            format!("{}\n{}", cfg.acme_directory, domains.join(",")).as_bytes(),
        ))[..16]
            .to_string();
        let account_id = to_hex(&sha256(
            format!("{}\n{}", cfg.acme_directory, cfg.acme_contact.join(",")).as_bytes(),
        ))[..16]
            .to_string();
        let resolver = Arc::new(Resolver::default());
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok((
            Manager {
                domains: cfg.acme_domains.clone(),
                directory: cfg.acme_directory.clone(),
                contact: cfg.acme_contact.clone(),
                ca_file: cfg.acme_ca_file.clone(),
                wait: cfg.acme_dns_wait,
                dns: Dns { provider, http },
                store,
                resolver: resolver.clone(),
                id,
                account_id,
                installed: None,
            },
            resolver,
        ))
    }

    /// Runs forever: loads the stored certificate, renews it when due, retries on errors.
    pub async fn run(mut self) {
        let names = self.domains.join(", ");
        let mut store_backoff = Duration::from_secs(2);
        let mut issue_backoff = Duration::from_secs(60);
        loop {
            let next = match self.step().await {
                Ok(d) => {
                    store_backoff = Duration::from_secs(2);
                    issue_backoff = Duration::from_secs(60);
                    d
                }
                Err(Failure::Store(e)) => {
                    warn!("automatic certificate for {names}: {e}");
                    let d = store_backoff;
                    store_backoff = (store_backoff * 2).min(Duration::from_secs(60));
                    d
                }
                Err(Failure::Issue(e)) => {
                    error!(
                        "automatic certificate for {names}: {e} (next attempt in {}s)",
                        issue_backoff.as_secs()
                    );
                    let d = issue_backoff;
                    issue_backoff = (issue_backoff * 2).min(Duration::from_secs(3600));
                    d
                }
            };
            tokio::time::sleep(next).await;
        }
    }

    fn install(&mut self, b: &Bundle) {
        self.resolver.current.store(Some(b.key.clone()));
        self.installed = Some((b.pem.clone(), b.renew_at()));
    }

    async fn step(&mut self) -> Result<Duration, Failure> {
        let names = self.domains.join(", ");
        let cert_name = format!("dns01-cert-{}.pem", self.id);
        if let Some(pem) = self.store.get(&cert_name).await.map_err(Failure::Store)? {
            if self.installed.as_ref().map(|(p, _)| p) != Some(&pem) {
                match Bundle::parse(&pem) {
                    Ok(b) => {
                        self.install(&b);
                        info!(
                            "certificate for {names} loaded from {}",
                            self.store.describe()
                        );
                    }
                    Err(e) => warn!("ignoring the stored certificate for {names}: {e}"),
                }
            }
        }
        let due = match &self.installed {
            Some((_, renew_at)) => now() >= *renew_at,
            None => true,
        };
        if due {
            if !self.store.lock(&self.id).await.map_err(Failure::Store)? {
                // Another instance is ordering it; pick it up from the store shortly.
                return Ok(Duration::from_secs(10));
            }
            let res = self.issue().await;
            self.store.unlock(&self.id).await;
            let pem = res.map_err(Failure::Issue)?;
            let b = Bundle::parse(&pem).map_err(Failure::Issue)?;
            self.store
                .put(&cert_name, &pem)
                .await
                .map_err(Failure::Store)?;
            self.install(&b);
            info!("certificate issued for {names}");
        }
        let renew_at = self.installed.as_ref().map(|(_, r)| *r).unwrap_or(0);
        // Check the store at least hourly, so renewals made by another instance are picked up.
        Ok(Duration::from_secs(
            renew_at.saturating_sub(now()).clamp(1, 3600),
        ))
    }

    async fn account(&self) -> Result<Account, String> {
        let builder = || match &self.ca_file {
            Some(p) => Account::builder_with_root(p).map_err(|e| format!("ACME_CA_FILE: {e}")),
            None => Account::builder().map_err(|e| e.to_string()),
        };
        let name = format!("dns01-account-{}.json", self.account_id);
        if let Some(json) = self.store.get(&name).await? {
            if let Ok(creds) = serde_json::from_str::<AccountCredentials>(&json) {
                return builder()?
                    .from_credentials(creds)
                    .await
                    .map_err(|e| format!("ACME account: {e}"));
            }
        }
        let contact: Vec<&str> = self.contact.iter().map(String::as_str).collect();
        let (account, creds) = builder()?
            .create(
                &NewAccount {
                    contact: &contact,
                    terms_of_service_agreed: true,
                    only_return_existing: false,
                },
                self.directory.clone(),
                None,
            )
            .await
            .map_err(|e| format!("ACME account: {e}"))?;
        let json = serde_json::to_string(&creds).map_err(|e| e.to_string())?;
        self.store.put(&name, &json).await?;
        Ok(account)
    }

    async fn issue(&self) -> Result<String, String> {
        let account = self.account().await?;
        let ids: Vec<Identifier> = self
            .domains
            .iter()
            .map(|d| Identifier::Dns(d.clone()))
            .collect();
        let mut order = account
            .new_order(&NewOrder::new(&ids))
            .await
            .map_err(|e| format!("new order: {e}"))?;

        // A wildcard and its base name share one record name with two values, so every
        // record is created before the certificate authority is asked to check any.
        let mut records = Vec::new();
        let res = async {
            let mut authz = order.authorizations();
            while let Some(a) = authz.next().await {
                let mut a = a.map_err(|e| format!("authorization: {e}"))?;
                match a.status {
                    AuthorizationStatus::Pending => {}
                    AuthorizationStatus::Valid => continue,
                    s => return Err(format!("authorization is {s:?}")),
                }
                let ch = a
                    .challenge(ChallengeType::Dns01)
                    .ok_or("the ACME server offered no dns-01 challenge")?;
                let Identifier::Dns(base) = ch.identifier().identifier else {
                    return Err("unexpected identifier".into());
                };
                let name = format!("_acme-challenge.{base}");
                records.push(
                    self.dns
                        .set(&name, &ch.key_authorization().dns_value())
                        .await?,
                );
            }
            tokio::time::sleep(self.wait).await;
            let mut authz = order.authorizations();
            while let Some(a) = authz.next().await {
                let mut a = a.map_err(|e| format!("authorization: {e}"))?;
                if a.status != AuthorizationStatus::Pending {
                    continue;
                }
                if let Some(mut ch) = a.challenge(ChallengeType::Dns01) {
                    ch.set_ready()
                        .await
                        .map_err(|e| format!("challenge: {e}"))?;
                }
            }
            let status = order
                .poll_ready(&RetryPolicy::new().timeout(Duration::from_secs(180)))
                .await
                .map_err(|e| format!("validation: {e}"))?;
            if status != OrderStatus::Ready {
                let detail = order
                    .state()
                    .error
                    .as_ref()
                    .map(|p| format!(": {p:?}"))
                    .unwrap_or_default();
                return Err(format!(
                    "the ACME server did not validate the TXT records (order {status:?}{detail})"
                ));
            }
            let key = order
                .finalize()
                .await
                .map_err(|e| format!("finalize: {e}"))?;
            let chain = order
                .poll_certificate(&RetryPolicy::new().timeout(Duration::from_secs(180)))
                .await
                .map_err(|e| format!("certificate: {e}"))?;
            Ok(format!("{key}{chain}"))
        }
        .await;
        for r in records {
            self.dns.unset(r).await;
        }
        res
    }
}
