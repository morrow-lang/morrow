// Home page: the three-app hero and the workbench of three live demos beside one
// editable Morrow editor.
//
// One Web Worker runs the zero-import WASM module (the real compiler and VM). Each demo
// lives in /demos/ and gets the same small context: the worker RPC, the shared editor,
// a status badge, and the output pane under the editor. Every demo has a "Share link"
// button that writes a `#v2.` link with the demo, its edited source, and its inputs;
// opening that link restores the same state.

import { $, $$, h, put, tok } from "./labs/dom.js";
import { createEditor } from "./labs/editor.js";
import { copyText, debounce, fmtMs } from "./labs/format.js";
import { decodeDemoShare, encodeDemoShare, isDemoShareHash, shareUrl } from "./labs/share.js";
import { highlightSource } from "./labs/syntax.js";
import { RuntimeWorker } from "./labs/worker-client.js";
import { TW_MODULE, TW_RULE, TW_WORLD, createTinyWorld } from "./demos/tiny-world.js";
import { AG_SOURCE, AG_TOOLS, createAiAgent } from "./demos/ai-agent.js";
import { PR_RULE, PR_SHOP, createProdRule } from "./demos/prod-rule.js";
import { createThreeApps } from "./demos/three-apps.js";

export const WORKBENCH_DEMOS = [
  {
    key: "tiny-world",
    file: "rule.mr",
    source: TW_RULE,
    libs: { "world.mr": TW_WORLD },
    module: TW_MODULE,
    create: createTinyWorld,
  },
  {
    key: "ai-agent",
    file: "triage.mr",
    source: AG_SOURCE,
    libs: { "mcp_tools.mr": AG_TOOLS },
    module: "main",
    create: createAiAgent,
  },
  {
    key: "prod-rule",
    file: "discount.mr",
    source: PR_RULE,
    libs: { "shop.mr": PR_SHOP },
    module: "main",
    create: createProdRule,
  },
];

function init() {
  const root = $("#workbench");
  if (!root) return;
  const editor = createEditor({ input: $("#wb-input"), hl: $("#wb-hl"), gutter: $("#wb-gutter") });
  const statusEl = $("#wb-status");
  const outLabel = $("#wb-out-label");
  const out = $("#wb-out");
  const fileEl = $("#wb-file");
  const libsSummary = $("#wb-libs-summary");
  const libsCode = $("#wb-libs-code");
  const scroller = root.querySelector(".wb-editor");
  const msg = $("#wb-msg");

  const worker = new RuntimeWorker();
  const apps = createThreeApps();
  const call = (op, payload) => worker.call(op, payload, 20000);
  const byKey = Object.fromEntries(WORKBENCH_DEMOS.map((d) => [d.key, d]));
  const sources = Object.fromEntries(WORKBENCH_DEMOS.map((d) => [d.key, d.source]));
  const started = {};
  let active = WORKBENCH_DEMOS[0].key;
  let ready = false;
  let pendingLink = null;

  function setStatus(text, kind) {
    statusEl.textContent = text;
    statusEl.className = `pg-badge ${kind || ""}`.trim();
  }

  function flash(text, kind) {
    msg.textContent = text;
    msg.className = `pg-toolbar-msg ${kind || ""}`.trim();
    clearTimeout(flash.timer);
    flash.timer = setTimeout(() => { msg.textContent = ""; }, 3600);
  }

  function report(label, state, ...children) {
    outLabel.textContent = label;
    out.dataset.state = state;
    put(out, ...children);
  }

  const instances = {};
  for (const demo of WORKBENCH_DEMOS) {
    instances[demo.key] = demo.create({
      call,
      flash,
      setStatus: (text, kind) => { if (active === demo.key) setStatus(text, kind); },
      report: (...args) => { if (active === demo.key) report(...args); },
      markErrors: (lines) => { if (active === demo.key) editor.markErrors(lines); },
      isActive: () => active === demo.key,
      source: () => (active === demo.key ? editor.value : sources[demo.key]),
      setSource: (text) => {
        sources[demo.key] = text;
        if (active === demo.key) editor.set(text);
      },
      revealErrors: () => {
        const row = scroller && root.querySelector("#wb-hl .ln-err");
        if (row && active === demo.key) scroller.scrollTop = Math.max(0, row.offsetTop - 48);
      },
    });
  }

  async function start(key, options) {
    if (!started[key]) started[key] = instances[key].ready(options);
    return started[key];
  }

  function renderLibs(demo) {
    const names = Object.keys(demo.libs);
    libsSummary.textContent = `Host interface: ${names.join(", ")} (read only)`;
    put(libsCode, highlightSource(names.map((n) => demo.libs[n].trimEnd()).join("\n\n")));
  }

  function select(key, keepHash) {
    if (!byKey[key]) return;
    if (active !== key) {
      sources[active] = editor.value;
      instances[active].leave();
    }
    active = key;
    const demo = byKey[key];
    $$("[data-demo]", root).forEach((tab) => {
      const on = tab.dataset.demo === key;
      tab.classList.toggle("active", on);
      tab.setAttribute("aria-selected", String(on));
      tab.tabIndex = on ? 0 : -1;
    });
    $$("[data-demo-panel]", root).forEach((panel) => { panel.hidden = panel.dataset.demoPanel !== key; });
    root.dataset.demo = key;
    fileEl.textContent = demo.file;
    editor.clearMarks();
    editor.set(sources[key]);
    if (scroller) scroller.scrollTop = 0;
    renderLibs(demo);
    if (!keepHash) history.replaceState(null, "", "#workbench");
    if (ready) {
      setStatus("Checking", "warn");
      start(key).then(() => {
        if (active === key) instances[key].enter();
      });
    }
  }

  function shareState(key) {
    const state = instances[key].shareState();
    return { demo: key, source: key === active ? editor.value : sources[key], ...state };
  }

  // Write the current state of `key` into the address bar and, when asked, copy it.
  async function share(key, copy, button) {
    const hash = encodeDemoShare(shareState(key));
    if (!hash) {
      flash("This script is too large for a share link", "err");
      return null;
    }
    history.replaceState(null, "", hash);
    root.dataset.shared = hash;
    if (copy) {
      const copied = button ? await copyText(button, shareUrl(hash)) : false;
      flash(copied ? "Link copied: it reopens this exact demo state" : "Share link is in the address bar", "ok");
    }
    return hash;
  }

  // Open a `#v2.` link: switch to its demo, load its source, and restore its inputs.
  async function openLink(link) {
    sources[link.demo] = link.source;
    if (active === link.demo) editor.set(link.source);
    select(link.demo, true);
    await start(link.demo, { autoplay: false });
    await instances[link.demo].restore(link);
    root.dataset.restored = link.demo;
    root.scrollIntoView({ block: "start" });
  }

  function route() {
    const named = { "#orders": "prod-rule", "#agent": "ai-agent", "#world": "tiny-world" }[location.hash];
    if (named) {
      select(named, true);
      root.scrollIntoView({ block: "start" });
      return;
    }
    if (!isDemoShareHash(location.hash)) return;
    const link = decodeDemoShare(location.hash);
    if (!link || !byKey[link.demo]) {
      flash("That share link could not be read", "err");
      return;
    }
    if (ready) openLink(link);
    else pendingLink = link;
  }

  $$("[data-demo]", root).forEach((tab, i, all) => {
    tab.addEventListener("click", () => select(tab.dataset.demo, false));
    tab.addEventListener("keydown", (event) => {
      const move = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
      if (!move) return;
      event.preventDefault();
      const next = all[(i + move + all.length) % all.length];
      select(next.dataset.demo, false);
      next.focus();
    });
  });
  $$("[data-share]", root).forEach((button) => {
    button.addEventListener("click", () => share(button.dataset.share, true, button));
  });
  $("#wb-reset").addEventListener("click", () => {
    const demo = byKey[active];
    sources[active] = demo.source;
    editor.set(demo.source);
    editor.markErrors([]);
    if (scroller) scroller.scrollTop = 0;
    if (ready) instances[active].reset();
    flash("Demo restored", "ok");
  });
  $("#wb-format").addEventListener("click", async () => {
    const res = await call("format", { source: editor.value });
    if (!res.ok) {
      flash("Format needs a file that parses", "err");
    } else if (res.source === editor.value) {
      flash("Already formatted", "ok");
    } else {
      editor.set(res.source);
      sources[active] = res.source;
      instances[active].onSourceChange();
      flash("Formatted with morrow fmt", "ok");
    }
  });

  const changed = debounce(() => {
    if (ready) instances[active].onSourceChange();
  }, 220);
  editor.onChange = () => {
    sources[active] = editor.value;
    changed();
  };

  select(active, true);
  route();
  window.addEventListener("hashchange", route);

  setStatus("Loading WASM", "warn");
  report("Runtime", "loading", tok("dim", "Loading the real compiler and VM (zero-import WASM)..."));
  worker.init(20000).then(async (info) => {
    if (!info.ok) {
      setStatus("WASM failed to load", "err");
      if (apps) apps.unavailable();
      report("Runtime", "error", tok("err", info.error || "the WASM module did not load"));
      return;
    }
    ready = true;
    if (apps) apps.start(call);
    root.dataset.ready = "true";
    root.dataset.wasmMs = String(Math.round(info.elapsedMs || 0));
    put($("#wb-wasm"), h("span", { class: "ws-dot" }), `Real compiler and VM: WASM ready in ${fmtMs(info.elapsedMs || 0)}, 0 host imports`);
    if (pendingLink) {
      const link = pendingLink;
      pendingLink = null;
      await openLink(link);
    } else {
      await start(active);
      instances[active].enter();
    }
  });
}

if (typeof document !== "undefined") init();
