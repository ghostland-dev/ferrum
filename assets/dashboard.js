(() => {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const NS = "http://www.w3.org/2000/svg";
  let key = "";
  try { key = sessionStorage.getItem("ferrum-key") || ""; } catch (_) {}
  $("key").value = key;
  $("key").addEventListener("input", (e) => {
    key = e.target.value.trim();
    try { sessionStorage.setItem("ferrum-key", key); } catch (_) {}
    tick();
  });

  const hist = [];
  let last = null;
  let usage = null;

  const fmtUptime = (s) => {
    const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
    return d ? `${d}d ${h}h` : h ? `${h}h ${m}m` : `${m}m ${s % 60}s`;
  };

  function spark() {
    const svg = $("spark");
    while (svg.firstChild) svg.removeChild(svg.firstChild);
    if (hist.length < 2) return;
    const max = Math.max(1, ...hist);
    const pts = hist.map((v, i) => `${(i / 59) * 300},${85 - (v / max) * 78}`).join(" ");
    const line = document.createElementNS(NS, "polyline");
    line.setAttribute("points", pts);
    line.setAttribute("fill", "none");
    line.setAttribute("stroke", "#e2571c");
    line.setAttribute("stroke-width", "2");
    line.setAttribute("vector-effect", "non-scaling-stroke");
    svg.appendChild(line);
  }

  function render(d) {
    for (const f of ["requests", "in_flight", "active_streams", "proxied", "failovers", "upstream_errors", "rate_limited", "unauthorized", "cache_hits", "prompt_tokens", "completion_tokens"]) {
      $(f).textContent = Number(d[f] || 0).toLocaleString();
    }
    const n = (v) => Number(v || 0).toLocaleString();
    const cur = d.currency || "USD";
    const money = (v) => `${Number(v || 0).toLocaleString(undefined, { maximumFractionDigits: 6 })} ${cur}`;
    const tok = (o) => (o.prompt_tokens || o.completion_tokens ? `, ${n(o.prompt_tokens)} prompt and ${n(o.completion_tokens)} completion tokens` : "") +
      (Number(o.spend) > 0 ? `, ${money(o.spend)}` : "");
    $("spend").textContent = Number(d.spend || 0).toLocaleString(undefined, { maximumFractionDigits: 4 });
    $("currency").textContent = `(${cur})`;
    $("uptime").textContent = fmtUptime(d.uptime_secs);
    if (last !== null) {
      const dt = Math.max(1, d.uptime_secs - last.t);
      const rps = Math.max(0, (d.requests - last.r) / dt);
      $("rps").textContent = rps.toFixed(1);
      hist.push(rps);
      if (hist.length > 60) hist.shift();
      spark();
    }
    last = { t: d.uptime_secs, r: d.requests };
    const box = $("backends");
    while (box.firstChild) box.removeChild(box.firstChild);
    const ms = (v) => (v === null || v === undefined ? "n/a" : v === "+Inf" ? "over 300 s" : `${Math.round(v * 1000)} ms`);
    for (const b of d.backends) {
      const row = document.createElement("div");
      row.className = "be";
      const dot = document.createElement("span");
      dot.className = "dot" + (b.up ? "" : " down");
      const url = document.createElement("span");
      url.className = "url";
      url.textContent = b.url;
      if (b.provider && b.provider !== "openai") url.title = `Requests translated to the ${b.provider} API`;
      const st = document.createElement("span");
      st.className = "st";
      st.textContent = `${b.up ? "available" : "paused"}, ${b.active} active, ${Number(b.requests).toLocaleString()} requests, ${Number(b.errors).toLocaleString()} errors, first byte p95 ${ms(b.ttfb_p95)}${tok(b)}`;
      row.append(dot, url, st);
      box.appendChild(row);
    }
    const routes = d.routes || [];
    $("routes-box").hidden = routes.length < 2;
    const rb = $("routes");
    while (rb.firstChild) rb.removeChild(rb.firstChild);
    for (const r of routes) {
      const row = document.createElement("div");
      row.className = "be";
      const name = document.createElement("span");
      name.className = "url";
      name.textContent = r.name === "default" ? "default (UPSTREAM_URLS)" : r.name;
      const st = document.createElement("span");
      st.className = "st";
      st.textContent = `${n(r.requests)} requests${tok(r)}, to ${r.backends.join(", ")}`;
      row.append(name, st);
      rb.appendChild(row);
    }
    const kb = $("keys");
    if (d.keys && d.keys.length) {
      while (kb.firstChild) kb.removeChild(kb.firstChild);
      for (const k of d.keys) {
        const row = document.createElement("div");
        row.className = "be";
        const name = document.createElement("span");
        name.className = "url";
        name.textContent = k.name;
        const st = document.createElement("span");
        st.className = "st";
        const u = usage && usage.keys.find((x) => x.name === k.name);
        const b = u && u.budget;
        const sb = u && u.spend_budget;
        const scope = usage && usage.scope === "cluster" ? " across the cluster" : "";
        st.textContent = `${n(k.requests)} requests, ${n(k.rate_limited)} over quota${tok(k)}` +
          (b ? `, budget ${n(b.used)} of ${n(b.tokens)} tokens per ${b.period}${scope}${b.remaining === 0 ? " (used up)" : ""}` : "") +
          (sb ? `, spent ${money(sb.used)} of ${money(sb.amount)} per ${sb.period}${scope}${Number(sb.remaining) === 0 ? " (used up)" : ""}` : "") +
          (Number(k.spend_exceeded) > 0 ? `, ${n(k.spend_exceeded)} refused over spend` : "");
        row.append(name, st);
        kb.appendChild(row);
      }
    }
    $("meta").textContent = `Version ${d.version}, instance ${d.instance}, rate limits ${d.shared_limits ? "shared through Redis" : "local to this instance"}, tracing ${d.tracing ? "on" : "off"}${d.draining ? ", draining" : ""}.`;
  }

  async function tick() {
    try {
      const r = await fetch("/_ferrum/stats", {
        cache: "no-store",
        headers: key ? { Authorization: "Bearer " + key } : {},
      });
      if (r.status === 401) { $("status").textContent = "API key required or invalid"; return; }
      const stats = await r.json();
      try {
        const u = await fetch("/_ferrum/usage", { cache: "no-store", headers: key ? { Authorization: "Bearer " + key } : {} });
        usage = u.ok ? await u.json() : null;
      } catch (_) { usage = null; }
      render(stats);
      $("status").textContent = "Online, refreshing every 2 s";
    } catch (_) {
      $("status").textContent = "Offline";
    }
  }
  setInterval(tick, 2000);
  tick();
})();
