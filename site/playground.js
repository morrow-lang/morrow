// Morrow playground entry point.
//
// One shared Web Worker runs the real compiler and VM (see /wasm-worker.js). Each lab
// lives in its own module under /labs/ and gets the same small context: the worker RPC,
// the editor, its preset, and a toolbar message. The checkpoint lab also starts two
// workers of its own.

import { $, $$, h, put, withCode } from "./labs/dom.js";
import { createEditor } from "./labs/editor.js";
import { copyText, fmtBytes, fmtInt, fmtMs } from "./labs/format.js";
import { LAB_ALIASES, LAB_ORDER, PRESETS, sourcesFor } from "./labs/presets.js";
import { decodeDemoShare, decodeShare, isDemoShareHash, isShareHash } from "./labs/share.js";
import { highlightSource } from "./labs/syntax.js";
import { RuntimeWorker } from "./labs/worker-client.js";
import { createCapabilitiesLab } from "./labs/capabilities.js";
import { createCheckpointLab } from "./labs/checkpoint.js";
import { createConfigLab } from "./labs/config.js";
import { createDiagnosticsLab } from "./labs/diagnostics.js";
import { createTestsLab } from "./labs/tests.js";
import { createTimeTravelLab } from "./labs/time-travel.js";
import { createProfilerLab } from "./labs/profiler.js";
import { createTourLab } from "./labs/tour.js";

// `gzip -9` size of assets/morrow_wasm-1.5.0.wasm (2,932,115 bytes raw).
const GZIP_BYTES = 895600;

const worker = new RuntimeWorker();
const rpc = (op, payload) => worker.call(op, payload);

const editor = createEditor({ input: $("#pg-input"), hl: $("#pg-hl"), gutter: $("#pg-gutter") });
const toolbarMsg = $("#pg-toolbar-msg");
const state = {
  lab: LAB_ORDER[0],
  sources: Object.fromEntries(LAB_ORDER.map((key) => [key, PRESETS[key].source])),
  ready: false,
};
let pendingShare = null;

function flash(text, kind) {
  toolbarMsg.textContent = text;
  toolbarMsg.className = `pg-toolbar-msg ${kind || ""}`.trim();
  clearTimeout(flash.timer);
  flash.timer = setTimeout(() => { toolbarMsg.textContent = ""; }, 3200);
}

function contextFor(key) {
  const preset = PRESETS[key];
  return {
    rpc,
    editor,
    preset,
    flash,
    isActive: () => state.lab === key,
    sources: () => sourcesFor(preset, editor.value),
  };
}

const labs = {
  diagnostics: createDiagnosticsLab(contextFor("diagnostics")),
  v09: createTourLab(contextFor("v09")),
  profiler: createProfilerLab(contextFor("profiler")),
  config: createConfigLab(contextFor("config")),
  replay: createTimeTravelLab(contextFor("replay")),
  checkpoint: createCheckpointLab(contextFor("checkpoint")),
  capabilities: createCapabilitiesLab(contextFor("capabilities")),
  tests: createTestsLab(contextFor("tests")),
};

function renderLibs() {
  const libs = PRESETS[state.lab].libs;
  const names = Object.keys(libs);
  const box = $("#pg-libs");
  box.hidden = names.length === 0;
  if (!names.length) return;
  $("#pg-libs-summary").textContent = `Host interface: ${names.map((n) => `${n}.mr`).join(", ")} (read only)`;
  put($("#pg-libs-code"), highlightSource(names.map((n) => libs[n]).join("\n")));
}

function enterLab() {
  const lab = labs[state.lab];
  if (pendingShare && pendingShare.lab === state.lab && lab.openShare) {
    const link = pendingShare;
    pendingShare = null;
    lab.openShare(link);
  } else if (lab.enter) {
    lab.enter();
  }
}

function selectLab(key, keepHash) {
  if (!PRESETS[key]) return;
  const leaving = state.lab !== key;
  if (leaving) {
    state.sources[state.lab] = editor.value;
    if (labs[state.lab].leave) labs[state.lab].leave();
  }
  state.lab = key;
  $$("[data-lab]").forEach((button) => {
    const active = button.dataset.lab === key;
    button.classList.toggle("active", active);
    button.setAttribute("aria-selected", String(active));
    button.tabIndex = active ? 0 : -1;
  });
  $$("[data-lab-panel]").forEach((panel) => { panel.hidden = panel.dataset.labPanel !== key; });
  $$("[data-lab-extra]").forEach((panel) => { panel.hidden = panel.dataset.labExtra !== key; });
  $("#pg-file").textContent = PRESETS[key].file;
  toolbarMsg.textContent = "";
  put($("#pg-blurb"), withCode(PRESETS[key].blurb));
  editor.clearMarks();
  editor.set(state.sources[key]);
  editor.onChange = labs[key].onChange || null;
  renderLibs();
  if (!keepHash && location.hash !== `#${key}`) history.replaceState(null, "", `#${key}`);
  if (state.ready) enterLab();
}

// A `#v1.` lab link as the lab key it opens, with old lab names mapped to new ones.
function v1Link(hash) {
  const link = decodeShare(hash);
  if (!link || typeof link.lab !== "string") return null;
  const lab = Object.prototype.hasOwnProperty.call(LAB_ALIASES, link.lab) ? LAB_ALIASES[link.lab] : link.lab;
  return Object.prototype.hasOwnProperty.call(labs, lab) ? { ...link, lab } : null;
}

// A `#v2.` Replay demo link as the fields the Replay lab reads from a v1 link.
function v2Link(hash) {
  const link = decodeDemoShare(hash);
  if (!link || link.demo !== "replay") return null;
  const { inputs } = link;
  return {
    lab: "replay",
    source: link.source,
    export: inputs.export,
    args: inputs.args,
    replies: inputs.replies,
    fuel: inputs.fuel,
    fork_call: inputs.fork_call,
    fork_reply: inputs.fork_reply,
    at: link.tick,
  };
}

// Open whatever the address bar names: a lab, an old lab alias, or a share link.
function route() {
  if (isShareHash(location.hash) || isDemoShareHash(location.hash)) {
    const link = isShareHash(location.hash) ? v1Link(location.hash) : v2Link(location.hash);
    if (link && labs[link.lab].openShare) {
      pendingShare = link;
      if (state.lab === link.lab && state.ready) enterLab();
      else selectLab(link.lab, true);
      return;
    }
    flash("That share link could not be read", "err");
  }
  const name = location.hash.replace("#", "");
  const key = LAB_ALIASES[name] || name;
  if (PRESETS[key] && key !== state.lab) selectLab(key, true);
}

$$("[data-lab]").forEach((button, i, all) => {
  button.addEventListener("click", () => selectLab(button.dataset.lab, false));
  button.addEventListener("keydown", (event) => {
    const move = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (!move) return;
    event.preventDefault();
    const next = all[(i + move + all.length) % all.length];
    selectLab(next.dataset.lab, false);
    next.focus();
  });
});

$("#pg-format").addEventListener("click", async () => {
  const res = await rpc("format", { source: editor.value });
  if (!res.ok) {
    flash("Format needs a file that parses", "err");
  } else if (res.source === editor.value) {
    flash("Already formatted", "ok");
  } else {
    editor.set(res.source);
    if (editor.onChange) editor.onChange();
    flash("Formatted with morrow fmt", "ok");
  }
});
$("#pg-reset").addEventListener("click", () => {
  editor.set(PRESETS[state.lab].source);
  if (labs[state.lab].reset) labs[state.lab].reset();
  if (editor.onChange) editor.onChange();
  flash("Preset restored", "ok");
});
$("#pg-copy").addEventListener("click", (event) => copyText(event.currentTarget, editor.value));

// Status bar and benchmark.
const statusEl = $("#wasm-status");
const benchBtn = $("#wasm-bench");
const benchOut = $("#wasm-bench-out");

function statusPill(kind, title, ...children) {
  return h("span", { class: `ws-pill ${kind || ""}`.trim(), title }, ...children);
}

benchBtn.addEventListener("click", async () => {
  benchBtn.disabled = true;
  benchOut.textContent = "Creating 1,000 fresh sandboxes...";
  const res = await rpc("bench_sandboxes", { count: 1000 });
  benchBtn.disabled = false;
  if (!res.ok) {
    benchOut.textContent = res.error || "benchmark failed";
    return;
  }
  const ms = res.elapsedMs || 0;
  const perSandbox = (ms * 1000) / res.count;
  put(benchOut, h("strong", null, fmtInt(res.count)), " fresh VMs created and executed in ",
    h("strong", null, fmtMs(ms)),
    ` (${perSandbox.toFixed(2)} µs per sandbox, ${fmtInt(res.total_fuel)} fuel total) in your browser.`);
});

// The Lua and Rhai cards hold static page text; highlight.js escapes it before markup.
if (window.MorrowHighlight) {
  $$(".vs-card pre[data-lang]").forEach((pre) => {
    pre.innerHTML = window.MorrowHighlight.highlight(pre.textContent || "", pre.dataset.lang || "text");
  });
}

selectLab(LAB_ORDER[0], true);
route();
window.addEventListener("hashchange", route);

worker.init().then((info) => {
  if (!info.ok) {
    put(statusEl, statusPill("err", null, h("span", { class: "ws-dot" }),
      `WASM failed to load: ${info.error || "init failed"}`));
    return;
  }
  state.ready = true;
  $(".vs-engine.morrow").textContent = `Morrow v${info.version}`;
  put(statusEl,
    statusPill("ok", null, h("span", { class: "ws-dot" }), `WASM ready in ${fmtMs(info.elapsedMs || 0)}`),
    statusPill("", "WebAssembly.Module.imports(module).length === 0, checked in your browser",
      h("strong", null, String(info.importsCount)), " host imports"),
    statusPill("", `${fmtInt(info.wasmBytes)} bytes raw (${fmtBytes(info.wasmBytes)})`,
      `~${Math.round(GZIP_BYTES / 1024)} KiB gzipped`),
    statusPill("amber", null, `Morrow v${info.version}`),
    statusPill("", info.stdModules.join(", "), `${info.stdModules.length} stdlib modules`));
  benchBtn.disabled = false;
  enterLab();
});
