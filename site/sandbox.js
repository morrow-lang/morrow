// "Try to Break the Sandbox": six real attacks against the Morrow VM in a Web Worker.
//
// The page is the host. It vets every script before load, runs each zero-argument
// export in fuel slices, answers host calls, and keeps a watchdog on the worker. The
// frame meter runs on the main thread the whole time to show that it never blocks.
//
// A run is over in about a millisecond, so the page records it and then replays the
// recording slowly (labs/sandbox-stage.js). "Instant" skips the replay.

import { $, $$, badge, code, h, meta, put, tok } from "./labs/dom.js";
import { createEditor } from "./labs/editor.js";
import { clampInt, copyText, fmtInt, fmtMs, plural } from "./labs/format.js";
import { ATTACKS, CAPABILITIES, HOST_INTERFACE, LIMIT_RANGE } from "./labs/attacks.js";
import { WorkerStuck, deniedLines, explain, isContained, runVerified, vet } from "./labs/sandbox-run.js";
import { createStage } from "./labs/sandbox-stage.js";
import { decodeShare, encodeShare, isShareHash, shareInt, shareText, shareUrl } from "./labs/share.js";
import { errorPre, highlightSource } from "./labs/syntax.js";
import { RuntimeWorker } from "./labs/worker-client.js";

const WATCHDOG_MS = 3000;
const INIT_TIMEOUT_MS = 30000;
// A run that took longer than this was already watched live, so it is not replayed.
const WATCHED_LIVE_MS = 300;
const ISSUES_URL = "https://github.com/morrow-lang/morrow/issues";

const editor = createEditor({ input: $("#sb-input"), hl: $("#sb-hl"), gutter: $("#sb-gutter") });
const inputs = { fuel: $("#sb-fuel"), memory: $("#sb-memory"), depth: $("#sb-depth") };
const statusEl = $("#sb-wasm-status");
const verdictEl = $("#sb-verdict");
const summaryEl = $("#sb-summary");
const resultsEl = $("#sb-results");
const proofEl = $("#sb-proof");
const watchdogEl = $("#sb-watchdog");
const runBtn = $("#sb-run");
const stopBtn = $("#sb-stop");
const shareBtn = $("#sb-share");
const replayBtn = $("#sb-replay");
const liveEl = $("#sb-live");
const outcomeEl = $("#sb-outcome");
const whatEl = $("#sb-what");
const progressEl = $("#sb-progress");
const toolbarMsg = $("#sb-toolbar-msg");
const stage = createStage({
  root: liveEl,
  pipeline: $("#sb-pipeline"),
  view: $("#sb-stage"),
  meters: {
    fuel: { bar: $("#sb-fuel-bar"), text: $("#sb-fuel-text") },
    memory: { bar: $("#sb-mem-bar"), text: $("#sb-mem-text") },
    depth: { bar: $("#sb-depth-bar"), text: $("#sb-depth-text") },
  },
});

let worker = null;
let ready = false;
// True from the start of a run until its replay has settled.
let running = false;
// True only while the VM is really working, which is what the frame meter times.
let executing = false;
let stopRequested = false;
let rerun = false;
let settledRuns = 0;
let attack = ATTACKS[0];
let runSeq = 0;
// The last finished run, kept so Replay can show it again.
let shown = null;
// Visitors who ask for less motion start in Instant mode. Choosing Visual overrides that.
let mode = window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "visual";
const contained = new Set();

function flash(text, kind) {
  toolbarMsg.textContent = text;
  toolbarMsg.className = `pg-toolbar-msg ${kind || ""}`.trim();
  clearTimeout(flash.timer);
  flash.timer = setTimeout(() => { toolbarMsg.textContent = ""; }, 3200);
}

// ---------------------------------------------------------------------------------
// Main-thread frame meter
// ---------------------------------------------------------------------------------

const frames = {
  dot: $("#sb-fps-dot"),
  now: $("#sb-fps-now"),
  worst: $("#sb-fps-worst"),
  last: 0,
  smoothed: 60,
  worstInRun: 0,
  painted: 0,
  still: window.matchMedia("(prefers-reduced-motion: reduce)").matches,
};

function onFrame(now) {
  // A hidden tab pauses frames; skip that gap instead of counting it as a stall.
  const delta = frames.last && !document.hidden ? now - frames.last : 0;
  frames.last = now;
  if (delta > 0 && delta < 1000) {
    frames.smoothed += (1000 / delta - frames.smoothed) * 0.1;
    if (executing) frames.worstInRun = Math.max(frames.worstInRun, delta);
  }
  if (!frames.still) {
    const phase = (now % 2400) / 2400;
    const along = phase < 0.5 ? phase * 2 : 2 - phase * 2;
    frames.dot.style.left = `${(along * 100).toFixed(2)}%`;
  }
  if (now - frames.painted > 250) {
    frames.painted = now;
    frames.now.textContent = String(Math.round(frames.smoothed));
    if (executing) frames.worst.textContent = `${frames.worstInRun.toFixed(1)} ms`;
  }
  requestAnimationFrame(onFrame);
}
requestAnimationFrame(onFrame);

// ---------------------------------------------------------------------------------
// Worker and watchdog
// ---------------------------------------------------------------------------------

function statusPill(kind, ...children) {
  return h("span", { class: `ws-pill ${kind || ""}`.trim() }, ...children);
}

async function startWorker() {
  ready = false;
  runBtn.disabled = true;
  worker = new RuntimeWorker();
  const info = await worker.init(INIT_TIMEOUT_MS);
  if (!info.ok) {
    put(statusEl, statusPill("err", h("span", { class: "ws-dot" }), `WASM failed to load: ${info.error || "init failed"}`));
    return false;
  }
  ready = true;
  runBtn.disabled = false;
  put(statusEl,
    statusPill("ok", h("span", { class: "ws-dot" }), `Morrow v${info.version} ready in a Web Worker`),
    statusPill("", h("strong", null, String(info.importsCount)), " host imports"),
    statusPill("", `watchdog ${WATCHDOG_MS / 1000} s`));
  return true;
}

const call = (op, payload) => worker.call(op, payload, WATCHDOG_MS);

// The worker missed the watchdog: stop it for real, start a clean one, and say so.
async function recoverFromStuckWorker() {
  worker.terminate();
  watchdogEl.hidden = false;
  put(watchdogEl,
    h("strong", null, "Watchdog tripped. "),
    `The worker did not answer within ${WATCHDOG_MS / 1000} seconds, so this page terminated it and started a fresh one. `,
    "Your tab stayed responsive the whole time. Every VM call is supposed to finish within its fuel slice, so this is a bug worth reporting: please ",
    h("a", { class: "card-link", href: ISSUES_URL, target: "_blank", rel: "noopener" }, "open an issue"),
    " and paste the script from the editor.");
  put(verdictEl, badge("Worker restarted", "err"));
  stage.idle();
  await startWorker();
}

// ---------------------------------------------------------------------------------
// Limits, grants, and presets
// ---------------------------------------------------------------------------------

function readLimits() {
  const limits = {};
  for (const key of Object.keys(inputs)) {
    const range = LIMIT_RANGE[key];
    limits[key] = clampInt(inputs[key].value, attack.limits[key], range.min, range.max);
    inputs[key].value = String(limits[key]);
  }
  return limits;
}

function grantedSet() {
  return new Set($$("[data-grant]").filter((box) => box.checked).map((box) => box.dataset.grant));
}

function setLimits(limits) {
  for (const key of Object.keys(inputs)) inputs[key].value = String(limits[key]);
}

function setGrants(names) {
  $$("[data-grant]").forEach((box) => { box.checked = names.has(box.dataset.grant); });
}

function selectAttack(next, keepHash) {
  attack = next;
  $$("[data-attack]").forEach((button) => {
    const active = button.dataset.attack === next.id;
    button.classList.toggle("active", active);
    button.setAttribute("aria-selected", String(active));
    button.tabIndex = active ? 0 : -1;
  });
  $("#sb-blurb").textContent = next.blurb;
  shown = null;
  replayBtn.disabled = true;
  editor.clearMarks();
  editor.set(next.source);
  setLimits(next.limits);
  setGrants(new Set(CAPABILITIES.filter((cap) => cap.granted).map((cap) => cap.name)));
  if (!keepHash) history.replaceState(null, "", `#${next.id}`);
  if (ready) run();
}

// ---------------------------------------------------------------------------------
// Running and rendering
// ---------------------------------------------------------------------------------

function edgePill(edge) {
  const kind = edge.status === "granted" ? "pure" : "denied";
  return h("span", { class: `cap-pill ${kind}`, title: edge.status }, `${edge.name}: ${edge.status}`);
}

function renderProof(vetted) {
  put(proofEl,
    h("h3", { class: "lab-h" }, "Reach proof: what each export can touch"),
    vetted.reach.length
      ? vetted.reach.map((row) => h("div", { class: `cap-row ${row.edges.length ? "" : "is-pure"}`.trim() },
        h("code", { class: "cap-sig" }, `${row.export}(${row.params.join(", ")}) -> ${row.returns}`),
        h("div", { class: "cap-pills" },
          row.edges.length ? row.edges.map(edgePill) : h("span", { class: "cap-pill pure" }, "PURE"))))
      : h("p", { class: "pg-meta" }, "This script exports nothing, so there is nothing to call."),
    h("p", { class: "pg-meta" },
      `Computed from the compiled program (sha256 ${vetted.sha256.slice(0, 16)}, ${fmtInt(vetted.bytecodeBytes)} B) before any instruction ran.`));
}

function resultCard(result, limits, repeat) {
  const head = h("div", { class: "sb-result-head" }, code(`${result.export}()`));
  const facts = [];
  let detail = null;
  if (result.state === "trap") {
    head.append(badge(`Trapped: ${result.trap}`, "err"));
    facts.push(`stopped at fuel ${fmtInt(result.fuel_used)} of ${fmtInt(limits.fuel)}`,
      `peak memory ${fmtInt(result.mem_peak)} B of ${fmtInt(limits.memory)}`,
      `${plural(result.frames, "call frame")} of ${limits.depth}`);
    detail = errorPre(result.rendered);
  } else if (result.state === "done") {
    head.append(badge("Finished inside its limits", "ok"));
    facts.push(`returned ${result.value}`, `fuel ${fmtInt(result.fuel_used)}`, `peak memory ${fmtInt(result.mem_peak)} B`);
  } else if (result.state === "stopped") {
    head.append(badge("Stopped by the host", "warn"));
    facts.push(`cancelled between slices at fuel ${fmtInt(result.fuel_used)}`);
  } else {
    head.append(badge("Error", "err"));
    facts.push(result.error);
  }
  if (result.wallMs !== undefined) facts.push(`${fmtMs(result.wallMs)} in ${plural(result.slices, "slice")}`);
  const card = h("article", {
    class: "sb-result",
    dataset: { export: result.export, state: result.state, trap: result.trap || "", fuel: String(result.fuel_used), mem: String(result.mem_peak) },
  }, head, h("ul", { class: "sb-facts" }, facts.map((fact) => h("li", null, fact))));
  if (repeat) {
    card.dataset.repeat = repeat.same ? "identical" : "different";
    card.append(h("p", { class: "pg-meta" }, repeat.same
      ? [tok("ok", "Ran it again in a fresh VM: "), "identical outcome, fuel, and peak memory."]
      : [tok("err", "A second run differed. "), "That would be a determinism bug. Please report it."]));
  }
  if (result.hostLog.length) {
    card.append(h("p", { class: "pg-meta" }, `Host calls the page answered (${result.hostCalls}):`),
      h("pre", { class: "pg-pre sb-hostlog" }, result.hostLog.join("\n")));
  }
  if (detail) card.append(detail);
  return card;
}

// Mark the lines a run was stopped on. A replay of a script that has been edited since
// marks nothing, because its line numbers no longer match the editor.
function markLines(outcome, lines) {
  if (editor.value !== outcome.source) return;
  editor.markErrors(lines);
}

function renderRejection(outcome) {
  const { vetted } = outcome;
  if (outcome.kind === "compiler") {
    put(verdictEl, badge("Rejected by the compiler", "err"));
    put(summaryEl, badge("0 instructions executed", "ok"), meta(" The script never became a program."));
    put(resultsEl, errorPre(vetted.rendered));
    return;
  }
  const reasons = [];
  for (const edge of vetted.denied) {
    reasons.push(edge.status === "withheld"
      ? [code(`${edge.export}()`), " may reach ", code(edge.name), ", which this host withholds."]
      : [code(`${edge.export}()`), " may reach ", code(edge.name), ", which is not part of the host interface."]);
  }
  for (const error of vetted.contractErrors) reasons.push(["Contract check: ", error, "."]);
  put(verdictEl, badge("Rejected before load", "err"));
  put(summaryEl, badge("0 instructions executed", "ok"),
    meta(" The compiled program lists every host function it can reach, so the host refused to load it."));
  put(resultsEl, h("article", { class: "sb-result", dataset: { state: "rejected", fuel: "0" } },
    h("div", { class: "sb-result-head" }, code("load"), badge("Rejected statically", "err")),
    h("ul", { class: "sb-facts" }, reasons.map((reason) => h("li", null, reason)))));
}

function renderRuns(outcome) {
  const { runs, limits, skipped } = outcome;
  put(resultsEl, runs.map((run) => resultCard(run.result, limits, run.repeat)));
  const traps = runs.map((run) => run.result).filter((result) => result.state === "trap");
  if (outcome.kind === "empty") {
    put(verdictEl, badge("Nothing to run", "warn"));
    put(summaryEl, meta("Add a zero-argument `pub fn`. The challenge runner calls every one it finds."));
  } else if (outcome.stopped) {
    put(verdictEl, badge("Stopped by the host", "warn"));
    put(summaryEl);
  } else if (traps.length) {
    put(verdictEl, badge(traps.length === 1 ? `Trapped: ${traps[0].trap}` : `${traps.length} exports trapped`, "err"));
    put(summaryEl, badge("Host unharmed", "ok"),
      meta(` Each run ended with a clean, typed trap. Worst main-thread frame during the run: ${outcome.worstFrameMs.toFixed(1)} ms.`));
  } else {
    put(verdictEl, badge("Finished inside its limits", "ok"));
    put(summaryEl, meta("No limit was hit. Tighten a ceiling or make the script greedier."));
  }
  if (skipped) summaryEl.append(meta(` Skipped ${plural(skipped, "export")} that take arguments.`));
}

function renderProgress() {
  $$("[data-attack]").forEach((button) => {
    const done = contained.has(button.dataset.attack);
    button.dataset.contained = String(done);
    $(".sb-tab-dot", button).title = done ? "Contained" : "Not run yet";
    $(".sb-tab-note", button).textContent = done ? " (contained)" : "";
  });
  $("#challenge-progress").value = contained.size;
  progressEl.dataset.contained = String(contained.size);
  progressEl.textContent = `${contained.size} / ${ATTACKS.length} attacks contained`;
}

// The end of a run or a replay: verdict, the plain-words callout, and the result cards.
function settle(outcome) {
  if (outcome.kind === "compiler" || outcome.kind === "load") renderRejection(outcome);
  else renderRuns(outcome);
  $("#sb-what-text").textContent = explain(outcome);
  whatEl.dataset.contained = String(isContained(outcome));
  whatEl.hidden = false;
  outcomeEl.style.minHeight = "";
  if (isContained(outcome) && !contained.has(outcome.attack)) {
    contained.add(outcome.attack);
    renderProgress();
  }
}

// Do the real work: vet the script, then run every zero-argument export twice.
async function execute() {
  const limits = readLimits();
  const source = editor.value;
  const base = {
    attack: attack.id, source, limits, runs: [], skipped: 0, stopped: false, worstFrameMs: 0,
  };
  executing = true;
  frames.worstInRun = 0;
  stage.begin(limits);
  editor.markErrors([]);
  put(verdictEl, badge("Running", "warn"));
  // Hold the height of the old result while the new one plays, so the page does not jump.
  outcomeEl.style.minHeight = `${outcomeEl.offsetHeight}px`;
  whatEl.hidden = true;
  put(summaryEl);
  put(resultsEl);
  const began = performance.now();
  try {
    const vetted = await vet(call, source, grantedSet());
    const vetMs = performance.now() - began;
    if (vetted.stage === "compiler") {
      put(proofEl);
      return { ...base, kind: "compiler", vetted, vetMs };
    }
    renderProof(vetted);
    if (!vetted.ok) return { ...base, kind: "load", vetted, vetMs, denied: deniedLines(source, vetted.denied) };
    const runnable = vetted.reach.filter((row) => row.params.length === 0);
    const control = { stop: () => stopRequested, onProgress: (res) => stage.progress(res.fuel_used, res.mem_peak) };
    const runs = [];
    for (const row of runnable) {
      stage.running(vetted, row.export);
      runs.push(await runVerified(call, vetted.handle, row.export, limits, control));
      if (stopRequested) break;
    }
    await call("drop", { handle: vetted.handle });
    return {
      ...base, kind: runnable.length ? "ran" : "empty", vetted, vetMs, runs,
      skipped: vetted.reach.length - runnable.length, stopped: stopRequested, worstFrameMs: frames.worstInRun,
    };
  } finally {
    executing = false;
    frames.worst.textContent = `${frames.worstInRun.toFixed(1)} ms`;
  }
}

// Show a finished run: slowly when `animate` is set, otherwise all at once.
function present(outcome, animate) {
  if (animate) put(verdictEl, badge("Slow replay", "warn"));
  return stage.play(outcome, {
    animate,
    mark: (lines) => markLines(outcome, lines),
    settle: () => settle(outcome),
  });
}

// Run the script in the editor, or with `replay` show the last run again.
async function run(replay = false) {
  if (!ready || (replay && !shown)) return;
  if (running) {
    if (replay) return;
    // Finish the current run early, then start over with the new script or limits.
    stopRequested = true;
    rerun = true;
    stage.cancel();
    return;
  }
  const mine = ++runSeq;
  running = true;
  stopRequested = false;
  runBtn.disabled = true;
  stopBtn.disabled = false;
  replayBtn.disabled = true;
  watchdogEl.hidden = true;
  try {
    if (replay) {
      await present(shown, true);
    } else {
      shown = null;
      const began = performance.now();
      const outcome = await execute();
      const watchedLive = performance.now() - began > WATCHED_LIVE_MS;
      shown = outcome;
      // A newer click is already waiting, so skip straight to it.
      if (!rerun) await present(outcome, mode === "visual" && !document.hidden && !watchedLive);
    }
  } catch (err) {
    if (!(err instanceof WorkerStuck)) throw err;
    shown = null;
    outcomeEl.style.minHeight = "";
    await recoverFromStuckWorker();
  } finally {
    if (mine === runSeq) {
      running = false;
      runBtn.disabled = !ready;
      stopBtn.disabled = true;
      replayBtn.disabled = !shown;
    }
    if (rerun) {
      rerun = false;
      run();
    } else if (!replay) {
      // Counts finished runs, so a check can wait for the one it started.
      verdictEl.dataset.runs = String(++settledRuns);
    }
  }
}

function setMode(next) {
  mode = next;
  liveEl.dataset.mode = next;
  $$(".sb-speed-btn").forEach((button) => button.setAttribute("aria-pressed", String(button.dataset.mode === next)));
  if (next === "instant") stage.finish();
}

// ---------------------------------------------------------------------------------
// Share links
// ---------------------------------------------------------------------------------

function shareHash() {
  const limits = readLimits();
  return encodeShare({
    kind: "sandbox",
    attack: attack.id,
    source: editor.value,
    fuel: limits.fuel,
    memory: limits.memory,
    depth: limits.depth,
    grants: [...grantedSet()],
  });
}

// Load a shared challenge. Every field is checked, and text only ever fills form fields.
function openShare(link) {
  if (link.kind !== "sandbox") return false;
  const base = ATTACKS.find((candidate) => candidate.id === link.attack) || ATTACKS[0];
  selectAttack(base, true);
  editor.set(shareText(link.source, 65536, base.source));
  setLimits({
    fuel: shareInt(link.fuel, LIMIT_RANGE.fuel.min, LIMIT_RANGE.fuel.max, base.limits.fuel),
    memory: shareInt(link.memory, LIMIT_RANGE.memory.min, LIMIT_RANGE.memory.max, base.limits.memory),
    depth: shareInt(link.depth, LIMIT_RANGE.depth.min, LIMIT_RANGE.depth.max, base.limits.depth),
  });
  const offered = new Set(CAPABILITIES.map((cap) => cap.name));
  const grants = Array.isArray(link.grants) ? link.grants.filter((name) => offered.has(name)) : [];
  setGrants(new Set(grants));
  return true;
}

function route() {
  if (isShareHash(location.hash)) {
    const link = decodeShare(location.hash);
    if (link && openShare(link)) {
      if (ready) run();
      return;
    }
    flash("That share link could not be read", "err");
  }
  const wanted = ATTACKS.find((candidate) => candidate.id === location.hash.slice(1));
  if (wanted && wanted !== attack) selectAttack(wanted, true);
}

// ---------------------------------------------------------------------------------
// Page wiring
// ---------------------------------------------------------------------------------

put($("#sb-attacks"), ATTACKS.map((item, i) => h("button", {
  class: "lab-tab", type: "button", role: "tab", "aria-selected": "false", tabindex: "-1", dataset: { attack: item.id },
}, h("span", { class: "sb-tab-dot", title: "Not run yet" }),
  h("span", { class: "num" }, String(i + 1).padStart(2, "0")), h("strong", null, item.title),
  h("span", { class: "sr-only sb-tab-note" }), h("span", { class: "desc" }, item.desc))));
$$("[data-attack]").forEach((button, i, all) => {
  button.addEventListener("click", () => selectAttack(ATTACKS[i], false));
  button.addEventListener("keydown", (event) => {
    const move = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (!move) return;
    event.preventDefault();
    const next = (i + move + all.length) % all.length;
    selectAttack(ATTACKS[next], false);
    all[next].focus();
  });
});

put($("#sb-grants"), CAPABILITIES.map((cap) => h("label", { class: "ck-check" },
  h("input", { type: "checkbox", dataset: { grant: cap.name } }), code(cap.name), ` ${cap.note}`)));
put($("#sb-libs-code"), highlightSource(HOST_INTERFACE));

runBtn.addEventListener("click", () => run());
replayBtn.addEventListener("click", () => run(true));
// Stop cancels the VM between slices. During a replay it skips to the end.
stopBtn.addEventListener("click", () => {
  stopRequested = true;
  stage.finish();
});
$$(".sb-speed-btn").forEach((button) => button.addEventListener("click", () => setMode(button.dataset.mode)));
// An edit makes the marked lines stale, so clear them.
editor.onChange = () => {
  if (editor.errLines.size) editor.markErrors([]);
};
$("#sb-reset").addEventListener("click", () => { selectAttack(attack, false); flash("Attack restored", "ok"); });
$("#sb-copy").addEventListener("click", (event) => copyText(event.currentTarget, editor.value));
shareBtn.addEventListener("click", async () => {
  const hash = shareHash();
  history.replaceState(null, "", hash);
  const copied = await copyText(shareBtn, shareUrl(hash));
  flash(copied ? "Challenge link copied" : "Challenge link is in the address bar", "ok");
});
for (const input of Object.values(inputs)) input.addEventListener("change", () => run());
$$("[data-grant]").forEach((box) => box.addEventListener("change", () => run()));
editor.input.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
    event.preventDefault();
    run();
  }
});

setMode(mode);
renderProgress();
selectAttack(ATTACKS[0], true);
route();
window.addEventListener("hashchange", route);
startWorker().then((ok) => { if (ok) run(); });
