// Config page: switch between the four showcase examples.
// Highlighting and copy buttons come from docs.js.
(() => {
  "use strict";

  const tabs = [...document.querySelectorAll("[data-showcase-tab]")];
  const panels = [...document.querySelectorAll("[data-showcase-panel]")];
  if (!tabs.length) return;

  function show(key, focus) {
    tabs.forEach((tab) => {
      const active = tab.dataset.showcaseTab === key;
      tab.classList.toggle("active", active);
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
      if (active && focus) tab.focus();
    });
    panels.forEach((panel) => {
      panel.hidden = panel.dataset.showcasePanel !== key;
    });
  }

  tabs.forEach((tab, i) => {
    tab.addEventListener("click", () => show(tab.dataset.showcaseTab, false));
    tab.addEventListener("keydown", (ev) => {
      const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[ev.key];
      if (!step) return;
      ev.preventDefault();
      const next = tabs[(i + step + tabs.length) % tabs.length];
      show(next.dataset.showcaseTab, true);
    });
  });

  // `/config.html#routing` opens that example; the tab button carries the matching id.
  function showFromHash() {
    const match = tabs.find((t) => `#${t.dataset.showcaseTab}` === location.hash);
    if (match) show(match.dataset.showcaseTab, false);
    return Boolean(match);
  }

  if (!showFromHash()) show(tabs[0].dataset.showcaseTab, false);
  window.addEventListener("hashchange", showFromHash);
})();
