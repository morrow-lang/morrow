// Mobile navigation for every page. Below 960px the primary links fold behind a menu
// button. Without this script the links simply wrap under the logo (see styles.css),
// so the header stays usable either way. Plain browser JavaScript, no build step.
(() => {
  "use strict";

  const header = document.querySelector("header.nav");
  const toggle = document.getElementById("nav-toggle");
  const links = document.getElementById("nav-links");
  if (!header || !toggle || !links) return;

  header.classList.add("nav-js");

  function setOpen(open) {
    header.classList.toggle("open", open);
    toggle.setAttribute("aria-expanded", String(open));
    toggle.setAttribute("aria-label", open ? "Close navigation menu" : "Open navigation menu");
  }

  toggle.addEventListener("click", () => setOpen(!header.classList.contains("open")));

  // Same-page links such as /#install should not leave the menu covering the target.
  links.addEventListener("click", (ev) => {
    if (ev.target.closest("a")) setOpen(false);
  });

  document.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape" && header.classList.contains("open")) {
      setOpen(false);
      toggle.focus();
    }
  });

  document.addEventListener("click", (ev) => {
    if (header.classList.contains("open") && !header.contains(ev.target)) setOpen(false);
  });

  // Leaving the narrow layout closes the menu so it cannot reopen stale later.
  const wide = window.matchMedia("(min-width: 961px)");
  const onChange = () => { if (wide.matches) setOpen(false); };
  if (wide.addEventListener) wide.addEventListener("change", onChange);
  else if (wide.addListener) wide.addListener(onChange);
})();
