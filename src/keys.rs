//! API keys: hashed at load time, compared in constant time, reloadable without restart.
//!
//! Keys come from `API_KEYS` / `ADMIN_KEYS` and from an optional `API_KEYS_FILE`:
//!
//! ```text
//! # name      key or sha256:<hex>                                    options
//! alice       3f6c0e...                                              rpm=120 tokens=1m/day spend=20/month
//! grafana     sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b...  role=admin
//! ```

use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{atomic::AtomicU64, Arc, Mutex},
};

use governor::{clock::DefaultClock, state::InMemoryState, state::NotKeyed, Quota, RateLimiter};
use sha2::{Digest, Sha256};

use crate::budget::{Budget, LocalUsage, SpendBudget};
use subtle::{ConditionallySelectable, ConstantTimeEq};

pub type DirectLimiter = RateLimiter<NotKeyed, InMemoryState, DefaultClock>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Admin,
}

#[derive(Default)]
pub struct KeyStats {
    pub requests: AtomicU64,
    pub rate_limited: AtomicU64,
    /// Tokens reported by backends for this key's requests.
    pub prompt_tokens: AtomicU64,
    pub completion_tokens: AtomicU64,
    /// Requests refused because the key's token budget was used up.
    pub budget_exceeded: AtomicU64,
    /// Tokens used in the current budget window, on this instance.
    pub budget_used: LocalUsage,
    /// Money spent by this key's requests, in nanos of the price currency.
    pub spend: AtomicU64,
    /// Requests refused because the key's spend budget was used up.
    pub spend_exceeded: AtomicU64,
    /// Nanos spent in the current spend budget window, on this instance.
    pub spend_used: LocalUsage,
}

#[derive(Clone)]
pub struct KeyEntry {
    pub name: Arc<str>,
    digest: [u8; 32],
    pub role: Role,
    /// Requests per minute, 0 = unlimited.
    pub rpm: u32,
    pub limiter: Option<Arc<DirectLimiter>>,
    pub budget: Option<Budget>,
    pub spend_budget: Option<SpendBudget>,
    pub stats: Arc<KeyStats>,
}

#[derive(Default)]
pub struct KeyStore {
    pub entries: Vec<KeyEntry>,
    pub has_admin: bool,
}

/// Raw key definition before hashing.
#[derive(Debug, PartialEq)]
pub struct KeyDef {
    pub name: String,
    pub digest: [u8; 32],
    pub role: Role,
    pub rpm: Option<u32>,
    pub budget: Option<Budget>,
    pub spend: Option<SpendBudget>,
}

pub fn sha256(b: &[u8]) -> [u8; 32] {
    Sha256::digest(b).into()
}

pub fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn from_hex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Turns `key` or `sha256:<hex>` into a digest.
fn digest_of(secret: &str) -> Result<[u8; 32], String> {
    match secret.strip_prefix("sha256:") {
        Some(h) => from_hex(&h.to_ascii_lowercase())
            .ok_or_else(|| "sha256: must be followed by 64 hex characters".to_string()),
        None if secret.len() < 16 => Err("key is shorter than 16 characters".into()),
        None => Ok(sha256(secret.as_bytes())),
    }
}

/// Parses the keys file format. Errors carry line numbers but never the key itself.
pub fn parse_file(text: &str) -> Result<Vec<KeyDef>, Vec<String>> {
    let mut defs = Vec::new();
    let mut errors = Vec::new();
    let mut names = std::collections::HashSet::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(name), Some(secret)) = (parts.next(), parts.next()) else {
            errors.push(format!(
                "line {}: expected `name key [role=admin] [rpm=N] [tokens=N/period] [spend=AMOUNT/period]`",
                n + 1
            ));
            continue;
        };
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        {
            errors.push(format!(
                "line {}: name may only use letters, digits, - _ .",
                n + 1
            ));
            continue;
        }
        if !names.insert(name.to_string()) {
            errors.push(format!("line {}: duplicate name {name:?}", n + 1));
            continue;
        }
        let digest = match digest_of(secret) {
            Ok(d) => d,
            Err(e) => {
                errors.push(format!("line {} ({name}): {e}", n + 1));
                continue;
            }
        };
        let mut def = KeyDef {
            name: name.into(),
            digest,
            role: Role::User,
            rpm: None,
            budget: None,
            spend: None,
        };
        for opt in parts {
            match opt.split_once('=') {
                Some(("role", "admin")) => def.role = Role::Admin,
                Some(("role", "user")) => def.role = Role::User,
                Some(("rpm", v)) => match v.parse() {
                    Ok(v) => def.rpm = Some(v),
                    Err(_) => errors.push(format!("line {} ({name}): invalid rpm {v:?}", n + 1)),
                },
                Some(("tokens", "none")) => def.budget = Some(Budget::NONE),
                Some(("tokens", v)) => match Budget::parse(v) {
                    Ok(b) => def.budget = Some(b),
                    Err(e) => errors.push(format!("line {} ({name}): {e}", n + 1)),
                },
                Some(("spend", "none")) => def.spend = Some(SpendBudget::NONE),
                Some(("spend", v)) => match SpendBudget::parse(v) {
                    Ok(b) => def.spend = Some(b),
                    Err(e) => errors.push(format!("line {} ({name}): {e}", n + 1)),
                },
                _ => errors.push(format!("line {} ({name}): unknown option {opt:?}", n + 1)),
            }
        }
        defs.push(def);
    }
    if errors.is_empty() {
        Ok(defs)
    } else {
        Err(errors)
    }
}

/// Definitions from `API_KEYS` (named key-1, key-2…) and `ADMIN_KEYS` (admin-1…).
pub fn env_defs(api: &[String], admin: &[String]) -> Result<Vec<KeyDef>, Vec<String>> {
    let mut defs = Vec::new();
    let mut errors = Vec::new();
    for (list, prefix, role) in [(api, "key", Role::User), (admin, "admin", Role::Admin)] {
        for (i, k) in list.iter().enumerate() {
            let name = format!("{prefix}-{}", i + 1);
            match digest_of(k) {
                Ok(digest) => defs.push(KeyDef {
                    name,
                    digest,
                    role,
                    rpm: None,
                    budget: None,
                    spend: None,
                }),
                Err(e) => errors.push(format!(
                    "{} entry {}: {e}",
                    if role == Role::Admin {
                        "ADMIN_KEYS"
                    } else {
                        "API_KEYS"
                    },
                    i + 1
                )),
            }
        }
    }
    if errors.is_empty() {
        Ok(defs)
    } else {
        Err(errors)
    }
}

/// Keeps counters and limiters alive across reloads, keyed by key name.
#[derive(Default)]
pub struct Registry {
    stats: Mutex<HashMap<String, Arc<KeyStats>>>,
    limiters: Mutex<HashMap<(String, u32), Arc<DirectLimiter>>>,
}

impl Registry {
    pub fn build(
        &self,
        defs: Vec<KeyDef>,
        default_rpm: u32,
        default_budget: Option<Budget>,
        default_spend: Option<SpendBudget>,
    ) -> KeyStore {
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        let mut lims = self.limiters.lock().unwrap_or_else(|e| e.into_inner());
        let entries: Vec<KeyEntry> = defs
            .into_iter()
            .map(|d| {
                let rpm = d.rpm.unwrap_or(default_rpm);
                let limiter = NonZeroU32::new(rpm).map(|n| {
                    lims.entry((d.name.clone(), rpm))
                        .or_insert_with(|| Arc::new(RateLimiter::direct(Quota::per_minute(n))))
                        .clone()
                });
                KeyEntry {
                    stats: stats.entry(d.name.clone()).or_default().clone(),
                    name: d.name.into(),
                    digest: d.digest,
                    role: d.role,
                    rpm,
                    limiter,
                    budget: match d.budget {
                        Some(b) if b == Budget::NONE => None,
                        Some(b) => Some(b),
                        None if d.role == Role::User => default_budget,
                        None => None,
                    },
                    spend_budget: match d.spend {
                        Some(b) if b == SpendBudget::NONE => None,
                        Some(b) => Some(b),
                        None if d.role == Role::User => default_spend,
                        None => None,
                    },
                }
            })
            .collect();
        let has_admin = entries.iter().any(|e| e.role == Role::Admin);
        KeyStore { entries, has_admin }
    }

    pub fn snapshot(&self) -> Vec<(String, Arc<KeyStats>)> {
        let mut v: Vec<_> = self
            .stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, s)| (k.clone(), s.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }
}

impl KeyStore {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn count(&self, role: Role) -> usize {
        self.entries.iter().filter(|e| e.role == role).count()
    }

    /// Finds the key matching `token`. The token is hashed, then compared against
    /// every stored digest in constant time; no early exit reveals which key matched.
    pub fn verify(&self, token: &[u8]) -> Option<&KeyEntry> {
        let d = sha256(token);
        let mut idx = u32::MAX;
        for (i, e) in self.entries.iter().enumerate() {
            idx.conditional_assign(&(i as u32), e.digest.ct_eq(&d));
        }
        self.entries.get(idx as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(text: &str) -> KeyStore {
        Registry::default().build(parse_file(text).unwrap(), 0, None, None)
    }

    #[test]
    fn plain_and_hashed_keys() {
        let hashed = to_hex(&sha256(b"0123456789abcdef-grafana"));
        let s = store(&format!(
            "# comment\nalice 0123456789abcdef-alice rpm=60\ngrafana sha256:{hashed} role=admin\n"
        ));
        assert_eq!(&*s.verify(b"0123456789abcdef-alice").unwrap().name, "alice");
        let g = s.verify(b"0123456789abcdef-grafana").unwrap();
        assert_eq!(g.role, Role::Admin);
        assert!(s.has_admin);
        assert!(s.verify(b"0123456789abcdef-alic").is_none());
        assert!(s.verify(b"").is_none());
        assert_eq!(s.entries[0].rpm, 60);
        assert!(s.entries[0].limiter.is_some());
    }

    #[test]
    fn file_errors_never_echo_the_key() {
        let errs = parse_file(
            "bob s3cr3tv4lu3\nbob 0123456789abcdef-x\nx sha256:zz\ny 0123456789abcdef-y foo=1",
        )
        .unwrap_err();
        assert_eq!(errs.len(), 4, "{errs:?}");
        assert!(errs.iter().all(|e| !e.contains("s3cr3tv4lu3")));
    }

    #[test]
    fn token_budgets() {
        let r = Registry::default();
        let defs = parse_file(
            "a 0123456789abcdef-1 tokens=2m/month\nb 0123456789abcdef-2\nc 0123456789abcdef-3 tokens=none",
        )
        .unwrap();
        let s = r.build(defs, 0, Budget::parse("1k/day").ok(), None);
        assert_eq!(s.entries[0].budget.unwrap().to_string(), "2000000/month");
        assert_eq!(s.entries[1].budget.unwrap().to_string(), "1000/day");
        assert!(s.entries[2].budget.is_none());
        assert!(parse_file("a 0123456789abcdef-1 tokens=5/year").is_err());
    }

    #[test]
    fn spend_budgets() {
        let r = Registry::default();
        let defs = parse_file(
            "a 0123456789abcdef-1 spend=50/month\nb 0123456789abcdef-2\nc 0123456789abcdef-3 spend=none\nd 0123456789abcdef-4 role=admin",
        )
        .unwrap();
        let s = r.build(defs, 0, None, SpendBudget::parse("2.5/day").ok());
        assert_eq!(s.entries[0].spend_budget.unwrap().to_string(), "50/month");
        assert_eq!(s.entries[1].spend_budget.unwrap().nanos, 2_500_000_000);
        assert!(s.entries[2].spend_budget.is_none());
        assert!(
            s.entries[3].spend_budget.is_none(),
            "admin keys have no budget"
        );
        assert!(parse_file("a 0123456789abcdef-1 spend=lots").is_err());
    }

    #[test]
    fn duplicate_names_rejected() {
        assert!(parse_file("a 0123456789abcdef-1\na 0123456789abcdef-2").is_err());
    }

    #[test]
    fn env_keys_are_named() {
        let defs = env_defs(
            &["0123456789abcdef-1".into()],
            &["0123456789abcdef-2".into()],
        )
        .unwrap();
        let s = Registry::default().build(defs, 30, Budget::parse("100/day").ok(), None);
        assert_eq!(&*s.entries[0].name, "key-1");
        assert_eq!(s.entries[1].role, Role::Admin);
        assert_eq!(s.entries[0].rpm, 30);
        assert_eq!(s.entries[0].budget.unwrap().tokens, 100);
        assert!(s.entries[1].budget.is_none(), "admin keys have no budget");
        assert!(env_defs(&["short".into()], &[]).is_err());
    }

    #[test]
    fn stats_survive_reload() {
        let r = Registry::default();
        let a = r.build(parse_file("a 0123456789abcdef-1").unwrap(), 0, None, None);
        a.entries[0]
            .stats
            .requests
            .fetch_add(5, std::sync::atomic::Ordering::Relaxed);
        let b = r.build(parse_file("a 0123456789abcdef-9").unwrap(), 0, None, None);
        assert_eq!(
            b.entries[0]
                .stats
                .requests
                .load(std::sync::atomic::Ordering::Relaxed),
            5
        );
    }
}
