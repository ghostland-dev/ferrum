// Shared by every page: the mobile menu, and the theme button on pages without their own script.
(() => {
  "use strict";
  const header = document.querySelector(".nav");
  const btn = document.getElementById("menu");
  if (header && btn) {
    const set = (open) => {
      header.classList.toggle("open", open);
      btn.setAttribute("aria-expanded", String(open));
      btn.setAttribute("aria-label", open ? "Close the menu" : "Open the menu");
      btn.textContent = open ? "✕" : "☰";
    };
    btn.addEventListener("click", () => set(!header.classList.contains("open")));
    header.addEventListener("click", (e) => { if (e.target.closest("nav a")) set(false); });
    addEventListener("keydown", (e) => { if (e.key === "Escape") set(false); });
    matchMedia("(min-width: 1001px)").addEventListener("change", (m) => { if (m.matches) set(false); });
  }

  if (document.body.classList.contains("about-page")) {
    document.getElementById("theme").addEventListener("click", () => {
      const root = document.documentElement;
      const dark = root.dataset.theme ? root.dataset.theme === "dark" : matchMedia("(prefers-color-scheme: dark)").matches;
      root.dataset.theme = dark ? "light" : "dark";
      try { localStorage.setItem("ferrum-theme", root.dataset.theme); } catch (_) {}
    });
  }
})();
