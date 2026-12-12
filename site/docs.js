// Shared page behavior for docs.html and config.html: syntax highlighting, copy buttons,
// heading anchors, the docs section filter, and sidebar scroll tracking.
// Plain browser JavaScript, no build step.
(() => {
  "use strict";

  const HL = window.MorrowHighlight || {
    highlight: (c) => String(c).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;"),
    langLabel: (l) => l,
  };
  const highlight = (code, langName) => HL.highlight(code, langName);

  async function copyText(btn, text) {
    try {
      await navigator.clipboard.writeText(text);
      const prev = btn.textContent;
      btn.textContent = "Copied";
      setTimeout(() => {
        btn.textContent = prev;
      }, 1400);
    } catch {
      // Clipboard unavailable (insecure context or denied permission).
    }
  }

  // Wrap every <pre data-lang> in a titled block with a copy button.
  function enhanceCodeBlocks(root) {
    root.querySelectorAll("pre[data-lang]").forEach((pre) => {
      if (pre.dataset.enhanced) return;
      pre.dataset.enhanced = "1";
      const lang = pre.dataset.lang;
      const raw = pre.textContent.replace(/^\n/, "").replace(/\s+$/, "");
      pre.innerHTML = `<code>${highlight(raw, lang)}</code>`;
      if (pre.dataset.bare !== undefined) return;
      const block = document.createElement("div");
      block.className = "code-block" + (lang === "text" ? " output" : "");
      const bar = document.createElement("div");
      bar.className = "code-block-bar";
      const label = document.createElement("span");
      label.className = "lang";
      label.textContent = pre.dataset.title || HL.langLabel(lang);
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "copy-btn";
      btn.textContent = "Copy";
      btn.addEventListener("click", () => copyText(btn, raw));
      bar.append(label, btn);
      pre.replaceWith(block);
      block.append(bar, pre);
    });
  }

  // Copy buttons that name their source with data-copy="<element id>".
  function wireCopyButtons(root) {
    root.querySelectorAll("button[data-copy]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const target = document.getElementById(btn.dataset.copy);
        if (target) copyText(btn, target.textContent.replace(/\s+$/, ""));
      });
    });
  }

  function addAnchors(root) {
    root.querySelectorAll(".doc-section h2[id], .doc-section h3[id], .doc-section h4[id]").forEach((h) => {
      if (h.querySelector(".anchor")) return;
      const a = document.createElement("a");
      a.className = "anchor";
      a.href = `#${h.id}`;
      a.setAttribute("aria-label", `Link to ${h.textContent.trim()}`);
      a.textContent = "#";
      h.append(a);
    });
  }

  // Docs sidebar: filter entries by the text of the section they point to.
  function setupSearch() {
    const input = document.getElementById("docs-filter");
    const nav = document.getElementById("docs-nav");
    const meta = document.getElementById("docs-filter-meta");
    const sidebar = document.querySelector(".docs-sidebar");
    if (!input || !nav) return;

    const entries = [];
    nav.querySelectorAll("li").forEach((li) => {
      const link = li.querySelector(":scope > a");
      if (!link) return;
      const id = link.getAttribute("href").slice(1);
      const heading = document.getElementById(id);
      const label = link.textContent.toLowerCase();
      let text = label;
      if (heading) {
        // Collect the heading's text plus everything up to the next heading of the same or higher level.
        const level = Number(heading.tagName.slice(1));
        let node = heading.nextElementSibling;
        while (node) {
          const tag = node.tagName;
          if (/^H[1-4]$/.test(tag) && Number(tag.slice(1)) <= level) break;
          if (node.classList.contains("doc-section")) break;
          text += " " + node.textContent;
          node = node.nextElementSibling;
        }
      }
      entries.push({ li, link, label, text: text.toLowerCase(), isGroup: link.classList.contains("group") });
    });

    const noResults = nav.querySelector(".no-results");

    function apply() {
      const terms = input.value.toLowerCase().trim().split(/\s+/).filter(Boolean);
      sidebar.classList.toggle("searching", terms.length > 0);
      if (!terms.length) {
        entries.forEach((e) => e.li.classList.remove("hidden"));
        meta.textContent = "";
        if (noResults) noResults.classList.remove("show");
        return;
      }
      let hits = 0;
      entries.forEach((e) => {
        if (e.isGroup) return;
        const match = terms.every((t) => e.text.includes(t));
        e.li.classList.toggle("hidden", !match);
        if (match) hits += 1;
      });
      entries.forEach((e) => {
        if (!e.isGroup) return;
        const visibleChild = e.li.querySelector("ol li:not(.hidden)");
        const selfMatch = terms.every((t) => e.text.includes(t));
        e.li.classList.toggle("hidden", !visibleChild && !selfMatch);
      });
      meta.textContent = hits === 1 ? "1 matching topic (Enter to open)" : `${hits} matching topics${hits ? " (Enter to open best match)" : ""}`;
      if (noResults) noResults.classList.toggle("show", hits === 0);
    }

    input.addEventListener("input", apply);
    input.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") {
        // An exact title like Rust should win over an earlier mention in Install.
        const query = input.value.toLowerCase().trim();
        const matches = entries.filter(e => !e.isGroup && !e.li.classList.contains("hidden"));
        const first = (matches.find(e => e.label === query)
          || matches.find(e => e.label.includes(query)) || matches[0])?.link;
        if (first) {
          ev.preventDefault();
          input.blur();
          first.click();
        }
      } else if (ev.key === "Escape") {
        input.value = "";
        apply();
        input.blur();
      }
    });
    document.addEventListener("keydown", (ev) => {
      const tag = (ev.target && ev.target.tagName) || "";
      if (ev.key === "/" && !/^(INPUT|TEXTAREA|SELECT)$/.test(tag)) {
        ev.preventDefault();
        input.focus();
      }
    });
  }

  // Highlight the sidebar entry of the heading currently near the top of the viewport.
  function setupScrollSpy() {
    const nav = document.getElementById("docs-nav");
    if (!nav || !("IntersectionObserver" in window)) return;
    const links = new Map();
    nav.querySelectorAll("a[href^='#']").forEach((a) => links.set(a.getAttribute("href").slice(1), a));
    const headings = [...links.keys()].map((id) => document.getElementById(id)).filter(Boolean);
    let current = null;

    // Keep the highlighted entry inside the scrolling topic list on desktop.
    function keepVisible(link) {
      const box = nav.getBoundingClientRect();
      if (!box.height || nav.scrollHeight <= nav.clientHeight) return;
      const row = link.getBoundingClientRect();
      if (row.top < box.top + 8) nav.scrollTop -= box.top + 8 - row.top;
      else if (row.bottom > box.bottom - 40) nav.scrollTop += row.bottom - (box.bottom - 40);
    }

    const observer = new IntersectionObserver(
      (items) => {
        items.forEach((item) => {
          if (!item.isIntersecting) return;
          const link = links.get(item.target.id);
          if (!link || link === current) return;
          if (current) current.classList.remove("current");
          current = link;
          const group = link.closest("ol ol") && link.closest("ol ol").parentElement.querySelector(":scope > a.group");
          nav.querySelectorAll("a.group.current").forEach((g) => g.classList.remove("current"));
          if (group) group.classList.add("current");
          link.classList.add("current");
          keepVisible(link);
        });
      },
      { rootMargin: "-80px 0px -70% 0px", threshold: 0 },
    );
    headings.forEach((h) => observer.observe(h));
  }

  function setupMobileToggle() {
    const btn = document.getElementById("docs-toggle");
    const sidebar = document.querySelector(".docs-sidebar");
    if (!btn || !sidebar) return;
    const input = document.getElementById("docs-filter");
    const narrow = window.matchMedia("(max-width: 920px)");

    function setOpen(open) {
      sidebar.classList.toggle("open", open);
      btn.setAttribute("aria-expanded", String(open));
    }

    // On small screens the topic list is an overlay, so close it (and drop any filter
    // that keeps it open) once the reader picks a topic or taps outside it.
    function dismiss() {
      setOpen(false);
      if (narrow.matches && input && input.value) {
        input.value = "";
        input.dispatchEvent(new Event("input"));
      }
    }

    btn.addEventListener("click", () => setOpen(!sidebar.classList.contains("open")));
    sidebar.querySelectorAll(".docs-nav a").forEach((a) => a.addEventListener("click", dismiss));
    document.addEventListener("click", (ev) => {
      if (narrow.matches && !sidebar.contains(ev.target)) dismiss();
    });
    document.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape" && sidebar.classList.contains("open")) setOpen(false);
    });
  }

  const picker = document.querySelector(".release-picker");
  if (picker) {
    document.addEventListener("click", event => {
      if (!picker.contains(event.target) || event.target.closest("a")) picker.open = false;
    });
    document.addEventListener("keydown", event => {
      if (event.key === "Escape" && picker.open) {
        picker.open = false;
        picker.querySelector("summary").focus();
      }
    });
  }

  window.MorrowDocs = { highlight, enhanceCodeBlocks, copyText };

  enhanceCodeBlocks(document);
  wireCopyButtons(document);
  addAnchors(document);
  setupSearch();
  setupScrollSpy();
  setupMobileToggle();
})();
