// Lab 03, Time Travel Debugger: record one run, then scrub across every instruction.
//
// A pure export is opened directly with `debug_open`. An export that reaches host
// functions is first recorded through the stepped VM with the visitor's replies, and the
// resulting transcript is opened instead. Either way the session replays offline.

import { $, badge, code, h, put, svg, tok } from "./dom.js";
import { clampInt, copyText, debounce, fmtInt } from "./format.js";
import { ReplyBook, recordedToText } from "./host-values.js";
import { recordRun, typedArgs } from "./stepped-run.js";
import { encodeShare, shareInt, shareText, shareUrl } from "./share.js";
import { renderedNodes } from "./syntax.js";

const MAX_FUEL = 200000;
const SPARK_W = 600;
const SPARK_H = 56;
const RUN_LIMITS = { memory: 1048576, depth: 64 };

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

  let debug = null;
  let run = null; // { lastStep, totalFuel, hostCalls, fuelLimit, memScale }
  let stop = null;
  let previousLocals = new Map();
  let selectedFrame = 0;
  let wanted = null;
  let seeking = false;
  let seq = 0;
  let cursor = null;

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
    for (const button of stepButtons) button.disabled = !on;
  }

  async function closeSession() {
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
    const schema = built.schema;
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
    return {
      lab: "time-travel",
      source: editor.value,
      export: exportSel.value,
      args: argsInput.value,
      replies: repliesInput.value,
      fuel: run ? run.fuelLimit : clampInt(fuelInput.value, preset.fuel, 1, MAX_FUEL),
      at: stop ? stop.fuel_used : 0,
    };
  }

  range.addEventListener("input", () => seekSoon(Number(range.value)));
  $("#tt-back-line").addEventListener("click", () => step("back_line"));
  $("#tt-back").addEventListener("click", () => step("back"));
  $("#tt-forward").addEventListener("click", () => step("forward"));
  $("#tt-next-line").addEventListener("click", () => step("over"));
  $("#tt-run").addEventListener("click", () => record());
  shareBtn.addEventListener("click", async () => {
    const hash = encodeShare(sharePayload());
    history.replaceState(null, "", hash);
    const copied = await copyText(shareBtn, shareUrl(hash));
    ctx.flash(copied ? "Link copied: it opens at this exact instruction" : "Link is in the address bar", "ok");
  });
  const rerecord = debounce(() => record(stop ? stop.fuel_used : undefined), 350);
  for (const input of [argsInput, repliesInput, fuelInput]) input.addEventListener("input", rerecord);
  exportSel.addEventListener("change", () => record());

  setEnabled(false);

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
    // Load a share link: fill the form as plain text, record, and seek to its fuel step.
    openShare(link) {
      editor.set(shareText(link.source, 65536, preset.source));
      argsInput.value = shareText(link.args, 4096, preset.args);
      repliesInput.value = shareText(link.replies, 8192, preset.replies);
      fuelInput.value = String(shareInt(link.fuel, 1, MAX_FUEL, preset.fuel));
      const wantedExport = shareText(link.export, 128, preset.export);
      put(exportSel, h("option", { value: wantedExport }, wantedExport));
      stop = null;
      return record(shareInt(link.at, 0, MAX_FUEL, 0));
    },
  };
}
