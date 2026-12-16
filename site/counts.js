// Listen independently so a blocked script or request cannot break the demos.
(() => {
  "use strict";
  if (!["https://morrow-lang.org", "https://www.morrow-lang.org"].includes(location.origin) ||
      navigator.webdriver || navigator.globalPrivacyControl || navigator.doNotTrack === "1") return;

  const sent = new Set();
  async function count(action) {
    if (document.visibilityState !== "visible" || sent.has(action)) return;
    sent.add(action);
    try {
      await fetch("/_events/" + action, {
        method: "POST",
        headers: { "X-Site-Event": "1" },
        credentials: "omit",
        referrerPolicy: "no-referrer",
        redirect: "error",
        keepalive: true,
      });
    } catch {
      // No retries or local storage.
    }
  }

  const page = document.body.classList.contains("playground-page") ? "playground-view" : "view";
  document.addEventListener("visibilitychange", () => count(page));
  count(page);
  document.addEventListener("morrow:game-run", () => count("game-run"));
  document.addEventListener("morrow:rule-change", () => count("rule-change"));
  document.addEventListener("click", (event) => {
    const link = event.target.closest("a[href]");
    if (!link) return;
    if (link.origin === location.origin && link.pathname === "/docs.html") count("docs");
    if (link.origin === "https://github.com" && /^\/morrow-lang\/morrow(\/|$)/.test(link.pathname)) count("github");
  });
})();
