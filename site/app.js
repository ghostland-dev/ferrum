(() => {
  "use strict";
  const $ = (s, el = document) => el.querySelector(s);
  const $$ = (s, el = document) => [...el.querySelectorAll(s)];
  const h = (tag, attrs = {}, ...kids) => {
    const el = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (k === "class") el.className = v;
      else if (k === "text") el.textContent = v;
      else if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
      else el.setAttribute(k, v);
    }
    for (const kid of kids) if (kid != null) el.append(kid);
    return el;
  };
  const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;

  /* ───────── theme ───────── */
  $("#theme").addEventListener("click", () => {
    const root = document.documentElement;
    const dark = root.dataset.theme ? root.dataset.theme === "dark" : matchMedia("(prefers-color-scheme: dark)").matches;
    root.dataset.theme = dark ? "light" : "dark";
    try { localStorage.setItem("ferrum-theme", root.dataset.theme); } catch (_) {}
    requestAnimationFrame(drawWires);
  });

  /* ───────── copy buttons ───────── */
  document.addEventListener("click", async (e) => {
    const b = e.target.closest(".copy");
    if (!b) return;
    const text = document.getElementById(b.dataset.copy).textContent;
    try { await navigator.clipboard.writeText(text); } catch (_) {
      const t = h("textarea"); t.value = text; document.body.append(t); t.select(); document.execCommand("copy"); t.remove();
    }
    b.textContent = "Copied"; b.classList.add("done");
    setTimeout(() => { b.textContent = "Copy"; b.classList.remove("done"); }, 1400);
  });

  /* ───────── tabs helper ───────── */
  function tabs(container, items, onSelect, initial = 0) {
    const btns = items.map((it, i) => h("button", { type: "button", role: "tab", "aria-selected": "false", text: it.label, onclick: () => select(i) }));
    container.replaceChildren(...btns);
    function select(i) {
      btns.forEach((b, j) => b.setAttribute("aria-selected", String(i === j)));
      onSelect(items[i], i);
    }
    select(initial);
    return select;
  }

  /* ───────── hero terminal ───────── */
  const term = $("#term");
  const script = [
    ["c", "# two GPU backends, one of them is down\n"],
    ["p", "$ "], ["t", "UPSTREAM_URLS=http://gpu1:8000,http://gpu2:8000 API_KEYS=$KEY ./ferrum\n", 18],
    ["g", "INFO Ferrum 0.6.0 listening on http://0.0.0.0:8080 with 2 backend(s), 0 model route(s), 1 key(s)\n\n"],
    ["p", "$ "], ["t", 'curl -N localhost:8080/v1/chat/completions -H "Authorization: Bearer $KEY" \\\n    -d \'{"model":"llama3","stream":true,"messages":[...]}\'\n', 14],
    ["c", "ERROR backend http://gpu1:8000 unreachable: connection refused\n"],
    ["", 'data: {"delta":"Rust"}\n', 0, 260], ["", 'data: {"delta":" is"}\n', 0, 160], ["", 'data: {"delta":" memory"}\n', 0, 160],
    ["", 'data: {"delta":"-safe"}\n', 0, 160], ["", 'data: {"delta":" and"}\n', 0, 160], ["", 'data: {"delta":" fast."}\n', 0, 160],
    ["", "data: [DONE]\n", 0, 200],
    ["c", "\n# the client never saw the failure\n"],
  ];
  async function runTerm() {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    for (;;) {
      term.replaceChildren();
      const cursor = h("span", { class: "cursor" });
      term.append(cursor);
      for (const [cls, text, typeMs = 0, pause = 120] of script) {
        const span = h("span", cls ? { class: cls } : {});
        term.insertBefore(span, cursor);
        if (typeMs && !reduced) {
          for (const ch of text) { span.textContent += ch; await sleep(typeMs); }
        } else span.textContent = text;
        await sleep(reduced ? 0 : pause);
      }
      if (reduced) return;
      await sleep(5000);
    }
  }
  runTerm();

  /* ───────── use cases ───────── */
  const useCases = [
    { label: "Chat app + model", title: "Ship a chat app and its model together",
      text: "Your front-end build goes in public/, Ollama runs next to Ferrum, and only Ferrum publishes a port. One compose file, one entry point.",
      points: ["SPA fallback for client-side routing", "Ollama never reachable without a key", "Tokens stream straight to the browser"],
      flow: ["Browser", "Ferrum", "Ollama"],
      code: "export API_KEYS=$(openssl rand -hex 32)\ndocker compose up -d --build\ndocker compose exec ollama ollama pull llama3" },
    { label: "GPU pool", title: "One endpoint for a pool of GPU servers",
      text: "Spread requests over several vLLM nodes by current load. When one restarts or runs out of memory, traffic moves to the others and comes back when its health check passes.",
      points: ["Least-connections suits requests of very different lengths", "Active health checks, no user request wasted", "Time to first token per backend in Prometheus"],
      flow: ["Apps", "Ferrum", "vLLM ×3"],
      code: "UPSTREAM_URLS=http://gpu1:8000,http://gpu2:8000,http://gpu3:8000 \\\nLB_STRATEGY=least_conn \\\nHEALTH_CHECK_INTERVAL_SECS=5 HEALTH_CHECK_PATH=/health \\\nAPI_KEYS_FILE=/etc/ferrum/keys ./ferrum" },
    { label: "Model routes", title: "Several models behind one URL",
      text: "Clients keep one base URL and pick a model as usual. Ferrum reads the model field and sends the request to the servers that run it. Unknown models can be refused with an OpenAI-style 404.",
      points: ["Exact names or prefixes like text-embedding-*", "Failover stays inside the model's pool", "Routes file reloaded live, counters kept"],
      flow: ["Apps", "Ferrum", "GPU / CPU pools"],
      code: "UPSTREAM_URLS=http://small:11434 \\\nMODEL_ROUTES=\"llama3.1:70b http://gpu1:8000,http://gpu2:8000;\n  text-embedding-* http://cpu1:8000\" \\\nMODEL_ROUTES_STRICT=true ./ferrum" },
    { label: "Team gateway", title: "Give every team its own key and quota",
      text: "Most model servers have no authentication. Put Ferrum in front: each team or service gets a named key and a quota, Grafana shows how many tokens each one uses, and you revoke a key without a restart.",
      points: ["Keys stored as SHA-256 hashes", "Quotas per key, shared across instances with Redis", "Prompt and completion tokens per key in Prometheus"],
      flow: ["Teams", "Ferrum", "Models"],
      code: "# /etc/ferrum/keys  (ferrum hash-key prints the sha256)\nweb-app     sha256:9f86d081884c7d65...   rpm=600\ndata-team   sha256:60303ae22b998861...   rpm=120\nprometheus  sha256:fd61a03af4f77d87...   role=admin" },
    { label: "Cluster", title: "Run it as a highly available cluster",
      text: "Three or more replicas behind a load balancer, limits shared through Redis, keys and backends mounted from a Secret and a ConfigMap and reloaded live, rolling updates without dropped requests.",
      points: ["/readyz turns 503 while draining", "PodDisruptionBudget and autoscaler included", "OpenTelemetry traces from the ingress to vLLM"],
      flow: ["Ingress", "Ferrum ×3", "vLLM"],
      code: "kubectl apply -k deploy/kubernetes\n# or\nhelm install ferrum deploy/helm/ferrum \\\n  --set keys.existingSecret=ferrum-keys \\\n  --set autoscaling.enabled=true" },
    { label: "Static site", title: "A hardened static server with automatic HTTPS",
      text: "No AI at all? Ferrum is still a fast static and SPA server with strict security headers on every response, and certificates from Let's Encrypt renewed on their own.",
      points: ["gzip, brotli and zstd, plus precompressed .gz and .br files", "CSP, HSTS, X-Frame-Options, nosniff by default", "HTTP/2, certificates issued and renewed through ACME"],
      flow: ["Browser", "Ferrum", "./dist"],
      code: "PUBLIC_DIR=./dist \\\nACME_DOMAINS=www.example.com \\\nACME_CONTACT=you@example.com \\\nACME_CACHE_DIR=/var/lib/ferrum/acme \\\nBIND=0.0.0.0:443 ./ferrum" },
  ];
  tabs($("#uc-tabs"), useCases, (u) => {
    const flow = h("div", { class: "flow" });
    u.flow.forEach((f, i) => { if (i) flow.append(h("i", { text: "→" })); flow.append(h("span", { class: i === 1 ? "f" : "", text: f })); });
    $("#uc-panel").replaceChildren(
      h("div", {}, h("h3", { text: u.title }), h("p", { text: u.text }), h("ul", {}, ...u.points.map((p) => h("li", { text: p })))),
      h("div", {}, flow, h("pre", {}, h("code", { text: u.code }))),
    );
  });

  /* ───────── failover simulator ───────── */
  const sim = {
    backends: [
      { name: "gpu-1", url: "http://gpu1:8000" },
      { name: "gpu-2", url: "http://gpu2:8000" },
      { name: "gpu-3", url: "http://gpu3:8000" },
    ].map((b) => ({ ...b, up: true, downUntil: 0, streams: new Set() })),
    rr: 0, id: 0, cooldown: 10000, auto: null,
    st: { req: 0, ok: 0, fo: 0, bad: 0 },
  };
  const bWrap = $("#sim-backends");
  const svg = $("#sim-wires");
  const NS = "http://www.w3.org/2000/svg";
  sim.backends.forEach((b, i) => {
    b.el = h("button", { type: "button", class: "node backend", "aria-label": `Toggle ${b.name}`, onclick: () => toggle(i) },
      h("div", { class: "bn" }, h("span", { class: "dot" }), b.name),
      h("div", { class: "bs" }),
      h("div", { class: "bar" }, h("i")));
    bWrap.append(b.el);
  });
  const now = () => performance.now();
  const paused = (b) => b.downUntil > now();

  function log(cls, msg) {
    const li = h("li", { class: cls, text: msg });
    const box = $("#sim-log");
    box.prepend(li);
    while (box.children.length > 60) box.lastChild.remove();
  }
  function stats() {
    $("#st-req").textContent = sim.st.req; $("#st-ok").textContent = sim.st.ok;
    $("#st-fo").textContent = sim.st.fo; $("#st-502").textContent = sim.st.bad;
  }
  function renderBackends() {
    const t = now();
    for (const b of sim.backends) {
      const p = paused(b);
      b.el.classList.toggle("down", !b.up);
      b.el.classList.toggle("paused", b.up && p);
      let s;
      if (!b.up) s = p ? `down, paused ${Math.ceil((b.downUntil - t) / 1000)}s` : "down, not detected yet";
      else if (p) s = `up, paused ${Math.ceil((b.downUntil - t) / 1000)}s`;
      else s = `up, ${b.streams.size} stream${b.streams.size === 1 ? "" : "s"}`;
      $(".bs", b.el).textContent = s;
      $(".bar i", b.el).style.width = p ? `${((b.downUntil - t) / sim.cooldown) * 100}%` : "0";
    }
  }
  setInterval(renderBackends, 200);

  let wires = [];
  function center(el, side) {
    const r = el.getBoundingClientRect(), s = svg.getBoundingClientRect();
    return { x: (side === "l" ? r.left : r.right) - s.left, y: r.top + r.height / 2 - s.top };
  }
  function drawWires() {
    svg.replaceChildren();
    const client = $(".node.client"), fer = $(".node.ferrum");
    const mk = (a, b) => {
      const p = document.createElementNS(NS, "path");
      const mx = (a.x + b.x) / 2;
      p.setAttribute("d", `M${a.x},${a.y} C${mx},${a.y} ${mx},${b.y} ${b.x},${b.y}`);
      svg.append(p);
      return p;
    };
    const cw = mk(center(client, "r"), center(fer, "l"));
    wires = sim.backends.map((b) => mk(center(fer, "r"), center(b.el, "l")));
    wires.client = cw;
    sim.backends.forEach((b, i) => wires[i].classList.toggle("dead", !b.up));
  }
  addEventListener("resize", drawWires);
  requestAnimationFrame(drawWires);

  function travel(path, { from = 0, to = 1, ms = 300, cls = "" } = {}) {
    return new Promise((res) => {
      if (!path || reduced) return res();
      const c = document.createElementNS(NS, "circle");
      c.setAttribute("r", "5"); if (cls) c.setAttribute("class", cls);
      svg.append(c);
      const len = path.getTotalLength(), t0 = now();
      (function step() {
        const k = Math.min(1, (now() - t0) / ms);
        const pt = path.getPointAtLength(len * (from + (to - from) * k));
        c.setAttribute("cx", pt.x); c.setAttribute("cy", pt.y);
        if (k < 1) requestAnimationFrame(step); else { c.remove(); res(); }
      })();
    });
  }

  function toggle(i) {
    const b = sim.backends[i];
    b.up = !b.up;
    if (wires[i]) wires[i].classList.toggle("dead", !b.up);
    if (!b.up) {
      log("bad", `✕ ${b.name} taken down`);
      for (const s of b.streams) s.cut = true;
    } else log("mu", `↺ ${b.name} back up (Ferrum retries it once the cooldown ends)`);
    renderBackends();
  }

  async function send() {
    const id = ++sim.id;
    sim.st.req++; stats();
    await travel(wires.client, { ms: 220 });
    const n = sim.backends.length, start = sim.rr++, t = now();
    const order = [...Array(n).keys()].map((i) => (start + i) % n);
    order.sort((a, b) => Number(sim.backends[a].downUntil > t) - Number(sim.backends[b].downUntil > t));
    for (let pos = 0; pos < order.length; pos++) {
      const i = order[pos], b = sim.backends[i], last = pos === order.length - 1;
      if (!b.up) {
        await travel(wires[i], { to: 0.75, ms: 260, cls: "bad" });
        b.downUntil = now() + sim.cooldown;
        if (!last) { sim.st.fo++; log("fo", `#${id} ${b.name} unreachable → paused, failing over`); }
        else log("bad", `#${id} ${b.name} unreachable (last candidate)`);
        stats(); renderBackends();
        continue;
      }
      await travel(wires[i], { ms: 260 });
      const s = { cut: false };
      b.streams.add(s);
      wires[i].classList.add("hot");
      log("mu", `#${id} streaming from ${b.name}…`);
      for (let k = 0; k < 5 && !s.cut; k++) await travel(wires[i], { from: 1, to: 0, ms: 300 });
      b.streams.delete(s);
      if (![...b.streams].length) wires[i].classList.remove("hot");
      if (s.cut) { log("bad", `#${id} stream cut mid-response, not replayed (tokens already sent)`); }
      else { sim.st.ok++; log("ok", `#${id} 200 served by ${b.name}`); }
      stats(); renderBackends();
      return;
    }
    sim.st.bad++; stats();
    log("bad", `#${id} 502 upstream unavailable`);
  }

  $("#sim-send").addEventListener("click", send);
  $("#sim-auto").addEventListener("click", (e) => {
    const on = !sim.auto;
    e.currentTarget.setAttribute("aria-pressed", String(on));
    e.currentTarget.textContent = `Auto traffic: ${on ? "on" : "off"}`;
    if (on) { send(); sim.auto = setInterval(send, 900); } else { clearInterval(sim.auto); sim.auto = null; }
  });
  $("#sim-cool").addEventListener("input", (e) => {
    sim.cooldown = e.target.value * 1000;
    $("#sim-cool-v").textContent = `${e.target.value} s`;
  });
  log("mu", "Ready. Send a request, then click a backend to break it.");
  renderBackends();

  /* ───────── configuration generator ───────── */
  const form = $("#cfg");
  const DEF = { BIND: "0.0.0.0:8080", PUBLIC_DIR: "public", RATE_LIMIT_RPS: "20", BACKEND_COOLDOWN_SECS: "10", MAX_CONCURRENCY: "1024", MAX_BODY_BYTES: "10485760", RUST_LOG: "info", TRUST_PROXY: "false",
    LB_STRATEGY: "round_robin", HEALTH_CHECK_INTERVAL_SECS: "0", HEALTH_CHECK_PATH: "/", KEY_RATE_LIMIT_RPM: "0", DRAIN_SECS: "0", LOG_FORMAT: "text", OTEL_EXPORTER_OTLP_PROTOCOL: "http/protobuf", PRICE_CURRENCY: "USD" };
  const SECRET = ["API_KEYS", "ADMIN_KEYS", "UPSTREAM_API_KEY", "ANTHROPIC_API_KEY", "GEMINI_API_KEY", "REDIS_URL"];
  const lines = (s) => s.split(/[\n,]/).map((x) => x.trim()).filter(Boolean);
  const num = (f, k, min, d) => String(Math.max(min, Number.isFinite(+f.get(k)) && f.get(k) !== "" ? Math.floor(+f.get(k)) : d));
  function readCfg() {
    const f = new FormData(form);
    const t = (k) => (f.get(k) || "").trim();
    return {
      UPSTREAM_URLS: lines(f.get("UPSTREAM_URLS")).join(","),
      API_KEYS: lines(f.get("API_KEYS")).join(","),
      ADMIN_KEYS: lines(t("ADMIN_KEYS")).join(","),
      BIND: t("BIND") || DEF.BIND,
      PUBLIC_DIR: t("PUBLIC_DIR") || DEF.PUBLIC_DIR,
      LB_STRATEGY: f.get("LB_STRATEGY"),
      HEALTH_CHECK_INTERVAL_SECS: num(f, "HEALTH_CHECK_INTERVAL_SECS", 0, 0),
      HEALTH_CHECK_PATH: t("HEALTH_CHECK_PATH") || "/",
      RATE_LIMIT_RPS: num(f, "RATE_LIMIT_RPS", 1, 20),
      KEY_RATE_LIMIT_RPM: num(f, "KEY_RATE_LIMIT_RPM", 0, 0),
      KEY_TOKEN_BUDGET: t("KEY_TOKEN_BUDGET"),
      REDIS_URL: t("REDIS_URL"),
      MODEL_ROUTES: (f.get("MODEL_ROUTES") || "").split("\n").map((x) => x.trim()).filter(Boolean).join("; "),
      MODEL_PRICES: (f.get("MODEL_PRICES") || "").split("\n").map((x) => x.trim()).filter(Boolean).join("; "),
      PRICE_CURRENCY: (t("PRICE_CURRENCY") || "USD").toUpperCase(),
      KEY_SPEND_BUDGET: t("KEY_SPEND_BUDGET"),
      ANTHROPIC_API_KEY: t("ANTHROPIC_API_KEY"),
      GEMINI_API_KEY: t("GEMINI_API_KEY"),
      ACME_DOMAINS: lines(t("ACME_DOMAINS")).join(","),
      OTEL_EXPORTER_OTLP_ENDPOINT: t("OTEL_EXPORTER_OTLP_ENDPOINT"),
      OTEL_EXPORTER_OTLP_PROTOCOL: t("OTEL_EXPORTER_OTLP_ENDPOINT") ? f.get("OTEL_EXPORTER_OTLP_PROTOCOL") : "",
      OTEL_METRICS_EXPORTER: t("OTEL_EXPORTER_OTLP_ENDPOINT") && f.get("OTEL_METRICS") ? "otlp" : "",
      TLS_CERT_FILE: t("TLS_CERT_FILE"),
      TLS_KEY_FILE: t("TLS_KEY_FILE"),
      BACKEND_COOLDOWN_SECS: num(f, "BACKEND_COOLDOWN_SECS", 1, 10),
      MAX_CONCURRENCY: num(f, "MAX_CONCURRENCY", 1, 1024),
      MAX_BODY_BYTES: String(Math.max(1, +f.get("MAX_BODY_MIB") || 10) * 1048576),
      UPSTREAM_API_KEY: t("UPSTREAM_API_KEY"),
      TRUST_PROXY: f.get("TRUST_PROXY") ? "true" : "false",
      DRAIN_SECS: num(f, "DRAIN_SECS", 0, 0),
      LOG_FORMAT: f.get("LOG_FORMAT"),
      RUST_LOG: f.get("RUST_LOG"),
    };
  }
  const order = ["BIND", "PUBLIC_DIR", "ACME_DOMAINS", "TLS_CERT_FILE", "TLS_KEY_FILE", "UPSTREAM_URLS", "UPSTREAM_API_KEY", "MODEL_ROUTES", "ANTHROPIC_API_KEY", "GEMINI_API_KEY", "MODEL_PRICES", "PRICE_CURRENCY", "LB_STRATEGY", "BACKEND_COOLDOWN_SECS", "HEALTH_CHECK_INTERVAL_SECS", "HEALTH_CHECK_PATH",
    "API_KEYS", "ADMIN_KEYS", "KEY_RATE_LIMIT_RPM", "KEY_TOKEN_BUDGET", "KEY_SPEND_BUDGET", "RATE_LIMIT_RPS", "TRUST_PROXY", "REDIS_URL", "MAX_CONCURRENCY", "MAX_BODY_BYTES", "DRAIN_SECS", "LOG_FORMAT", "RUST_LOG", "OTEL_EXPORTER_OTLP_ENDPOINT", "OTEL_EXPORTER_OTLP_PROTOCOL", "OTEL_METRICS_EXPORTER"];
  const changed = (v, all = false) => order.filter((k) => v[k] !== "" && (all || k === "UPSTREAM_URLS" || k === "API_KEYS" || v[k] !== DEF[k]));
  const q = (s) => (/^[\w@%+=:,./-]+$/.test(s) ? s : `'${s.replace(/'/g, "'\\''")}'`);
  const port = (v) => (v.BIND.split(":").pop() || "8080");
  const secretKey = (k) => k.toLowerCase().replace(/_/g, "-");
  const targets = [
    { label: ".env", gen: (v) => ["# Ferrum configuration, see docs/CONFIGURATION.md", ...changed(v, true).map((k) => `${k}=${v[k]}`)].join("\n") },
    { label: "Shell", gen: (v) => changed(v).map((k) => `${k}=${q(v[k])}`).join(" \\\n") + " \\\n./ferrum" },
    { label: "docker run", gen: (v) => {
      const env = changed(v).filter((k) => k !== "BIND" && k !== "PUBLIC_DIR").map((k) => `  -e ${k}=${q(v[k])} \\`);
      return [`docker run -d --name ferrum -p ${port(v)}:8080 \\`, ...env, `  -v "$PWD/${v.PUBLIC_DIR}:/public:ro" \\`, `  --read-only --cap-drop ALL \\`, `  ghcr.io/ghostland-dev/ferrum:0.6.0`].join("\n");
    } },
    { label: "Compose", gen: (v) => {
      const env = changed(v).filter((k) => k !== "BIND" && k !== "PUBLIC_DIR").map((k) => `      ${k}: "${v[k].replace(/"/g, '\\"')}"`);
      return ["services:", "  ferrum:", "    image: ghcr.io/ghostland-dev/ferrum:0.6.0", `    ports: ["${port(v)}:8080"]`, "    environment:", ...env, `    volumes: ["./${v.PUBLIC_DIR}:/public:ro"]`, "    read_only: true", "    cap_drop: [ALL]", '    security_opt: ["no-new-privileges:true"]', "    restart: unless-stopped"].join("\n");
    } },
    { label: "systemd", gen: (v) => ["# /etc/ferrum/ferrum.env  (read by deploy/ferrum.service)", ...changed(v, true).filter((k) => k !== "PUBLIC_DIR").map((k) => `${k}=${v[k]}`), ...(v.ACME_DOMAINS ? ["ACME_CACHE_DIR=/var/lib/ferrum/acme", "# and uncomment StateDirectory=ferrum and AmbientCapabilities in the unit"] : []), "", "# then:", "sudo ferrum --check-config && sudo systemctl enable --now ferrum", "# after editing keys or backends:", "sudo systemctl reload ferrum"].join("\n") },
    { label: "Kubernetes", gen: (v) => {
      const env = changed(v).filter((k) => !SECRET.includes(k) && !["BIND", "PUBLIC_DIR", "TLS_CERT_FILE", "TLS_KEY_FILE", "ACME_DOMAINS"].includes(k)).map((k) => `  - { name: ${k}, value: "${v[k]}" }`);
      const used = SECRET.filter((k) => v[k]);
      const sec = used.map((k) => `  - name: ${k}\n    valueFrom: { secretKeyRef: { name: ferrum, key: ${secretKey(k)} } }`);
      const create = used.length ? `# kubectl create secret generic ferrum ${used.map((k) => `--from-literal=${secretKey(k)}='…'`).join(" ")}\n` : "";
      const tls = v.TLS_CERT_FILE ? "# For HTTPS in the pod, mount a TLS secret and set TLS_CERT_FILE / TLS_KEY_FILE to its paths.\n" : v.ACME_DOMAINS ? "# ACME_DOMAINS is left out: with several replicas, use cert-manager on your ingress instead.\n" : "";
      return `${create}${tls}# Full manifests: deploy/kubernetes and deploy/helm/ferrum\nenv:\n${[...env, ...sec].join("\n")}\nlivenessProbe:  { httpGet: { path: /healthz, port: 8080 } }\nreadinessProbe: { httpGet: { path: /readyz,  port: 8080 }, periodSeconds: 3 }\nterminationGracePeriodSeconds: ${(+v.DRAIN_SECS || 0) + 35}`;
    } },
  ];
  let target = targets[0];
  const BACKEND = /^((anthropic|gemini|openai)\+)?https?:\/\/./;
  function warnings(v) {
    const w = [];
    const keys = v.API_KEYS ? v.API_KEYS.split(",") : [];
    const admin = v.ADMIN_KEYS ? v.ADMIN_KEYS.split(",") : [];
    const ups = v.UPSTREAM_URLS ? v.UPSTREAM_URLS.split(",") : [];
    if (!ups.length) w.push("No backend: add at least one URL.");
    else if (ups.some((u) => !BACKEND.test(u))) w.push("Each backend must start with http:// or https://, optionally after anthropic+ or gemini+.");
    if (!keys.length) w.push("No API key: Ferrum is closed by default, so /v1/* will answer 401 to everyone.");
    if ([...keys, ...admin].some((k) => k.length < 16)) w.push("Keys shorter than 16 characters are refused at start-up. Use openssl rand -hex 32.");
    if (keys.some((k) => admin.includes(k))) w.push("The same key is used as user and admin key: Ferrum refuses this. Use one secret per key.");
    if (keys.length && !admin.length) w.push("No admin key: every API key can read /metrics and the dashboard. Add an admin key for Prometheus.");
    if (ups.length === 1) w.push("Only one backend: add a second one to get failover.");
    if (ups.length > 1 && v.HEALTH_CHECK_INTERVAL_SECS === "0") w.push("Health checks are off: a backend that comes back is only retried after its cooldown. Consider 5 to 10 seconds.");
    if (!!v.TLS_CERT_FILE !== !!v.TLS_KEY_FILE) w.push("TLS_CERT_FILE and TLS_KEY_FILE must be set together.");
    if (v.ACME_DOMAINS && (v.TLS_CERT_FILE || v.TLS_KEY_FILE)) w.push("Set either ACME_DOMAINS or TLS_CERT_FILE / TLS_KEY_FILE, not both: Ferrum refuses this.");
    if (v.ACME_DOMAINS && v.ACME_DOMAINS.split(",").some((d) => d.includes("*"))) w.push("Wildcard domains need ACME_CHALLENGE=dns-01 with ACME_DNS_PROVIDER=cloudflare or ACME_DNS_HOOK: add them to the output (see Configuration).");
    if (v.ACME_DOMAINS && port(v) !== "443" && target.label !== "Kubernetes") w.push("The certificate authority connects to port 443: listen on 443 (BIND=0.0.0.0:443) or forward 443 to Ferrum without terminating TLS.");
    if (v.ACME_DOMAINS && ["docker run", "Compose"].includes(target.label)) w.push("Mount a volume on ACME_CACHE_DIR so certificates survive restarts, or Let's Encrypt rate limits will stop you.");
    if (v.MODEL_ROUTES) {
      for (const r of v.MODEL_ROUTES.split("; ")) {
        const [pat, urls] = r.split(/\s+/, 2);
        if (!urls) { w.push(`Model route "${pat}" has no backend URL.`); continue; }
        if (pat.slice(0, -1).includes("*")) w.push(`Model route "${pat}": a * is only allowed at the end.`);
        if (pat === "default") w.push('"default" is reserved for UPSTREAM_URLS and can\'t be a route pattern.');
        if (urls.split(",").some((u) => !BACKEND.test(u))) w.push(`Model route "${pat}": each backend must start with http:// or https://, optionally after anthropic+ or gemini+.`);
      }
    }
    if (v.OTEL_EXPORTER_OTLP_ENDPOINT && !/^https?:\/\//.test(v.OTEL_EXPORTER_OTLP_ENDPOINT)) w.push("OTEL_EXPORTER_OTLP_ENDPOINT must start with http:// or https://.");
    if (/:4317\b/.test(v.OTEL_EXPORTER_OTLP_ENDPOINT) && v.OTEL_EXPORTER_OTLP_PROTOCOL !== "grpc") w.push("Port 4317 is the collector's gRPC port: choose the grpc protocol, or use port 4318.");
    if (/:4318\b/.test(v.OTEL_EXPORTER_OTLP_ENDPOINT) && v.OTEL_EXPORTER_OTLP_PROTOCOL === "grpc") w.push("Port 4318 is the collector's HTTP port: use 4317 for gRPC.");
    if (v.KEY_TOKEN_BUDGET && v.KEY_TOKEN_BUDGET !== "none" && !/^\d+(\.\d+)?[kKmMgGbB]?\s*\/\s*(hour|day|week|month|h|d|w|m)$/.test(v.KEY_TOKEN_BUDGET)) w.push("KEY_TOKEN_BUDGET looks like 2m/month, 50k/day or 100000/hour.");
    const all = `${v.UPSTREAM_URLS} ${v.MODEL_ROUTES}`;
    if (/(^|[\s,])anthropic\+/.test(all) && !v.ANTHROPIC_API_KEY && !v.UPSTREAM_API_KEY) w.push("An anthropic+ backend without ANTHROPIC_API_KEY: Anthropic will answer 401.");
    if (/(^|[\s,])gemini\+/.test(all) && !v.GEMINI_API_KEY && !v.UPSTREAM_API_KEY) w.push("A gemini+ backend without GEMINI_API_KEY: Gemini will answer 403.");
    if (v.MODEL_PRICES) {
      for (const line of v.MODEL_PRICES.split("; ")) {
        const p = line.split(/\s+/);
        if (p.length !== 3 || !p.slice(1).every((x) => /^\d*\.?\d{0,6}$/.test(x) && x !== "" && x !== ".")) w.push(`Price "${line}": write model, input price and output price per million tokens, for example "gpt-4o 2.50 10".`);
      }
    }
    if (!/^[A-Z]{3}$/.test(v.PRICE_CURRENCY)) w.push("PRICE_CURRENCY is a 3-letter code such as USD or EUR.");
    if (v.KEY_SPEND_BUDGET && v.KEY_SPEND_BUDGET !== "none" && !/^\d*\.?\d+\s*\/\s*(hour|day|week|month|h|d|w|m)$/.test(v.KEY_SPEND_BUDGET)) w.push("KEY_SPEND_BUDGET looks like 20/month or 0.50/day, in the price currency.");
    if (v.KEY_SPEND_BUDGET && !v.MODEL_PRICES) w.push("A spend budget needs MODEL_PRICES: without prices nothing costs anything.");
    if ((v.KEY_TOKEN_BUDGET || v.KEY_SPEND_BUDGET) && !v.REDIS_URL && ["Kubernetes", "Compose"].includes(target.label)) w.push("Without REDIS_URL each instance counts budgets on its own: N instances allow up to N times the budget.");
    if (v.TRUST_PROXY === "true" && v.BIND.startsWith("0.0.0.0")) w.push("TRUST_PROXY is on while listening on every interface. Anyone who reaches Ferrum directly can forge X-Forwarded-For. Bind to 127.0.0.1 or firewall the port.");
    if (v.REDIS_URL && !/^(rediss?|unix):\/\//.test(v.REDIS_URL)) w.push("REDIS_URL must start with redis://, rediss:// or unix://.");
    if (target.label === "Kubernetes" && v.DRAIN_SECS === "0") w.push("Set a drain of 5 to 10 seconds so rolling updates drop no request.");
    if (["docker run", "Compose", "Kubernetes"].includes(target.label) && ups.some((u) => /127\.0\.0\.1|localhost/.test(u))) w.push("Inside a container, 127.0.0.1 is the container itself. Use host.docker.internal, a service name, or the host's IP.");
    return w;
  }
  function renderCfg() {
    const v = readCfg();
    $("#cfg-code").textContent = target.gen(v);
    const w = warnings(v);
    $("#cfg-warn").replaceChildren(...(w.length ? w.map((t) => h("li", { text: "⚠ " + t })) : [h("li", { class: "good", text: "✓ No problems found with this configuration." })]));
  }
  tabs($("#cfg-tabs"), targets, (t) => { target = t; renderCfg(); });
  form.addEventListener("input", renderCfg);
  const randKey = () => [...crypto.getRandomValues(new Uint8Array(32))].map((b) => b.toString(16).padStart(2, "0")).join("");
  $("#gen-key").addEventListener("click", () => {
    const ta = form.elements.API_KEYS;
    ta.value = (ta.value.trim() ? ta.value.trim() + "\n" : "") + randKey();
    renderCfg();
  });
  $("#gen-admin").addEventListener("click", () => { form.elements.ADMIN_KEYS.value = randKey(); renderCfg(); });

  /* ───────── code samples ───────── */
  const langs = [
    { label: "curl", code: 'curl -N http://localhost:8080/v1/chat/completions \\\n  -H "Authorization: Bearer $KEY" \\\n  -H "Content-Type: application/json" \\\n  -d \'{"model":"llama3","stream":true,"messages":[{"role":"user","content":"Hello!"}]}\'' },
    { label: "Python", code: 'import os\nfrom openai import OpenAI\n\nclient = OpenAI(base_url="http://localhost:8080/v1", api_key=os.environ["KEY"])\nstream = client.chat.completions.create(\n    model="llama3", stream=True,\n    messages=[{"role": "user", "content": "Hello"}],\n)\nfor part in stream:\n    print(part.choices[0].delta.content or "", end="")' },
    { label: "JavaScript", code: 'const res = await fetch("/v1/chat/completions", {\n  method: "POST",\n  headers: { "Content-Type": "application/json", Authorization: "Bearer " + KEY },\n  body: JSON.stringify({ model: "llama3", stream: true, messages }),\n});\nconst reader = res.body.getReader();\nconst dec = new TextDecoder();\nfor (;;) {\n  const { done, value } = await reader.read();\n  if (done) break;\n  render(dec.decode(value));\n}' },
  ];
  tabs($("#lang-tabs"), langs, (l) => { $("#lang-code").textContent = l.code; });

  /* ───────── endpoint explorer ───────── */
  const routes = [
    { path: "/v1/*", method: "ANY", access: "user key", desc: "Proxied to the AI backends with load balancing and failover. Authentication runs first, then the key's quota, its token and spend budgets, and the per-IP limit. With model routes, the model field of the JSON body picks the backend pool; anthropic+ and gemini+ backends get chat completions translated to their own API and back. Request bodies up to MAX_BODY_BYTES; responses are streamed without buffering, and the token usage at their end is counted and priced with MODEL_PRICES. The request id, and the traceparent when tracing is on, are forwarded to the backend.",
      curl: 'curl -N localhost:8080/v1/chat/completions \\\n  -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \\\n  -d \'{"model":"llama3","stream":true,"messages":[...]}\'',
      res: "HTTP/2 200\ncontent-type: text/event-stream\nx-accel-buffering: no\nx-request-id: a1b2c3-19b3f-7\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n…",
      codes: "Backend status passed through. 401 missing or bad key, 403 admin key, 404 model_not_found in strict routing mode, 408 no headers in time, 413 too large, 429 quota, token budget or rate limit (see x-ratelimit-scope), 502 no backend, 503 overloaded." },
    { path: "/healthz", method: "GET", access: "public", desc: "Liveness probe. Always ok while the process is serving. Not written to the access log.", curl: "curl -i localhost:8080/healthz", res: "HTTP/1.1 200 OK\n\nok", codes: "200" },
    { path: "/readyz", method: "GET", access: "public", desc: "Readiness probe. 503 while the instance drains after SIGTERM. With health checks on, 200 while at least one backend is healthy; otherwise 200 as soon as one backend answers within HEALTH_CHECK_TIMEOUT_SECS.", curl: "curl -i localhost:8080/readyz", res: "HTTP/1.1 200 OK\n\nready", codes: "200 ready, 503 draining or no backend" },
    { path: "/metrics", method: "GET", access: "admin key", desc: "Prometheus format: histograms, per-backend and per-key series, cache, Redis and reload counters. Needs an admin key once ADMIN_KEYS is set.", curl: 'curl localhost:8080/metrics -H "Authorization: Bearer $ADMIN_KEY"',
      res: "ferrum_requests_total 1042\nferrum_active_streams 5\nferrum_backend_up{backend=\"http://gpu1:8000\"} 0\nferrum_backend_active_requests{backend=\"http://gpu2:8000\"} 5\nferrum_backend_ttfb_seconds_bucket{backend=\"http://gpu2:8000\",le=\"0.5\"} 431\nferrum_key_requests_total{key=\"web-app\"} 300\nferrum_key_completion_tokens_total{key=\"web-app\"} 17400\nferrum_route_requests_total{route=\"llama3*\"} 212", codes: "200, 401, 403 with a user key" },
    { path: "/_ferrum/stats", method: "GET", access: "admin key", desc: "The same data as JSON. The dashboard polls it every 2 seconds.", curl: 'curl localhost:8080/_ferrum/stats -H "Authorization: Bearer $ADMIN_KEY"',
      res: '{"version":"0.6.0","instance":"a1b2c3","draining":false,\n "requests":1042,"active_streams":5,"failovers":3,\n "shared_limits":true,"tracing":true,"completion_tokens":51022,\n "spend":4.21734,"currency":"USD","unpriced":0,...\n "backends":[{"url":"http://gpu1:8000","up":false,"active":0,...},\n            {"url":"http://gpu2:8000","up":true,"active":5,"ttfb_p95":0.5}],\n "routes":[{"name":"default","requests":880,...}],\n "keys":[{"name":"web-app","requests":300,"rate_limited":2,"budget_exceeded":0,\n          "prompt_tokens":61200,"completion_tokens":17400}]}', codes: "200, 401, 403 with a user key" },
    { path: "/_ferrum/usage", method: "GET", access: "admin key", desc: "Tokens and spend of each user key and the state of its token and spend budgets. With REDIS_URL, totals for the whole cluster (scope cluster); otherwise this instance since it started.", curl: 'curl localhost:8080/_ferrum/usage -H "Authorization: Bearer $ADMIN_KEY"',
      res: '{"scope":"cluster","currency":"USD","keys":[\n {"name":"web-app","prompt_tokens":1712004,"completion_tokens":288413,"spend":9.4625,\n  "budget":{"tokens":2000000,"period":"month","used":2000417,\n            "remaining":0,"resets_at":1798761600},\n  "spend_budget":{"amount":20,"period":"month","used":9.4625,\n                  "remaining":10.5375,"resets_at":1798761600}},\n {"name":"ci","prompt_tokens":51200,"completion_tokens":9100,"spend":0,\n  "budget":null,"spend_budget":null}]}', codes: "200, 401, 403 with a user key" },
    { path: "/_ferrum", method: "GET", access: "public", desc: "Built-in dashboard. The page itself contains no data; paste a key in the page to load /_ferrum/stats. The key is kept in sessionStorage only. DASHBOARD=false removes it.", curl: "open http://localhost:8080/_ferrum", res: "HTML page (no inline script, CSP-compatible)", codes: "200" },
    { path: "/*", method: "GET", access: "public", desc: "Everything else is served from PUBLIC_DIR, with precompressed .br and .gz files when present, on-the-fly compression otherwise, and index.html as the fallback for client-side routes.", curl: "curl -I localhost:8080/some/spa/route", res: "HTTP/1.1 200 OK\ncontent-type: text/html\ncontent-security-policy: default-src 'self'; …\nx-frame-options: DENY\nstrict-transport-security: max-age=63072000; includeSubDomains", codes: "200, 304, 405 for other methods" },
  ];
  const rBtns = routes.map((r, i) => h("li", {}, h("button", { type: "button", role: "tab", "aria-selected": "false", onclick: () => showRoute(i) },
    h("span", { text: r.path }), h("span", { class: "tag" + (r.access === "public" ? "" : " key"), text: r.access }))));
  $("#routes").replaceChildren(...rBtns);
  function showRoute(i) {
    const r = routes[i];
    rBtns.forEach((li, j) => $("button", li).setAttribute("aria-selected", String(i === j)));
    $("#route-detail").replaceChildren(
      h("h3", { text: `${r.method} ${r.path}` }),
      h("p", { text: r.desc }),
      h("div", { class: "lbl", text: "Request" }), h("pre", {}, h("code", { text: r.curl })),
      h("div", { class: "lbl", text: "Response" }), h("pre", {}, h("code", { text: r.res })),
      h("div", { class: "lbl", text: "Status codes" }), h("p", { text: r.codes }),
    );
  }
  showRoute(0);

  /* ───────── comparison ───────── */
  const tools = ["Ferrum", "nginx", "Caddy", "LiteLLM proxy", "Ollama alone"];
  const rows = [
    ["Static site with SPA fallback", "yyy--"], ["Streaming AI reverse proxy", "ypyy-"], ["Failover across model backends", "ypyy-"],
    ["Active health checks", "ypyp-"], ["Least-connections balancing", "yyyy-"], ["API keys with roles", "yppy-"],
    ["Per-key quotas", "yppy-"], ["Rate limits shared across instances", "yppy-"], ["Live reload of keys and backends", "yyyy-"],
    ["Routing by model name", "yppy-"], ["Token usage per key", "y--y-"], ["Token budgets per key", "y--y-"],
    ["HTTPS with your certificate", "yyyp-"], ["Automatic certificates (ACME)", "ypy--"], ["Wildcard certificates (DNS-01)", "y-p--"], ["Prometheus metrics", "ypyp-"],
    ["OpenTelemetry traces", "ypyy-"],
    ["Built-in dashboard", "y--y-"], ["Spend tracking in money", "y--y-"], ["Money budgets per key", "y--y-"], ["Translation between provider APIs", "p--y-"],
    ["Single binary, no runtime", "yyy-y"],
  ];
  const sym = { y: ["✓", "y", "built in"], p: ["◐", "p", "with extra configuration, paid editions or plugins"], "-": ["✗", "n", "not provided"] };
  $("#cmp").replaceChildren(
    h("thead", {}, h("tr", {}, h("th", { text: "" }), ...tools.map((t, i) => h("th", { class: i ? "" : "us", text: t })))),
    h("tbody", {}, ...rows.map(([name, v]) => h("tr", {}, h("td", { text: name }),
      ...[...v].map((c, i) => h("td", { class: i ? "" : "us" }, h("span", { class: sym[c][1], title: sym[c][2], "aria-label": sym[c][2], text: sym[c][0] })))))),
  );

  /* ───────── status board ───────── */
  const status = {
    available: [["Static files and SPA fallback", "gzip, brotli, zstd, precompressed files"], ["Streaming /v1/* proxy", "round-robin, least-connections, failover"], ["Active health checks", "backends taken out and brought back on their own"], ["Keys for teams", "named, hashed, roles, per-key quotas"], ["Cluster-wide limits", "per IP and per key, shared through Redis"], ["Live reload and drain", "keys, backends, routes, certificate; graceful SIGTERM"], ["Native HTTPS", "TLS 1.2 and 1.3, HTTP/2, rustls"], ["Observability", "histograms, per-backend and per-key metrics, JSON logs"], ["Packaging", "static binaries, Docker image, Kubernetes, Helm, alerts"], ["Routing by model name", "exact names and prefixes, strict mode"], ["Token usage per key", "per key, backend and route, from backend answers"], ["Token budgets per key", "hour, day, week or month, OpenAI-style 429"], ["Cluster-wide token counts", "shared through Redis, /_ferrum/usage"], ["OpenTelemetry", "traces and metrics, OTLP over HTTP or gRPC"], ["Automatic certificates", "TLS-ALPN-01, and DNS-01 with wildcards"], ["Certificates for clusters", "one order, shared through Redis"], ["Spend in money", "per key and route, from your MODEL_PRICES"], ["Money budgets per key", "spend=20/month, shared through Redis"], ["Claude and Gemini", "OpenAI chat API translated, streaming and tools"]],
    next: [["More DNS providers", "Route 53 and RFC 2136 built in"]],
    planned: [["Budgets per model route", "and a metric when a key nears its budget"]],
  };
  for (const [k, items] of Object.entries(status)) $(`#st-${k}`).replaceChildren(...items.map(([t, s]) => h("li", {}, t, h("small", { text: s }))));

  /* ───────── active nav link ───────── */
  const links = $$(".nav nav a");
  const io = new IntersectionObserver((entries) => {
    for (const e of entries) if (e.isIntersecting) links.forEach((a) => a.classList.toggle("active", a.getAttribute("href") === "#" + e.target.id));
  }, { rootMargin: "-45% 0px -50% 0px" });
  links.forEach((a) => { const s = document.getElementById(a.getAttribute("href").slice(1)); if (s) io.observe(s); });
})();
