// Shared page behavior for docs.html and config.html: syntax highlighting, copy buttons,
// heading anchors, the docs section filter, and sidebar scroll tracking.
// Plain browser JavaScript, no build step.
(() => {
  "use strict";

  const LANGS = {
    morrow: {
      label: "morrow",
      line: "//",
      kw: "import as pub const record enum fn extern let mut if else match for in while break continue return true false type test mock",
      ty: "Int Float Bool String Unit List Map Option Result Some None Ok Err",
    },
    rust: {
      label: "rust",
      line: "//",
      kw: "use let mut fn pub struct enum impl match if else loop for in while break continue return true false as ref move async await where self Self crate mod const static trait type unsafe dyn",
      ty: "Some None Ok Err Vec String Option Result Box Arc",
    },
    toml: { label: "toml", line: "#", kw: "true false", ty: "" },
    ini: { label: "ini", line: "#", kw: "true false", ty: "" },
    json: { label: "json", line: null, kw: "true false null", ty: "" },
    sh: {
      label: "shell",
      line: "#",
      kw: "morrow cargo git curl tar cd npm code mkdir cp jq yq kubectl terraform hx go python3 swift zig echo export",
      ty: "",
      flags: true,
    },
    c: {
      label: "c",
      line: "//",
      block: true,
      kw: "#include #define static const struct typedef return if else for while void int char size_t uint64_t int64_t NULL sizeof",
      ty: "",
    },
    cpp: {
      label: "c++",
      line: "//",
      block: true,
      kw: "#include auto const return if else for while void int std namespace using static struct class template typename",
      ty: "",
    },
    zig: {
      label: "zig",
      line: "//",
      kw: "const var fn pub try defer errdefer return if else switch for while struct anyerror error null undefined true false",
      ty: "",
    },
    go: {
      label: "go",
      line: "//",
      kw: "package import func var const return if else for range defer go nil true false err type struct",
      ty: "",
    },
    python: {
      label: "python",
      line: "#",
      kw: "import from def async await return with as if else for in raise None True False class try except",
      ty: "",
    },
    swift: {
      label: "swift",
      line: "//",
      kw: "import let var func try await async throws throw return if else guard case catch do in for switch",
      ty: "",
    },
    lua: { label: "lua", line: "--", kw: "local function return end if then else true false require", ty: "" },
    text: { label: "output", line: null, kw: "", ty: "" },
  };

  for (const lang of Object.values(LANGS)) {
    lang.kwSet = new Set(lang.kw.split(/\s+/).filter(Boolean));
    lang.tySet = new Set(lang.ty.split(/\s+/).filter(Boolean));
  }

  const ESC = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" };
  const esc = (s) => s.replace(/[&<>"]/g, (c) => ESC[c]);
  const span = (cls, s) => `<span class="${cls}">${esc(s)}</span>`;

  function buildRegex(lang) {
    const parts = [];
    if (lang.block) parts.push(String.raw`\/\*[\s\S]*?\*\/`);
    if (lang.line === "//") parts.push(String.raw`\/\/[^\n]*`);
    if (lang.line === "#") parts.push(String.raw`(?:^|(?<=\s))#[^\n]*`);
    if (lang.line === "--") parts.push(String.raw`--[^\n]*`);
    const comment = parts.length ? `(${parts.join("|")})` : "(\\b\\B)";
    const string = String.raw`(r#"[\s\S]*?"#|[rfb]?"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*')`;
    const number = String.raw`(\b\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?\b)`;
    const flag = lang.flags ? String.raw`((?<=\s)--?[A-Za-z][\w-]*)` : "(\\b\\B)";
    const ident = String.raw`(#?[A-Za-z_][A-Za-z0-9_]*)`;
    return new RegExp(`${comment}|${string}|${number}|${flag}|${ident}`, "gm");
  }

  function highlight(code, langName) {
    const lang = LANGS[langName] || LANGS.text;
    if (langName === "text" || !LANGS[langName]) return highlightOutput(code);
    const re = buildRegex(lang);
    let out = "";
    let last = 0;
    let m;
    while ((m = re.exec(code)) !== null) {
      if (m[0] === "") {
        re.lastIndex += 1;
        continue;
      }
      out += esc(code.slice(last, m.index));
      last = m.index + m[0].length;
      const [tok, cm, str, num, flag, id] = m;
      if (cm) out += span("tok-cm", tok);
      else if (str) out += span(langName === "json" && code[last] === ":" ? "tok-ty" : "tok-str", tok);
      else if (num && !(langName === "sh" && /[\w./-]/.test(code[m.index - 1] || ""))) out += span("tok-num", tok);
      else if (num) out += esc(tok);
      else if (flag) out += span("tok-ty", tok);
      else if (id) {
        // Shell: only color a command name in command position, not inside URLs or paths.
        if (langName === "sh" && lang.kwSet.has(id) && !/(^|[|;&(]|\$)\s*$/.test(code.slice(code.lastIndexOf("\n", m.index - 1) + 1, m.index))) out += esc(id);
        else if (lang.kwSet.has(id)) out += span("tok-kw", id);
        else if (lang.tySet.has(id)) out += span("tok-ty", id);
        else if (/^\s*\(/.test(code.slice(last, last + 4)) && langName !== "sh") out += span("tok-fn", id);
        else if (/^[A-Z]/.test(id) && langName !== "sh") out += span("tok-ty", id);
        else out += esc(id);
      } else out += esc(tok);
    }
    out += esc(code.slice(last));
    return out;
  }

  // Terminal output: color pass/fail words and dim stats, nothing else.
  function highlightOutput(code) {
    return esc(code)
      .replace(/^(error(?:\[[EW]\d{4}\])?|trap \[\w+\])/gm, '<span class="tok-err">$1</span>')
      .replace(/^(warning\[W\d{4}\])/gm, '<span class="tok-num">$1</span>')
      .replace(/\b(ok|passed|replay ok)\b(?=[.:\s]|$)/g, '<span class="tok-ok">$1</span>')
      .replace(/(= (?:help|fix|stats|note)[^\n]*)/g, '<span class="tok-dim">$1</span>');
  }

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
      label.textContent = pre.dataset.title || (LANGS[lang] ? LANGS[lang].label : lang);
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
      let text = link.textContent;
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
      entries.push({ li, link, text: text.toLowerCase(), isGroup: link.classList.contains("group") });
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
      meta.textContent = hits === 1 ? "1 matching topic (Enter to open)" : `${hits} matching topics${hits ? " (Enter to open first)" : ""}`;
      if (noResults) noResults.classList.toggle("show", hits === 0);
    }

    input.addEventListener("input", apply);
    input.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") {
        const first = nav.querySelector("ol ol li:not(.hidden) > a");
        if (first) {
          ev.preventDefault();
          location.hash = first.getAttribute("href");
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
    const observer = new IntersectionObserver(
      (items) => {
        items.forEach((item) => {
          if (!item.isIntersecting) return;
          const link = links.get(item.target.id);
          if (!link || link === current) return;
          if (current) current.classList.remove("current");
          link.classList.add("current");
          current = link;
          const group = link.closest("ol ol") && link.closest("ol ol").parentElement.querySelector(":scope > a.group");
          nav.querySelectorAll("a.group.current").forEach((g) => g.classList.remove("current"));
          if (group) group.classList.add("current");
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
    btn.addEventListener("click", () => {
      const open = sidebar.classList.toggle("open");
      btn.setAttribute("aria-expanded", String(open));
    });
    sidebar.querySelectorAll(".docs-nav a").forEach((a) => {
      a.addEventListener("click", () => {
        sidebar.classList.remove("open");
        btn.setAttribute("aria-expanded", "false");
      });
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
