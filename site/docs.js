(() => {
  "use strict";
  const REPO = "https://github.com/ghostland-dev/ferrum";
  const DOCS = [
    { id: "CONFIGURATION", title: "Configuration", group: "Guides" },
    { id: "DEPLOYMENT", title: "Deployment", group: "Guides" },
    { id: "CLUSTERING", title: "Clustering", group: "Guides" },
    { id: "TROUBLESHOOTING", title: "Troubleshooting", group: "Guides" },
    { id: "API", title: "HTTP API", group: "Reference" },
    { id: "ARCHITECTURE", title: "Architecture", group: "Reference" },
    { id: "OBSERVABILITY", title: "Observability", group: "Reference" },
    { id: "SECURITY", title: "Security model", group: "Reference" },
    { id: "DEVELOPMENT", title: "Development", group: "Project" },
    { id: "CONTRIBUTING", title: "Contributing", group: "Project", root: true },
    { id: "CHANGELOG", title: "Changelog", group: "Project", root: true },
  ];
  const $ = (s) => document.querySelector(s);
  const cache = {};

  /* theme (same behaviour as the home page) */
  $("#theme").addEventListener("click", () => {
    const root = document.documentElement;
    const dark = root.dataset.theme ? root.dataset.theme === "dark" : matchMedia("(prefers-color-scheme: dark)").matches;
    root.dataset.theme = dark ? "light" : "dark";
    try { localStorage.setItem("ferrum-theme", root.dataset.theme); } catch (_) {}
  });

  /* ───────── tiny Markdown renderer (covers what the docs use) ───────── */
  const esc = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  const slug = (s) => s.toLowerCase().replace(/<[^>]+>/g, "").replace(/&[a-z]+;/g, "").replace(/[^\p{L}\p{N}\s_-]/gu, "").trim().replace(/\s/g, "-");

  let base = "docs/"; // folder of the document being rendered, relative to the repo root
  function link(href) {
    if (/^(https?:|mailto:|#)/.test(href)) return href;
    const [path, hash = ""] = href.split("#");
    const parts = [];
    for (const seg of (base + path).split("/")) {
      if (seg === "..") parts.pop(); else if (seg && seg !== ".") parts.push(seg);
    }
    const resolved = parts.join("/");
    if (resolved === "README.md") return "./" + (hash === "project-status" ? "#status" : "");
    const name = resolved.replace(/^docs\//, "").replace(/\.md$/i, "");
    const doc = DOCS.find((d) => d.id === name && (d.root ? resolved === name + ".md" : resolved === "docs/" + name + ".md"));
    if (doc) return `docs.html?p=${doc.id}${hash ? "#" + hash : ""}`;
    return `${REPO}/${/\.[a-z]+$/i.test(resolved) ? "blob" : "tree"}/main/${resolved}${hash ? "#" + hash : ""}`;
  }

  function inline(s) {
    const codes = [];
    s = s.replace(/`([^`]+)`/g, (_, c) => `\u0000${codes.push(c) - 1}\u0000`);
    s = esc(s);
    s = s.replace(/&lt;(https?:\/\/[^&\s]+)&gt;/g, (_, u) => `<a href="${u}">${u}</a>`);
    s = s.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_, t, u) => `<a href="${esc(link(u.replace(/&amp;/g, "&")))}">${t}</a>`);
    s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    s = s.replace(/(^|[\s(])\*([^*\s][^*]*)\*/g, "$1<em>$2</em>");
    s = s.replace(/(^|[\s(])_([^_\s][^_]*)_(?=[\s.,;:)]|$)/g, "$1<em>$2</em>");
    return s.replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${esc(codes[i])}</code>`);
  }

  function render(md) {
    const lines = md.replace(/\r/g, "").split("\n");
    const out = [], toc = [];
    let i = 0;
    const isTableSep = (l) => /^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)*\|?\s*$/.test(l);
    const cells = (l) => l.trim().replace(/^\|/, "").replace(/\|$/, "").split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, "|"));
    while (i < lines.length) {
      const l = lines[i];
      if (/^```/.test(l)) {
        const lang = l.slice(3).trim(); const buf = []; i++;
        while (i < lines.length && !/^```/.test(lines[i])) buf.push(lines[i++]);
        i++;
        if (lang === "mermaid") {
          out.push(`<figure class="diagram"><pre class="diagram-src">${esc(buf.join("\n"))}</pre></figure>`);
          continue;
        }
        out.push(`<div class="code-box"><button class="copy" type="button">Copy</button><pre><code${lang ? ` data-lang="${esc(lang)}"` : ""}>${esc(buf.join("\n"))}</code></pre></div>`);
        continue;
      }
      const hm = /^(#{1,4})\s+(.*)$/.exec(l);
      if (hm) {
        const n = hm[1].length, html = inline(hm[2]), id = slug(html);
        if (n === 2 || n === 3) toc.push({ n, id, text: html.replace(/<[^>]+>/g, "") });
        out.push(`<h${n} id="${id}">${html}${n > 1 ? ` <a class="anchor" href="#${id}" aria-label="Link to this section">#</a>` : ""}</h${n}>`);
        i++; continue;
      }
      if (/^\s*\|/.test(l) && i + 1 < lines.length && isTableSep(lines[i + 1])) {
        const head = cells(l); i += 2; const rows = [];
        while (i < lines.length && /^\s*\|/.test(lines[i])) rows.push(cells(lines[i++]));
        out.push(`<div class="table-wrap"><table class="tbl"><thead><tr>${head.map((c) => `<th>${inline(c)}</th>`).join("")}</tr></thead><tbody>${rows.map((r) => `<tr>${r.map((c) => `<td>${inline(c)}</td>`).join("")}</tr>`).join("")}</tbody></table></div>`);
        continue;
      }
      if (/^\s*([-*]|\d+\.)\s+/.test(l)) {
        const ordered = /^\s*\d+\./.test(l); const items = [];
        while (i < lines.length && (/^\s*([-*]|\d+\.)\s+/.test(lines[i]) || (/^\s{2,}\S/.test(lines[i]) && items.length))) {
          const m = /^\s*(?:[-*]|\d+\.)\s+(.*)$/.exec(lines[i]);
          if (m && !/^\s{2,}/.test(lines[i])) items.push(m[1]); else items[items.length - 1] += " " + lines[i].trim();
          i++;
        }
        const li = items.map((t) => {
          const task = /^\[( |x)\]\s+(.*)$/.exec(t);
          return task ? `<li class="task"><input type="checkbox" disabled${task[1] === "x" ? " checked" : ""}> ${inline(task[2])}</li>` : `<li>${inline(t)}</li>`;
        }).join("");
        out.push(ordered ? `<ol>${li}</ol>` : `<ul>${li}</ul>`);
        continue;
      }
      if (/^>\s?/.test(l)) {
        const buf = [];
        while (i < lines.length && /^>\s?/.test(lines[i])) buf.push(lines[i++].replace(/^>\s?/, ""));
        out.push(`<blockquote>${inline(buf.join(" "))}</blockquote>`);
        continue;
      }
      if (/^\s*(---|\*\*\*)\s*$/.test(l)) { out.push("<hr>"); i++; continue; }
      if (!l.trim()) { i++; continue; }
      const buf = [];
      while (i < lines.length && lines[i].trim() && !/^(#{1,4}\s|```|>|\s*\||\s*([-*]|\d+\.)\s+)/.test(lines[i])) buf.push(lines[i++]);
      out.push(`<p>${inline(buf.join(" "))}</p>`);
    }
    return { html: out.join("\n"), toc };
  }

  /* ───────── loading ───────── */
  async function fetchDoc(d) {
    if (!cache[d.id]) {
      const r = await fetch(`docs/${d.id}.md`, { cache: "no-cache" });
      if (!r.ok) throw new Error(r.status);
      cache[d.id] = await r.text();
    }
    return cache[d.id];
  }

  /* ───────── Mermaid diagrams: loaded only for pages that have one ───────── */
  const MERMAID = {
    src: "https://cdn.jsdelivr.net/npm/mermaid@13.0.0/dist/mermaid.min.js",
    integrity: "sha256-v4VTMtkJyKXsmUwXPgEhEN6gCf8fxdVizXNqdtSXG8U=",
  };
  let mermaidLoad = null;
  function loadMermaid() {
    mermaidLoad ||= new Promise((resolve, reject) => {
      const s = document.createElement("script");
      Object.assign(s, { src: MERMAID.src, integrity: MERMAID.integrity, crossOrigin: "anonymous", referrerPolicy: "no-referrer" });
      s.onload = () => (window.mermaid ? resolve(window.mermaid) : reject(new Error("mermaid missing")));
      s.onerror = () => { mermaidLoad = null; reject(new Error("mermaid failed to load")); };
      document.head.append(s);
    });
    return mermaidLoad;
  }
  let diagramSeq = 0;
  async function drawDiagrams() {
    const boxes = [...document.querySelectorAll("#doc figure.diagram")];
    if (!boxes.length) return;
    let mermaid;
    try { mermaid = await loadMermaid(); } catch (_) { return; } // the source stays readable
    const css = getComputedStyle(document.documentElement);
    const v = (n) => css.getPropertyValue(n).trim();
    const dark = document.documentElement.dataset.theme ? document.documentElement.dataset.theme === "dark" : matchMedia("(prefers-color-scheme: dark)").matches;
    mermaid.initialize({
      startOnLoad: false, securityLevel: "strict", theme: "base", darkMode: dark,
      fontFamily: 'system-ui, -apple-system, "Segoe UI", Inter, sans-serif',
      themeVariables: {
        darkMode: dark, background: v("--card"), fontSize: "14px",
        primaryColor: v("--bg2"), primaryTextColor: v("--ink"), primaryBorderColor: v("--accent"),
        secondaryColor: v("--card"), tertiaryColor: v("--bg"), lineColor: v("--mute"), textColor: v("--ink"),
        clusterBkg: v("--bg"), clusterBorder: v("--line"), edgeLabelBackground: v("--card"),
        actorBkg: v("--bg2"), actorBorder: v("--accent"), actorTextColor: v("--ink"), actorLineColor: v("--line"),
        signalColor: v("--ink"), signalTextColor: v("--ink"), labelBoxBkgColor: v("--bg2"), labelBoxBorderColor: v("--line"),
        noteBkgColor: v("--bg2"), noteBorderColor: v("--line"), noteTextColor: v("--ink"),
        sequenceNumberColor: "#ffffff", activationBkgColor: v("--bg2"), activationBorderColor: v("--accent"),
        attributeBackgroundColorOdd: v("--card"), attributeBackgroundColorEven: v("--bg2"),
      },
    });
    for (const box of boxes) {
      const src = box.querySelector(".diagram-src");
      try {
        const { svg } = await mermaid.render(`diagram-${++diagramSeq}`, src.textContent);
        let out = box.querySelector(".diagram-svg");
        if (!out) { out = document.createElement("div"); out.className = "diagram-svg"; box.append(out); }
        out.innerHTML = svg;
        box.classList.add("drawn");
      } catch (_) { box.classList.remove("drawn"); }
    }
  }
  $("#theme").addEventListener("click", () => { if (mermaidLoad) drawDiagrams(); });
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => { if (mermaidLoad) drawDiagrams(); });

  const nav = $("#doc-nav");
  const side = $(".docs-side"), contents = $("#docs-menu");
  const openContents = (open) => { side.classList.toggle("open", open); contents.setAttribute("aria-expanded", String(open)); };
  contents.addEventListener("click", () => openContents(!side.classList.contains("open")));
  let group = "";
  for (const d of DOCS) {
    if (d.group !== group) { group = d.group; nav.insertAdjacentHTML("beforeend", `<p class="eyebrow">${group}</p>`); }
    nav.insertAdjacentHTML("beforeend", `<a href="docs.html?p=${d.id}" data-id="${d.id}">${d.title}</a>`);
  }

  async function show(id, hash, push) {
    const d = DOCS.find((x) => x.id === id) || DOCS[0];
    if (push) history.pushState({}, "", `docs.html?p=${d.id}${hash ? "#" + hash : ""}`);
    nav.querySelectorAll("a").forEach((a) => a.classList.toggle("active", a.dataset.id === d.id));
    document.title = `${d.title}: Ferrum docs`;
    $("#doc-edit").href = `${REPO}/edit/main/${d.root ? "" : "docs/"}${d.id}.md`;
    base = d.root ? "" : "docs/";
    try {
      const { html, toc } = render(await fetchDoc(d));
      $("#doc").innerHTML = html;
      drawDiagrams();
      $("#doc-toc").innerHTML = toc.map((t) => `<li class="l${t.n}"><a href="#${t.id}">${t.text}</a></li>`).join("");
    } catch (e) {
      $("#doc").innerHTML = `<h1>${d.title}</h1><p>This page could not be loaded. Read it <a href="${REPO}/blob/main/${d.root ? "" : "docs/"}${d.id}.md">on GitHub</a>.</p>`;
      $("#doc-toc").innerHTML = "";
    }
    const idx = DOCS.indexOf(d), prev = DOCS[idx - 1], next = DOCS[idx + 1];
    $("#doc-pager").innerHTML = `${prev ? `<a href="docs.html?p=${prev.id}" data-id="${prev.id}">← ${prev.title}</a>` : ""}${next ? `<a href="docs.html?p=${next.id}" data-id="${next.id}">${next.title} →</a>` : ""}`;
    if (hash) { const el = document.getElementById(hash); if (el) { el.scrollIntoView(); return; } }
    if (push) scrollTo(0, 0);
  }

  const params = () => new URLSearchParams(location.search).get("p") || DOCS[0].id;
  show(params(), decodeURIComponent(location.hash.slice(1)), false);
  addEventListener("popstate", () => show(params(), decodeURIComponent(location.hash.slice(1)), false));

  document.addEventListener("click", async (e) => {
    const copy = e.target.closest(".copy");
    if (copy) {
      const text = copy.parentElement.querySelector("code").textContent;
      try { await navigator.clipboard.writeText(text); copy.textContent = "Copied"; } catch (_) { copy.textContent = "Select and copy"; }
      setTimeout(() => (copy.textContent = "Copy"), 1400);
      return;
    }
    const a = e.target.closest("a[href^='docs.html?p=']");
    if (a && !e.metaKey && !e.ctrlKey) {
      e.preventDefault();
      const u = new URL(a.href);
      $("#doc-results").hidden = true;
      openContents(false);
      show(u.searchParams.get("p"), decodeURIComponent(u.hash.slice(1)), true);
    }
  });

  /* ───────── search across every document ───────── */
  const search = $("#doc-search"), results = $("#doc-results");
  let timer;
  search.addEventListener("input", () => {
    clearTimeout(timer);
    timer = setTimeout(async () => {
      const q = search.value.trim().toLowerCase();
      if (q.length < 2) { results.hidden = true; return; }
      const hits = [];
      for (const d of DOCS) {
        let md; try { md = await fetchDoc(d); } catch (_) { continue; }
        let section = d.title, anchor = "";
        for (const line of md.split("\n")) {
          const h = /^#{1,4}\s+(.*)$/.exec(line);
          if (h) { section = h[1].replace(/`/g, ""); anchor = slug(inline(h[1])); }
          if (line.toLowerCase().includes(q) && !hits.some((x) => x.d === d && x.anchor === anchor)) hits.push({ d, section, anchor, line: line.replace(/[`*|#>]/g, "").trim() });
          if (hits.length > 30) break;
        }
      }
      results.innerHTML = hits.length
        ? hits.slice(0, 20).map((x) => `<li><a href="docs.html?p=${x.d.id}${x.anchor ? "#" + x.anchor : ""}"><b>${esc(x.d.title)} › ${esc(x.section)}</b><span>${esc(x.line.slice(0, 110))}</span></a></li>`).join("")
        : `<li class="none">No results for “${esc(q)}”</li>`;
      results.hidden = false;
    }, 150);
  });
})();
