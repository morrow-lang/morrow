// Lab 01, Morrow Replay: record one run, scrub across every instruction, then fork it.
//
// A pure export is opened directly with `debug_open`. An export that reaches host
// functions is first recorded through the stepped VM with the visitor's replies, and the
// resulting transcript is opened instead. Either way the session replays offline.
//
// Every host call of the active timeline is listed (`debug_calls`). Clicking one forks a
// new timeline with a different reply (`debug_fork`); calls the recording cannot answer
// pause the fork until the visitor or the simulator supplies them (`debug_provide`).
// Finished timelines compare side by side (`debug_compare`) and export as a regression
// test (`debug_test`).

import { $, badge, code, h, put, svg, tok } from "./dom.js";
import { clampInt, copyText, debounce, fmtInt } from "./format.js";
import { ReplyBook, defaultPlain, enumChoices, recordedToPlain, recordedToText, setPath } from "./host-values.js";
import { recordRun, typedArgs } from "./stepped-run.js";
import { encodeDemoShare, shareInt, shareText, shareUrl } from "./share.js";
import { renderedNodes } from "./syntax.js";

const MAX_FUEL = 200000;
const SPARK_W = 600;
const SPARK_H = 56;
const RUN_LIMITS = { memory: 1048576, depth: 64 };
const MAX_AUTOFILL = 32;
const MAX_REPLY_CHARS = 4096;

// Pick the simulated reply for a call the recording cannot answer: the preset's table,
// then the visitor's reply list, then a harmless default of the extern's return type.
export function simulatedReply(preset, schema, externName) {
  if (preset.simulate && Object.prototype.hasOwnProperty.call(preset.simulate, externName)) {
    return preset.simulate[externName];
  }
  const ext = ((schema && schema.externs) || []).find((x) => x.name === externName);
  return ext ? defaultPlain(ext.return, schema) : null;
}

// One line per field change: `decision: Decision::Rejected -> Decision::Approved`.
export function diffLines(diff) {
  if (!diff || !diff.changes) return [];
  return diff.changes.map((c) => `${c.path}: ${c.before_display ?? "-"} -> ${c.after_display ?? "-"}`);
}

const STATUS_TEXT = {
  same: "same call, same reply",
  reply_changed: "reply changed",
  args_changed: "arguments changed",
  both_changed: "arguments and reply changed",
  extern_changed: "a different host function was called",
  only_in_a: "only in the first timeline",
  only_in_b: "only in the second timeline",
};

export function createTimeTravelLab(ctx) {
  const { editor, rpc, preset } = ctx;
  const stateEl = $("#tt-state");
  const exportSel = $("#tt-export");
  const argsInput = $("#tt-args");
  const fuelInput = $("#tt-fuel");
  const repliesInput = $("#tt-replies");
  const range = $("#tt-range");
  const spark = $("#tt-spark");
  const posText = $("#tt-pos");
  const fuelText = $("#tt-fuel-text");
  const memText = $("#tt-mem-text");
  const fuelBar = $("#tt-fuel-bar");
  const memBar = $("#tt-mem-bar");
  const framesEl = $("#tt-frames");
  const localsEl = $("#tt-locals");
  const localsTitle = $("#tt-locals-title");
  const callsEl = $("#tt-calls");
  const callsTitle = $("#tt-calls-title");
  const resultEl = $("#tt-result");
  const errorEl = $("#tt-error");
  const shareBtn = $("#tt-share");
  const stepButtons = ["#tt-back-line", "#tt-back", "#tt-forward", "#tt-next-line"].map((sel) => $(sel));
  const timelinesEl = $("#rp-timelines");
  const rpCallsEl = $("#rp-calls");
  const rpCallsTitle = $("#rp-calls-title");
  const forkBox = $("#rp-fork");
  const forkHead = $("#rp-fork-head");
  const forkQuick = $("#rp-quick");
  const forkReply = $("#rp-reply");
  const forkBtn = $("#rp-fork-btn");
  const pendingBox = $("#rp-pending");
  const pendingHead = $("#rp-pending-head");
  const pendingReply = $("#rp-provide-reply");
  const compareEl = $("#rp-compare");
  const testFrom = $("#rp-test-from");
  const testBtn = $("#rp-test");
  const testOut = $("#rp-test-out");

  let debug = null;
  let run = null; // { lastStep, totalFuel, hostCalls, fuelLimit, memScale }
  let stop = null;
  let previousLocals = new Map();
  let selectedFrame = 0;
  let wanted = null;
  let seeking = false;
  let seq = 0;
  let cursor = null;
  let schema = null;
  let timelines = [];
  let activeTimeline = 0;
  let forkCall = null; // the debug_calls entry being answered differently
  let paused = null; // { timeline, pending } while a fork waits for a reply
  let lastFork = null; // { call_index, reply } of the newest finished fork, for share links

  argsInput.value = preset.args;
  repliesInput.value = preset.replies;
  fuelInput.value = String(preset.fuel);

  function setState(label, kind) {
    stateEl.textContent = label;
    stateEl.className = `pg-badge ${kind || ""}`.trim();
  }

  function setEnabled(on) {
    range.disabled = !on;
    shareBtn.disabled = !on;
    testBtn.disabled = !on;
    for (const button of stepButtons) button.disabled = !on;
  }

  function resetReplay() {
    timelines = [];
    activeTimeline = 0;
    forkCall = null;
    paused = null;
    lastFork = null;
    forkBox.hidden = true;
    pendingBox.hidden = true;
    testOut.hidden = true;
    put(timelinesEl);
    put(rpCallsEl);
    put(testFrom);
    put(compareEl, h("p", { class: "pg-meta" }, "Click any host call above to answer it differently. The fork and the recording then appear here side by side."));
    delete compareEl.dataset.divergenceCall;
    delete compareEl.dataset.outcomeChanged;
  }

  async function closeSession() {
    resetReplay();
    if (debug === null) return;
    const id = debug;
    debug = null;
    await rpc("debug_close", { debug: id });
  }

  function fail(label, detail, rendered) {
    run = null;
    stop = null;
    setEnabled(false);
    setState(label, "err");
    editor.markCurrent(0);
    errorEl.hidden = false;
    put(errorEl, rendered ? renderedNodes(detail) : tok("err", detail));
  }

  function syncExports(exports) {
    const previous = exportSel.value || preset.export;
    put(exportSel, exports.map((x) => h("option", { value: x.name }, x.name)));
    if (exports.some((x) => x.name === previous)) exportSel.value = previous;
  }

  // Record the run and open a debug session on it. `seekFuel` restores a position.
  async function record(seekFuel) {
    const mine = ++seq;
    const stale = () => mine !== seq || !ctx.isActive();
    setState("Recording", "warn");
    errorEl.hidden = true;
    await closeSession();

    let args;
    let book;
    try {
      args = JSON.parse(argsInput.value.trim() || "[]");
      book = ReplyBook.parse(repliesInput.value);
    } catch (err) {
      fail("Bad input", err.message.startsWith("host replies") ? err.message : `args are not valid JSON: ${err.message}`);
      return;
    }
    const limits = { fuel: clampInt(fuelInput.value, preset.fuel, 1, MAX_FUEL), ...RUN_LIMITS };
    const sources = ctx.sources();
    const built = await rpc("compile", { root: "main", sources });
    if (stale()) {
      if (built.ok) rpc("drop", { handle: built.handle });
      return;
    }
    if (!built.ok) {
      editor.markErrors((built.diagnostics || []).filter((d) => d.module === "main").map((d) => d.line));
      fail("Compile error", built.rendered || built.error || "compile failed", true);
      return;
    }
    editor.markErrors([]);
    schema = built.schema;
    if (!schema.exports.length) {
      rpc("drop", { handle: built.handle });
      fail("No export", "Add a `pub fn` to debug.");
      return;
    }
    syncExports(schema.exports);
    const exportName = exportSel.value;
    const entry = schema.exports.find((x) => x.name === exportName);

    let opened;
    if (entry.may_call.length === 0) {
      let tagged;
      try {
        tagged = typedArgs(schema, exportName, args);
      } catch (err) {
        rpc("drop", { handle: built.handle });
        fail("Bad input", err.message);
        return;
      }
      opened = await rpc("debug_open", {
        root: "main", sources, export: exportName, args_tagged: tagged,
        fuel: limits.fuel, memory: limits.memory, depth: limits.depth,
      });
    } else {
      const recorded = await recordRun(rpc, { handle: built.handle, schema, exportName, args, limits, book });
      if (!recorded.ok) {
        rpc("drop", { handle: built.handle });
        if (!stale()) fail("Bad input", recorded.error);
        return;
      }
      opened = await rpc("debug_open", { root: "main", sources, transcript_json: recorded.transcript });
    }
    rpc("drop", { handle: built.handle });
    if (stale()) {
      if (opened.ok) rpc("debug_close", { debug: opened.debug });
      return;
    }
    if (!opened.ok) {
      fail("Cannot debug", opened.rendered || opened.error || "debug_open failed", Boolean(opened.rendered));
      return;
    }
    debug = opened.debug;
    const timeline = await rpc("debug_timeline", { debug, max_points: SPARK_W });
    if (stale() || !timeline.ok) return;
    run = {
      lastStep: opened.last_step,
      totalFuel: opened.total_fuel,
      hostCalls: opened.host_calls,
      fuelLimit: limits.fuel,
      memScale: Math.max(1, ...timeline.points.map((p) => p.mem_live)),
    };
    drawSpark(timeline.points);
    range.max = String(run.lastStep);
    previousLocals = new Map();
    selectedFrame = 0;
    setEnabled(true);
    // A fresh recording opens mid-run, where locals and host calls are worth a look.
    const target = seekFuel === undefined ? Math.round(run.totalFuel * 0.55) : seekFuel;
    const res = await rpc("debug_seek", { debug, fuel: Math.min(target, run.totalFuel) });
    if (stale()) return;
    render(res.ok ? res.stop : opened.stop);
    await refreshCalls();
  }

  // Load the scrubber for the active timeline after a fork, provide, or switch.
  async function loadActive(info, seekFuel) {
    const timeline = await rpc("debug_timeline", { debug, max_points: SPARK_W });
    if (!timeline.ok || !run) return;
    run = {
      ...run,
      lastStep: Math.max(0, (info.total_steps || 1) - 1),
      totalFuel: info.total_fuel,
      hostCalls: info.calls,
      memScale: Math.max(1, ...timeline.points.map((p) => p.mem_live)),
    };
    drawSpark(timeline.points);
    range.max = String(run.lastStep);
    previousLocals = new Map();
    const target = seekFuel === undefined ? run.totalFuel : Math.min(seekFuel, run.totalFuel);
    const res = await rpc("debug_seek", { debug, fuel: target });
    if (res.ok) render(res.stop);
  }

  // ---------------------------------------------------------------------------------
  // Replay: host calls, forks, comparison, and regression tests
  // ---------------------------------------------------------------------------------

  function plainReply(call) {
    if (call.error !== undefined && call.reply === undefined) return null;
    return recordedToPlain(call.reply, schema);
  }

  function timelineLabel(t) {
    return t.id === 0 ? "recorded" : `fork #${t.id}: ${t.label}`;
  }

  async function refreshCalls() {
    if (debug === null) return;
    const res = await rpc("debug_calls", { session: debug });
    if (!res.ok) return;
    timelines = res.timelines || [];
    activeTimeline = res.active_timeline;
    const active = timelines.find((t) => t.id === activeTimeline);
    rpCallsTitle.textContent = `Every host call in ${active ? timelineLabel(active) : "this run"}: ${res.total} (debug_calls)`;
    put(rpCallsEl, res.calls.length
      ? res.calls.map((call, i) => {
        const provenance = (res.provenance || [])[i] || "recorded";
        const button = h("button", { type: "button", class: "rp-call", dataset: { index: String(call.call_index), extern: call.extern } },
          h("span", { class: "rp-call-sig" }, tok("dim", `#${call.call_index} `),
            code(`${call.extern}(${call.args.map(recordedToText).join(", ")})`)),
          h("span", { class: "rp-call-reply" },
            call.error !== undefined && call.reply === undefined
              ? tok("err", `HostError: ${call.error}`)
              : ["-> ", code(recordedToText(call.reply))]),
          h("span", { class: `rp-prov rp-prov-${provenance}` }, provenance),
          h("span", { class: "rp-call-edit" }, "Change reply"));
        button.addEventListener("click", () => openFork(call));
        return h("li", null, button);
      })
      : h("li", { class: "tt-empty" }, "this run made no host calls: fork it with new arguments in the form above"));
    put(timelinesEl, timelines.map((t) => {
      const chip = h("button", {
        type: "button",
        class: `rp-timeline${t.id === activeTimeline ? " active" : ""}${t.status === "awaiting_reply" ? " paused" : ""}`,
        "aria-pressed": String(t.id === activeTimeline),
        dataset: { timeline: String(t.id), status: t.status },
        disabled: t.status !== "complete",
      }, timelineLabel(t), t.status === "awaiting_reply" ? " (waiting for a reply)" : "");
      chip.addEventListener("click", () => switchTo(t.id));
      return chip;
    }));
    const finished = timelines.filter((t) => t.status === "complete");
    put(testFrom, finished.map((t) => h("option", { value: String(t.id) }, timelineLabel(t))));
    testFrom.value = String(activeTimeline);
  }

  function openFork(call) {
    forkCall = call;
    const ext = (schema.externs || []).find((x) => x.name === call.extern);
    const current = plainReply(call);
    put(forkHead, "Answer host call ", code(`#${call.call_index} ${call.extern}`), " differently. Replay re-runs everything before it unchanged and everything after it for real.");
    forkReply.value = JSON.stringify(current);
    const choices = ext ? enumChoices(ext.return, schema) : [];
    put(forkQuick, choices.flatMap((choice) => choice.variants.map((variant) => {
      const label = choice.path.filter((p) => p !== "Ok").concat(variant).join(": ");
      const button = h("button", { type: "button", class: "btn btn-secondary btn-sm", dataset: { variant } }, label);
      button.addEventListener("click", () => {
        let value;
        try {
          value = JSON.parse(forkReply.value);
        } catch {
          value = current;
        }
        forkReply.value = JSON.stringify(setPath(value, choice.path, variant));
        fork(variant);
      });
      return button;
    })));
    forkBox.hidden = false;
    forkReply.focus({ preventScroll: true });
  }

  function replyText(text) {
    const trimmed = String(text).trim();
    if (trimmed.length > MAX_REPLY_CHARS) throw new Error(`a reply may be at most ${MAX_REPLY_CHARS} characters`);
    JSON.parse(trimmed);
    return trimmed;
  }

  async function fork(hint) {
    if (debug === null || !forkCall) return;
    let reply;
    try {
      reply = replyText(forkReply.value);
    } catch (err) {
      ctx.flash(`Reply is not valid JSON: ${err.message}`, "err");
      return;
    }
    const what = typeof hint === "string" ? hint : reply.length > 24 ? "edited reply" : reply;
    const label = `${forkCall.extern.split(".").pop()} #${forkCall.call_index} -> ${what}`;
    setState("Forking", "warn");
    const res = await rpc("debug_fork", { session: debug, call_index: forkCall.call_index, label, reply_json: reply });
    if (!res.ok) {
      setState("Fork refused", "err");
      ctx.flash(res.error || "debug_fork failed", "err");
      return;
    }
    lastFork = { call_index: forkCall.call_index, reply };
    forkBox.hidden = true;
    await landed(res);
  }

  // A fork or provide returned: either the timeline finished or it waits for a reply.
  async function landed(res) {
    if (res.status === "awaiting_reply") {
      paused = { timeline: res.timeline_id, pending: res.pending };
      const p = res.pending;
      put(pendingHead, tok("warn", "The fork took a new path. "), "Host call ", code(`#${p.call_index} ${p.extern}(${(p.args_display || []).join(", ")})`),
        " never happened in the recording, so nothing can answer it. Supply a reply, or let the simulator fill in every remaining call.");
      pendingReply.value = JSON.stringify(simulatedReply(preset, schema, p.extern));
      pendingBox.hidden = false;
      setState(`Fork waits on ${p.extern}`, "warn");
      await refreshCalls();
      return;
    }
    paused = null;
    pendingBox.hidden = true;
    await loadActive(res);
    await refreshCalls();
    await compareWithParent(res.timeline_id);
  }

  async function provide(text) {
    if (!paused) return null;
    let reply;
    try {
      reply = replyText(text);
    } catch (err) {
      ctx.flash(`Reply is not valid JSON: ${err.message}`, "err");
      return null;
    }
    const res = await rpc("debug_provide", { session: debug, timeline_id: paused.timeline, reply_json: reply });
    if (!res.ok) {
      ctx.flash(res.error || "debug_provide failed", "err");
      return null;
    }
    return res;
  }

  async function provideOnce() {
    const res = await provide(pendingReply.value);
    if (res) await landed(res);
  }

  async function autofill() {
    for (let i = 0; i < MAX_AUTOFILL && paused; i++) {
      const res = await provide(JSON.stringify(simulatedReply(preset, schema, paused.pending.extern)));
      if (!res) return;
      if (res.status !== "awaiting_reply") {
        await landed(res);
        return;
      }
      paused = { timeline: res.timeline_id, pending: res.pending };
    }
    if (paused) await landed({ status: "awaiting_reply", timeline_id: paused.timeline, pending: paused.pending });
  }

  async function switchTo(id) {
    if (debug === null || id === activeTimeline) return;
    const res = await rpc("debug_switch", { session: debug, timeline_id: id });
    if (!res.ok) {
      ctx.flash(res.error || "debug_switch failed", "err");
      return;
    }
    await loadActive(res);
    await refreshCalls();
  }

  function side(title, outcome, fuel, simulated, mem, steps, kind) {
    return h("div", { class: `rp-side ${kind}` },
      h("h4", null, title),
      h("div", { class: "rp-outcome" }, outcome),
      h("dl", null,
        h("dt", null, "fuel"), h("dd", null, fmtInt(fuel), simulated ? tok("dim", " (host fuel simulated)") : ""),
        h("dt", null, "memory peak"), h("dd", null, `${fmtInt(mem)} B`),
        h("dt", null, "steps"), h("dd", null, fmtInt(steps))));
  }

  async function compareWithParent(id) {
    const t = timelines.find((x) => x.id === id);
    const parent = t && t.parent !== null ? t.parent : 0;
    if (id === parent) return;
    const res = await rpc("debug_compare", { session: debug, timeline_a: parent, timeline_b: id });
    if (!res.ok) {
      put(compareEl, tok("err", res.error || "debug_compare failed"));
      return;
    }
    const d = res.diff;
    const a = timelines.find((x) => x.id === parent);
    compareEl.dataset.divergenceCall = d.divergence_call_index === null ? "" : String(d.divergence_call_index);
    compareEl.dataset.outcomeChanged = String(d.outcome_changed);
    put(compareEl,
      h("p", { class: "rp-diverge" },
        d.divergence_call_index === null
          ? ["The timelines share ", h("strong", null, fmtInt(d.common_prefix_steps)), " steps and then differ in the export's arguments."]
          : ["Both timelines share the first ", h("strong", null, fmtInt(d.common_prefix_steps)), " steps, then diverge at step ",
            h("strong", null, fmtInt(d.divergence_step_b)), ", host call ", h("strong", null, `#${d.divergence_call_index}`), "."],
        " ", d.outcome_changed ? tok("err", "The outcome changed.") : tok("ok", "The outcome is the same.")),
      h("div", { class: "rp-sides" },
        side(a ? timelineLabel(a) : "recorded", d.outcome_a, d.fuel_a, false, d.mem_peak_a, d.steps_a, "a"),
        side(t ? timelineLabel(t) : `timeline ${id}`, d.outcome_b, d.fuel_b, d.fuel_simulated, d.mem_peak_b, d.steps_b, "b")),
      h("ol", { class: "rp-cmp-calls" }, (d.call_comparisons || []).map((c) => h("li", { dataset: { status: c.status } },
        h("span", { class: `rp-cmp-status ${c.status}` }, STATUS_TEXT[c.status] || c.status),
        " ", tok("dim", `#${c.call_index} `),
        code(c.extern_a && c.extern_b && c.extern_a !== c.extern_b ? `${c.extern_a} -> ${c.extern_b}` : (c.extern_a || c.extern_b)),
        [...diffLines(c.arg_diff).map((line) => h("div", { class: "rp-field" }, tok("dim", "arg "), line)),
          ...diffLines(c.reply_diff).map((line) => h("div", { class: "rp-field" }, tok("dim", "reply "), line))]))),
      d.outcome_diff && d.outcome_diff.changes && d.outcome_diff.changes.length
        ? h("div", { class: "rp-outdiff" }, h("strong", null, "Outcome: "), diffLines(d.outcome_diff).map((line) => h("div", { class: "rp-field" }, line)))
        : null);
  }

  async function createTest() {
    if (debug === null) return;
    const id = Number(testFrom.value || activeTimeline);
    const t = timelines.find((x) => x.id === id);
    const name = id === 0 ? "recorded run stays the same" : `what if: ${t ? t.label : `timeline ${id}`}`;
    testBtn.disabled = true;
    const res = await rpc("debug_test", { session: debug, timeline_id: id, test_name: name });
    testBtn.disabled = false;
    testOut.hidden = false;
    if (!res.ok) {
      testOut.dataset.passed = "false";
      put(testOut, tok("err", res.error || "debug_test failed"));
      return;
    }
    const checked = await rpc("run_tests", { root: preset.root, sources: { ...ctx.sources(), [preset.root]: `${editor.value.trimEnd()}\n\n${res.source}` } });
    const ran = checked.ok && (checked.tests || []).find((x) => x.name === res.test_name);
    testOut.dataset.passed = String(Boolean(ran && ran.ok));
    testOut.dataset.timeline = String(id);
    put(testOut,
      tok("dim", `// debug_test: a permanent regression test for ${t ? timelineLabel(t) : `timeline ${id}`}.\n`),
      tok("dim", "// Paste it under the script: the mocks replay every host reply of that timeline.\n"),
      res.source,
      "\n", ran
        ? (ran.ok ? tok("ok", `// morrow test: "${res.test_name}" passes (${fmtInt(ran.fuel_used)} fuel)`) : tok("err", `// morrow test: "${res.test_name}" fails against the current script`))
        : tok("err", `// morrow test could not run it: ${checked.rendered || checked.error || "no result"}`));
  }

  function drawSpark(points) {
    const x = (step) => (run.lastStep ? (step / run.lastStep) * SPARK_W : 0);
    const maxDepth = Math.max(1, ...points.map((p) => p.depth));
    const memY = (p) => SPARK_H - 2 - (p.mem_live / run.memScale) * (SPARK_H - 8);
    const depthY = (p) => SPARK_H - 2 - (p.depth / maxDepth) * (SPARK_H - 30);
    const area = [`M0,${SPARK_H}`, ...points.map((p) => `L${x(p.step).toFixed(1)},${memY(p).toFixed(1)}`),
      `L${SPARK_W},${SPARK_H}`, "Z"].join(" ");
    const depth = points.map((p, i) => `${i ? "L" : "M"}${x(p.step).toFixed(1)},${depthY(p).toFixed(1)}`).join(" ");
    cursor = svg("line", { class: "tt-cursor", x1: 0, x2: 0, y1: 0, y2: SPARK_H });
    put(spark,
      svg("path", { class: "tt-mem", d: area }),
      svg("path", { class: "tt-depth", d: depth }),
      points.filter((p) => p.event === "host_call").map((p) => svg("line", {
        class: "tt-hostcall", x1: x(p.step).toFixed(1), x2: x(p.step).toFixed(1), y1: 0, y2: 8,
      })),
      cursor);
  }

  function frameLabel(frame) {
    return frame.line ? `${frame.func_name}  ${frame.source}:${frame.line}` : frame.func_name;
  }

  function render(next) {
    stop = next;
    const frames = stop.frames || [];
    if (selectedFrame >= frames.length) selectedFrame = 0;
    range.value = String(stop.step);
    range.setAttribute("aria-valuetext", `step ${stop.step} of ${stop.last_step}, fuel ${stop.fuel_used}`);
    if (cursor) {
      const cx = run.lastStep ? ((stop.step / run.lastStep) * SPARK_W).toFixed(1) : "0";
      cursor.setAttribute("x1", cx);
      cursor.setAttribute("x2", cx);
    }
    posText.textContent = `step ${fmtInt(stop.step)} / ${fmtInt(stop.last_step)}`;
    fuelText.textContent = `${fmtInt(stop.fuel_used)} / ${fmtInt(run.fuelLimit)} fuel`;
    memText.textContent = `${fmtInt(stop.mem_live)} B live, ${fmtInt(stop.mem_peak)} B peak`;
    fuelBar.style.width = `${Math.min(100, (stop.fuel_used / run.fuelLimit) * 100).toFixed(2)}%`;
    fuelBar.classList.toggle("hot", stop.status === "trapped" && stop.trap.kind === "OutOfFuel");
    memBar.style.width = `${Math.min(100, (stop.mem_live / run.memScale) * 100).toFixed(2)}%`;

    if (stop.status === "finished") setState("Finished", "ok");
    else if (stop.status === "trapped") setState(`Trapped: ${stop.trap.kind}`, "err");
    else setState(`Paused at fuel ${fmtInt(stop.fuel_used)}`, "warn");

    const inMain = frames.find((frame) => frame.source === "main");
    editor.markCurrent(inMain ? inMain.line : 0);

    put(framesEl, frames.length
      ? frames.map((frame, i) => {
        const button = h("button", {
          type: "button",
          class: `tt-frame${i === selectedFrame ? " active" : ""}`,
          "aria-pressed": String(i === selectedFrame),
        }, h("strong", null, frameLabel(frame)), h("span", null, `next: ${frame.op}`));
        button.addEventListener("click", () => { selectedFrame = i; render(stop); });
        return h("li", null, button);
      })
      : h("li", { class: "tt-empty" }, "no frames: the run is over"));

    const frame = frames[selectedFrame];
    localsTitle.textContent = frame ? `Locals in ${frame.func_name}` : "Locals";
    const seen = new Map();
    put(localsEl, frame && frame.locals.length
      ? frame.locals.map((local) => {
        const key = `${frames.length - selectedFrame}:${frame.func_name}:${local.slot}`;
        seen.set(key, local.text);
        const changed = previousLocals.has(key) && previousLocals.get(key) !== local.text;
        return h("div", { class: `tt-local${changed ? " changed" : ""}`, dataset: { name: local.name } },
          h("dt", null, local.name), h("dd", null, local.text));
      })
      : h("div", { class: "tt-empty" }, frame ? "no locals in scope yet" : "none"));
    if (selectedFrame === 0) previousLocals = seen;

    const calls = stop.host_calls || [];
    callsTitle.textContent = `Host calls so far: ${calls.length + (stop.host_calls_omitted || 0)} of ${run.hostCalls}`;
    put(callsEl, calls.length
      ? calls.map((call) => h("li", null,
        tok("dim", `#${call.index + 1} `),
        code(`${call.extern}(${call.args.map(recordedToText).join(", ")})`),
        call.error !== undefined
          ? [" ", tok("err", `HostError: ${call.error}`)]
          : [" -> ", code(recordedToText(call.reply))]))
      : h("li", { class: "tt-empty" }, run.hostCalls ? "none yet at this step" : "this export is pure: it cannot reach a host function"));

    if (stop.status === "finished") {
      put(resultEl, tok("ok", "returned "), code(recordedToText(stop.return_value)));
    } else if (stop.status === "trapped") {
      put(resultEl, tok("err", `trap ${stop.trap.kind}`), `: ${stop.trap.message}`);
    } else {
      put(resultEl, tok("dim", "running: drag the scrubber or step to move through the recording"));
    }
  }

  // Coalesce scrubber input: only the newest requested step is fetched.
  async function seekSoon(step) {
    wanted = step;
    if (seeking || debug === null) return;
    seeking = true;
    while (wanted !== null && debug !== null) {
      const target = wanted;
      wanted = null;
      const res = await rpc("debug_seek", { debug, step: target });
      if (res.ok && run) render(res.stop);
    }
    seeking = false;
  }

  async function step(kind) {
    if (debug === null) return;
    const res = await rpc("debug_step", { debug, kind });
    if (res.ok && run) render(res.stop);
  }

  function sharePayload() {
    const inputs = {
      export: exportSel.value,
      args: argsInput.value,
      replies: repliesInput.value,
      fuel: run ? run.fuelLimit : clampInt(fuelInput.value, preset.fuel, 1, MAX_FUEL),
    };
    if (lastFork && activeTimeline !== 0) {
      inputs.fork_call = lastFork.call_index;
      inputs.fork_reply = lastFork.reply;
    }
    return { demo: "replay", source: editor.value, inputs, seed: 0, tick: stop ? stop.fuel_used : 0 };
  }

  range.addEventListener("input", () => seekSoon(Number(range.value)));
  $("#tt-back-line").addEventListener("click", () => step("back_line"));
  $("#tt-back").addEventListener("click", () => step("back"));
  $("#tt-forward").addEventListener("click", () => step("forward"));
  $("#tt-next-line").addEventListener("click", () => step("over"));
  $("#tt-run").addEventListener("click", () => record());
  shareBtn.addEventListener("click", async () => {
    const hash = encodeDemoShare(sharePayload());
    if (!hash) {
      ctx.flash("This script is too large for a share link", "err");
      return;
    }
    history.replaceState(null, "", hash);
    const copied = await copyText(shareBtn, shareUrl(hash));
    ctx.flash(copied ? "Link copied: it opens at this exact instruction" : "Link is in the address bar", "ok");
  });
  const rerecord = debounce(() => record(stop ? stop.fuel_used : undefined), 350);
  for (const input of [argsInput, repliesInput, fuelInput]) input.addEventListener("input", rerecord);
  exportSel.addEventListener("change", () => record());
  forkBtn.addEventListener("click", () => fork());
  $("#rp-fork-cancel").addEventListener("click", () => { forkBox.hidden = true; forkCall = null; });
  $("#rp-provide").addEventListener("click", provideOnce);
  $("#rp-autofill").addEventListener("click", autofill);
  testBtn.addEventListener("click", createTest);

  setEnabled(false);
  resetReplay();

  return {
    enter() { record(stop ? stop.fuel_used : undefined); },
    onChange: rerecord,
    leave() {
      seq++;
      editor.markCurrent(0);
      closeSession();
    },
    reset() {
      argsInput.value = preset.args;
      repliesInput.value = preset.replies;
      fuelInput.value = String(preset.fuel);
      stop = null;
    },
    // Load a share link: fill the form as plain text, record, re-apply its fork, and seek
    // to its fuel step. `link` is a v1 lab link or a v2 demo link turned into the same
    // fields by the playground.
    async openShare(link) {
      editor.set(shareText(link.source, 65536, preset.source));
      argsInput.value = shareText(link.args, 4096, preset.args);
      repliesInput.value = shareText(link.replies, 8192, preset.replies);
      fuelInput.value = String(shareInt(link.fuel, 1, MAX_FUEL, preset.fuel));
      const wantedExport = shareText(link.export, 128, preset.export);
      put(exportSel, h("option", { value: wantedExport }, wantedExport));
      stop = null;
      const at = shareInt(link.at, 0, MAX_FUEL, 0);
      const forkAt = shareInt(link.fork_call, 0, 4096, -1);
      const forkWith = shareText(link.fork_reply, MAX_REPLY_CHARS, null);
      await record(forkAt >= 0 && forkWith !== null ? undefined : at);
      if (forkAt < 0 || forkWith === null || debug === null) return;
      const calls = await rpc("debug_calls", { session: debug, timeline_id: 0 });
      const target = calls.ok && calls.calls.find((c) => c.call_index === forkAt);
      if (!target) return;
      forkCall = target;
      forkReply.value = forkWith;
      await fork();
      if (paused) await autofill();
      if (debug !== null && run) {
        const res = await rpc("debug_seek", { debug, fuel: Math.min(at, run.totalFuel) });
        if (res.ok) render(res.stop);
      }
    },
  };
}
