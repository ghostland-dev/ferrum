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
    ["p", "$ "], ["t", "UPSTREAM_URLS=http://gpu1:8000,http://gpu2:8000 API_KEYS=k1 ./ferrum\n", 18],
    ["g", "INFO Ferrum 0.2.0 listening on http://0.0.0.0:8080 · 2 backend(s)\n\n"],
    ["p", "$ "], ["t", 'curl -N localhost:8080/v1/chat/completions -H "Authorization: Bearer k1" \\\n    -d \'{"model":"llama3","stream":true,"messages":[...]}\'\n', 14],
    ["c", "WARN backend http://gpu1:8000 unreachable, failing over\n"],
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
      text: "Spread load across several vLLM nodes. When one restarts or runs out of memory, traffic moves to the others and clients never see an error.",
      points: ["Round-robin across healthy nodes", "Failing nodes paused for BACKEND_COOLDOWN_SECS", "ferrum_backend_up for alerting"],
      flow: ["Apps", "Ferrum", "vLLM ×3"],
      code: "UPSTREAM_URLS=http://gpu1:8000,http://gpu2:8000,http://gpu3:8000 \\\nAPI_KEYS=team-a,team-b,ci \\\nBACKEND_COOLDOWN_SECS=15 ./ferrum" },
    { label: "Team gateway", title: "Share a local model with your team, safely",
      text: "Ollama has no authentication of its own. Put Ferrum in front: each person or tool gets a key, abusive clients get 429, and /metrics feeds Grafana.",
      points: ["One key per team, tool or CI job", "Per-IP rate limiting", "401 and 429 counted separately"],
      flow: ["Team", "Ferrum", "Ollama"],
      code: "UPSTREAM_URLS=http://127.0.0.1:11434 \\\nAPI_KEYS=alice-key,bob-key,ci-key \\\nRATE_LIMIT_RPS=5 ./ferrum" },
    { label: "Static site", title: "Just a hardened static server",
      text: "No AI at all? Ferrum is still a small, fast static and SPA server with strict security headers on every response.",
      points: ["gzip, brotli and zstd, plus precompressed .gz/.br files", "CSP, HSTS, X-Frame-Options, nosniff by default", "Graceful shutdown on SIGTERM"],
      flow: ["Browser", "Ferrum", "./dist"],
      code: "PUBLIC_DIR=./dist ./ferrum" },
    { label: "Kubernetes", title: "A sidecar in Kubernetes",
      text: "Liveness and readiness map to /healthz and /readyz, the image is distroless and non-root, and a read-only root filesystem works.",
      points: ["/readyz is 200 once a backend answers", "TRUST_PROXY behind your ingress", "Keys from a Secret"],
      flow: ["Ingress", "Ferrum", "vLLM svc"],
      code: "livenessProbe:  { httpGet: { path: /healthz, port: 8080 } }\nreadinessProbe: { httpGet: { path: /readyz,  port: 8080 } }\nsecurityContext:\n  readOnlyRootFilesystem: true\n  runAsNonRoot: true" },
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
      if (!b.up) s = p ? `down · paused ${Math.ceil((b.downUntil - t) / 1000)}s` : "down · not detected yet";
      else if (p) s = `up · paused ${Math.ceil((b.downUntil - t) / 1000)}s`;
      else s = `up · ${b.streams.size} stream${b.streams.size === 1 ? "" : "s"}`;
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
  const DEF = { BIND: "0.0.0.0:8080", PUBLIC_DIR: "public", RATE_LIMIT_RPS: "20", BACKEND_COOLDOWN_SECS: "10", MAX_CONCURRENCY: "1024", MAX_BODY_BYTES: "10485760", RUST_LOG: "info", TRUST_PROXY: "false" };
  const lines = (s) => s.split(/[\n,]/).map((x) => x.trim()).filter(Boolean);
  function readCfg() {
    const f = new FormData(form);
    const v = {
      UPSTREAM_URLS: lines(f.get("UPSTREAM_URLS")).join(","),
      API_KEYS: lines(f.get("API_KEYS")).join(","),
      BIND: f.get("BIND").trim() || DEF.BIND,
      PUBLIC_DIR: f.get("PUBLIC_DIR").trim() || DEF.PUBLIC_DIR,
      RATE_LIMIT_RPS: String(Math.max(1, +f.get("RATE_LIMIT_RPS") || 20)),
      BACKEND_COOLDOWN_SECS: String(Math.max(1, +f.get("BACKEND_COOLDOWN_SECS") || 10)),
      MAX_CONCURRENCY: String(Math.max(1, +f.get("MAX_CONCURRENCY") || 1024)),
      MAX_BODY_BYTES: String(Math.max(1, +f.get("MAX_BODY_MIB") || 10) * 1048576),
      UPSTREAM_API_KEY: f.get("UPSTREAM_API_KEY").trim(),
      TRUST_PROXY: f.get("TRUST_PROXY") ? "true" : "false",
      RUST_LOG: f.get("RUST_LOG"),
    };
    return v;
  }
  const order = ["BIND", "PUBLIC_DIR", "UPSTREAM_URLS", "UPSTREAM_API_KEY", "API_KEYS", "RATE_LIMIT_RPS", "TRUST_PROXY", "MAX_CONCURRENCY", "MAX_BODY_BYTES", "BACKEND_COOLDOWN_SECS", "RUST_LOG"];
  const changed = (v, all = false) => order.filter((k) => v[k] !== "" && (all || k === "UPSTREAM_URLS" || k === "API_KEYS" || v[k] !== DEF[k]));
  const q = (s) => (/^[\w@%+=:,./-]+$/.test(s) ? s : `'${s.replace(/'/g, "'\\''")}'`);
  const port = (v) => (v.BIND.split(":").pop() || "8080");
  const targets = [
    { label: ".env", gen: (v) => ["# Ferrum configuration, see docs/CONFIGURATION.md", ...changed(v, true).map((k) => `${k}=${v[k]}`)].join("\n") },
    { label: "Shell", gen: (v) => changed(v).map((k) => `${k}=${q(v[k])}`).join(" \\\n") + " \\\n./target/release/ferrum" },
    { label: "docker run", gen: (v) => {
      const env = changed(v).filter((k) => k !== "BIND" && k !== "PUBLIC_DIR").map((k) => `  -e ${k}=${q(v[k])} \\`);
      return [`docker build -t ferrum .`, `docker run -d --name ferrum -p ${port(v)}:8080 \\`, ...env, `  -v "$PWD/${v.PUBLIC_DIR}:/public:ro" \\`, `  ferrum`].join("\n");
    } },
    { label: "Compose", gen: (v) => {
      const env = changed(v).filter((k) => k !== "BIND" && k !== "PUBLIC_DIR").map((k) => `      ${k}: "${v[k].replace(/"/g, '\\"')}"`);
      return ["services:", "  ferrum:", "    build: .", `    ports: ["${port(v)}:8080"]`, "    environment:", ...env, `    volumes: ["./${v.PUBLIC_DIR}:/public:ro"]`, "    read_only: true", "    cap_drop: [ALL]", '    security_opt: ["no-new-privileges:true"]', "    restart: unless-stopped"].join("\n");
    } },
    { label: "systemd", gen: (v) => ["# /etc/ferrum/ferrum.env  (read by deploy/ferrum.service)", ...changed(v, true).filter((k) => k !== "PUBLIC_DIR").map((k) => `${k}=${v[k]}`), "", "# then:", "sudo systemctl enable --now ferrum"].join("\n") },
    { label: "Kubernetes", gen: (v) => {
      const env = changed(v).filter((k) => !["API_KEYS", "UPSTREAM_API_KEY", "BIND", "PUBLIC_DIR"].includes(k)).map((k) => `  - { name: ${k}, value: "${v[k]}" }`);
      const sec = [];
      if (v.API_KEYS) sec.push("  - name: API_KEYS\n    valueFrom: { secretKeyRef: { name: ferrum, key: api-keys } }");
      if (v.UPSTREAM_API_KEY) sec.push("  - name: UPSTREAM_API_KEY\n    valueFrom: { secretKeyRef: { name: ferrum, key: upstream-key } }");
      const create = v.API_KEYS ? `# kubectl create secret generic ferrum --from-literal=api-keys='${v.API_KEYS}'${v.UPSTREAM_API_KEY ? " --from-literal=upstream-key='…'" : ""}\n` : "";
      return `${create}env:\n${[...env, ...sec].join("\n")}\nlivenessProbe:  { httpGet: { path: /healthz, port: 8080 } }\nreadinessProbe: { httpGet: { path: /readyz,  port: 8080 } }`;
    } },
  ];
  let target = targets[0];
  function warnings(v) {
    const w = [];
    const keys = v.API_KEYS ? v.API_KEYS.split(",") : [];
    const ups = v.UPSTREAM_URLS ? v.UPSTREAM_URLS.split(",") : [];
    if (!ups.length) w.push("No backend: Ferrum refuses to start without at least one URL in UPSTREAM_URLS.");
    else if (ups.some((u) => !/^https?:\/\//.test(u))) w.push("Each backend must start with http:// or https://.");
    if (!keys.length) w.push("No API key: /v1/*, /metrics and /_ferrum/stats are open to anyone who can reach Ferrum.");
    else if (keys.some((k) => k.length < 16)) w.push("Some keys are short. Use long random keys, e.g. openssl rand -hex 32.");
    if (ups.length === 1) w.push("Only one backend: add a second one to get automatic failover.");
    if (v.TRUST_PROXY === "true" && v.BIND.startsWith("0.0.0.0")) w.push("TRUST_PROXY is on while listening on every interface. Anyone who reaches Ferrum directly can forge X-Forwarded-For and dodge rate limiting. Bind to 127.0.0.1 or firewall the port.");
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
  $("#gen-key").addEventListener("click", () => {
    const bytes = crypto.getRandomValues(new Uint8Array(32));
    const key = [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
    const ta = form.elements.API_KEYS;
    ta.value = (ta.value.trim() ? ta.value.trim() + "\n" : "") + key;
    renderCfg();
  });

  /* ───────── code samples ───────── */
  const langs = [
    { label: "curl", code: 'curl -N http://localhost:8080/v1/chat/completions \\\n  -H "Authorization: Bearer my-secret-key" \\\n  -H "Content-Type: application/json" \\\n  -d \'{"model":"llama3","stream":true,"messages":[{"role":"user","content":"Hello!"}]}\'' },
    { label: "Python", code: 'from openai import OpenAI\n\nclient = OpenAI(base_url="http://localhost:8080/v1", api_key="my-secret-key")\nstream = client.chat.completions.create(\n    model="llama3", stream=True,\n    messages=[{"role": "user", "content": "Hello"}],\n)\nfor part in stream:\n    print(part.choices[0].delta.content or "", end="")' },
    { label: "JavaScript", code: 'const res = await fetch("/v1/chat/completions", {\n  method: "POST",\n  headers: { "Content-Type": "application/json", Authorization: "Bearer " + KEY },\n  body: JSON.stringify({ model: "llama3", stream: true, messages }),\n});\nconst reader = res.body.getReader();\nconst dec = new TextDecoder();\nfor (;;) {\n  const { done, value } = await reader.read();\n  if (done) break;\n  render(dec.decode(value));\n}' },
  ];
  tabs($("#lang-tabs"), langs, (l) => { $("#lang-code").textContent = l.code; });

  /* ───────── endpoint explorer ───────── */
  const routes = [
    { path: "/v1/*", method: "ANY", access: "API key", desc: "Proxied to the AI backends with round-robin and failover. Auth runs first, then the per-IP rate limit. Request bodies up to MAX_BODY_BYTES; responses are streamed without buffering; 300 s timeout.",
      curl: 'curl -N localhost:8080/v1/chat/completions \\\n  -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \\\n  -d \'{"model":"llama3","stream":true,"messages":[...]}\'',
      res: "HTTP/1.1 200 OK\ncontent-type: text/event-stream\nx-accel-buffering: no\nx-request-id: 1a2b-7\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n…",
      codes: "200/4xx from the backend · 401 bad key · 413 too large · 429 rate limited · 502 no backend · 503 overloaded" },
    { path: "/healthz", method: "GET", access: "public", desc: "Liveness probe. Always ok while the process is serving.", curl: "curl -i localhost:8080/healthz", res: "HTTP/1.1 200 OK\n\nok", codes: "200" },
    { path: "/readyz", method: "GET", access: "public", desc: "Readiness probe. 200 as soon as one backend answers an HTTP request within 2 s, 503 otherwise.", curl: "curl -i localhost:8080/readyz", res: "HTTP/1.1 200 OK", codes: "200 ready · 503 no backend reachable" },
    { path: "/metrics", method: "GET", access: "API key", desc: "Prometheus exposition format. Scrape it with an Authorization header.", curl: 'curl localhost:8080/metrics -H "Authorization: Bearer $KEY"',
      res: "# HELP ferrum_requests_total HTTP requests received\n# TYPE ferrum_requests_total counter\nferrum_requests_total 1042\nferrum_failovers_total 3\nferrum_backend_up{backend=\"http://gpu1:8000\"} 0\nferrum_backend_up{backend=\"http://gpu2:8000\"} 1", codes: "200 · 401" },
    { path: "/_ferrum/stats", method: "GET", access: "API key", desc: "The same counters as JSON. The dashboard polls it every 2 seconds.", curl: 'curl localhost:8080/_ferrum/stats -H "Authorization: Bearer $KEY"',
      res: '{"version":"0.2.0","uptime_secs":3600,"requests":1042,"in_flight":2,\n "proxied":880,"upstream_errors":3,"failovers":3,"rate_limited":12,\n "unauthorized":5,"backends":[{"url":"http://gpu1:8000","up":false},\n {"url":"http://gpu2:8000","up":true}]}', codes: "200 · 401" },
    { path: "/_ferrum", method: "GET", access: "public", desc: "Built-in dashboard. The page itself contains no data; type a key in the page to load /_ferrum/stats. The key is kept in sessionStorage only.", curl: "open http://localhost:8080/_ferrum", res: "HTML page (no inline script, CSP-compatible)", codes: "200" },
    { path: "/*", method: "GET", access: "public", desc: "Everything else is served from PUBLIC_DIR, with precompressed .br/.gz files when present, on-the-fly compression otherwise, and index.html as the fallback for client-side routes.", curl: "curl -I localhost:8080/some/spa/route", res: "HTTP/1.1 200 OK\ncontent-type: text/html\ncontent-security-policy: default-src 'self'; …\nx-frame-options: DENY\nstrict-transport-security: max-age=63072000; includeSubDomains", codes: "200 · 304" },
  ];
  const rBtns = routes.map((r, i) => h("li", {}, h("button", { type: "button", role: "tab", "aria-selected": "false", onclick: () => showRoute(i) },
    h("span", { text: r.path }), h("span", { class: "tag" + (r.access === "API key" ? " key" : ""), text: r.access }))));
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
    ["Static site + SPA fallback", "yyy--"], ["Streaming AI reverse proxy", "ypyy-"], ["Failover across model backends", "ypyy-"],
    ["API-key auth (several keys)", "yppy-"], ["Per-IP rate limiting", "yypp-"], ["Prometheus metrics", "ypyp-"],
    ["Built-in dashboard", "y--y-"], ["Automatic HTTPS", "--y--"], ["Per-key quotas and budgets", "---y-"],
    ["Translation between providers", "---y-"], ["Single static binary, no runtime", "yyy-y"],
  ];
  const sym = { y: ["✓", "y", "built in"], p: ["◐", "p", "with extra config or plugins"], "-": ["—", "n", "not provided"] };
  $("#cmp").replaceChildren(
    h("thead", {}, h("tr", {}, h("th", { text: "" }), ...tools.map((t, i) => h("th", { class: i ? "" : "us", text: t })))),
    h("tbody", {}, ...rows.map(([name, v]) => h("tr", {}, h("td", { text: name }),
      ...[...v].map((c, i) => h("td", { class: i ? "" : "us" }, h("span", { class: sym[c][1], title: sym[c][2], "aria-label": sym[c][2], text: sym[c][0] })))))),
  );

  /* ───────── status board ───────── */
  const status = {
    available: [["Static files and SPA fallback", "gzip / brotli / zstd, precompressed files"], ["Streaming /v1/* proxy", "round-robin, failover, cooldown"], ["Multiple API keys", "constant-time check"], ["Rate limiting and load shedding", "per IP, concurrency cap, body and time limits"], ["Security headers", "CSP, HSTS, X-Frame-Options, COOP…"], ["Observability", "Prometheus, JSON stats, dashboard, x-request-id"], ["Operations", "/healthz, /readyz, --healthcheck, graceful shutdown"]],
    next: [["Native TLS (rustls)", "run without a proxy in front"], ["Latency histograms", "time to first token, total duration"], ["Per-backend counters", "requests and errors per upstream"]],
    planned: [["Per-key quotas", "requests per day / per minute per key"], ["Key reload without restart", "SIGHUP or file watch"], ["Response cache", "identical non-streamed requests"], ["Configuration hot reload", "change backends live"]],
  };
  for (const [k, items] of Object.entries(status)) $(`#st-${k}`).replaceChildren(...items.map(([t, s]) => h("li", {}, t, h("small", { text: s }))));

  /* ───────── active nav link ───────── */
  const links = $$(".nav nav a");
  const io = new IntersectionObserver((entries) => {
    for (const e of entries) if (e.isIntersecting) links.forEach((a) => a.classList.toggle("active", a.getAttribute("href") === "#" + e.target.id));
  }, { rootMargin: "-45% 0px -50% 0px" });
  links.forEach((a) => { const s = document.getElementById(a.getAttribute("href").slice(1)); if (s) io.observe(s); });
})();
