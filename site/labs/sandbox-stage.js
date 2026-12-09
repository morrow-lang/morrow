// The visual side of the sandbox challenge: the containment pipeline, the three ceiling
// meters, and a slow replay of what the VM reported while an attack ran.
//
// A real run is over in about a millisecond, far too fast to watch. So the page records
// it, then plays the recording back over most of a second. Every number shown is one the
// VM returned: a counter from a real `step` slice, a call stack read from a real
// checkpoint, or a frame the trap listed. The replay only spreads those values over
// time. Nothing is interpolated or invented.

import { code, h, put, svg } from "./dom.js";
import { fmtBytes, fmtInt, fmtMs, plural } from "./format.js";
import { TRACE_BELOW_FUEL, stackNames, trapStack } from "./sandbox-run.js";

// Replay timing, in milliseconds from the start of a replay.
const COMPILED_AT = 100;
const AUDITED_AT = 210;
const VM_AT = 240;
const BLOCKED_AT = 330;
const COMPILER_AT = 260;
// One export on its own gets the long window. Several in a row get a short one each.
const RUN_MS = 520;
const EACH_MS = 250;
// The share of a run's window spent reaching its end. The rest shows the impact.
const IMPACT = 0.86;
const EDGES_MS = 380;
const TEARDOWN_MS = 130;
const TAIL_MS = 110;
// Above this depth limit the stack tower draws unlabeled squares, so every slot fits.
const NAMED_FRAMES = 80;

// The check each trap kind comes from, in plain words.
const GUARDS = {
  OutOfFuel: "fuel limit",
  OutOfMemory: "memory cap",
  CallDepthExceeded: "call depth limit",
  IntegerOverflow: "checked 64-bit integer math",
  DivisionByZero: "zero-divisor check",
  FloatNotFinite: "finite-float check",
  IndexOutOfBounds: "bounds check",
  KeyNotFound: "map key check",
  HostError: "host call",
  HostTypeMismatch: "host value type check",
  BadBytecode: "bytecode verifier",
  AssertionFailed: "assertion",
};

const CROSS = "✕";
const CHECK = "✓";
const ARROW = "→";

const mark = (glyph) => h("span", { class: "sb-glyph", "aria-hidden": "true" }, glyph);
const reveal = (node) => node.classList.remove("is-waiting");

// The text of the line a trap stood on, when that line is in the visitor's script.
function lineText(source, site) {
  if (!site || site.module !== "main") return "";
  return (String(source).split("\n")[site.line - 1] || "").trim();
}

// The samples of one run in order, ending with the state it finished in.
function pointsOf(run) {
  const t = run.telemetry;
  const sampled = t.trace.filter((sample) => sample.depth !== null).map((sample) => sample.depth);
  const trapped = t.state === "trap";
  return [...t.trace, {
    fuel: t.fuel_used,
    mem: t.mem_peak,
    stack: null,
    depth: trapped ? t.frames : sampled.length ? Math.max(...sampled) : null,
    deepest: !trapped,
  }];
}

function vizHead(label, count) {
  return h("div", { class: "sb-viz-head" }, h("span", null, label), count);
}

// "OutOfFuel on line 5: `n += 1`." plus what that meant. Hidden until the run gets there.
function hitLine(run, source, tail) {
  const t = run.telemetry;
  const text = lineText(source, t.site);
  return h("p", { class: "sb-hit is-waiting" }, mark(CROSS),
    h("span", null, h("strong", null, t.trap), text ? [` on line ${t.site.line}: `, code(text), ". "] : ". ", tail));
}

// Where the replayed numbers came from. A run that ended within a slice or two is
// recorded again on its repeat run, cut into finer slices, and that recording is shown.
function realTime(runs) {
  const ms = runs.reduce((sum, run) => sum + (run.telemetry.wallMs || 0), 0);
  const slices = runs.reduce((sum, run) => sum + run.telemetry.slices, 0);
  const recorded = runs.some((run) => run.telemetry.trace.length);
  const finer = runs.some((run) => run.telemetry !== run.result);
  return h("p", { class: "sb-viz-foot" },
    `Real VM time: ${fmtMs(ms)} in ${plural(slices, "slice")}${finer ? ", recorded on the repeat run in finer slices" : ""}. `,
    recorded
      ? "This replay plays those recorded slices back slowly."
      : `Runs above ${fmtInt(TRACE_BELOW_FUEL)} fuel are shown live and not recorded.`);
}

// ---------------------------------------------------------------------------------
// Attack views: one per way a run can end
// ---------------------------------------------------------------------------------

// Fuel exhaustion: one tick per real slice, racing toward the limit wall.
function fuelView(outcome, run) {
  const points = pointsOf(run);
  const t = run.telemetry;
  const count = h("span", { class: "sb-viz-count" }, `0 / ${plural(points.length, "slice")}`);
  let burned = 0;
  const ticks = points.map((point) => {
    const tick = h("span", { class: "sb-tick" });
    tick.style.flexGrow = String(Math.max(1, point.fuel - burned));
    burned = point.fuel;
    return tick;
  });
  const hit = hitLine(run, outcome.source,
    `All ${fmtInt(outcome.limits.fuel)} fuel was spent, so the VM stopped the script right here.`);
  const node = h("div", { class: "sb-viz sb-viz-fuel" },
    vizHead("Fuel burned, one tick per real VM slice", count),
    h("div", { class: "sb-lane" }, h("div", { class: "sb-ticks" }, ticks), h("span", { class: "sb-wall" }, "LIMIT")),
    hit, realTime([run]));
  return {
    node,
    sample(_, at) {
      ticks[at].classList.add("on");
      count.textContent = `${at + 1} / ${plural(points.length, "slice")}`;
    },
    impact() {
      node.classList.add("hit");
      reveal(hit);
    },
  };
}

// Memory bomb: the arena fills block by block, then the next allocation is refused.
function memoryView(outcome, run) {
  const points = pointsOf(run);
  const t = run.telemetry;
  const cap = outcome.limits.memory;
  const count = h("span", { class: "sb-viz-count" }, `0 B of ${fmtBytes(cap)}`);
  let peak = 0;
  const blocks = [];
  points.forEach((point, at) => {
    if (point.mem <= peak) return;
    const grew = point.mem - peak;
    const share = grew / cap;
    const node = h("span", { class: "sb-block", title: `+${fmtInt(grew)} B, peak ${fmtInt(point.mem)} B` },
      share >= 0.12 ? `+${fmtBytes(grew)}` : null);
    node.style.width = `${(share * 100).toFixed(3)}%`;
    blocks.push({ node, at });
    peak = point.mem;
  });
  const refused = h("span", { class: "sb-block sb-block-refused" }, "refused");
  const hit = hitLine(run, outcome.source,
    `That allocation needed more than the ${fmtInt(Math.max(0, cap - t.mem_peak))} B still free, so the VM refused it.`);
  const freed = t.dropped ? h("p", { class: "sb-freed is-waiting" }, mark(CHECK),
    h("span", null, h("strong", null, "Arena freed: 0 B live."), " The worker dropped this VM at the trap, and its arena went with it.")) : null;
  const node = h("div", { class: "sb-viz sb-viz-mem" },
    vizHead("Memory arena, peak bytes charged per real VM slice", count),
    h("div", { class: "sb-lane" },
      h("div", { class: "sb-arena" }, blocks.map((block) => block.node), refused), h("span", { class: "sb-wall" }, "CAP")),
    hit, freed, realTime([run]));
  return {
    node,
    sample(_, at, point) {
      for (const block of blocks) block.node.classList.toggle("on", block.at <= at);
      count.textContent = `${fmtInt(point.mem)} B of ${fmtBytes(cap)}`;
    },
    impact() {
      refused.classList.add("on");
      node.classList.add("hit");
      reveal(hit);
    },
    after() {
      if (!freed) return;
      node.classList.add("freed");
      reveal(freed);
    },
  };
}

// Stack overflow: one slot per allowed frame, filled with the real stack at each sample.
function stackView(outcome, run) {
  const t = run.telemetry;
  const slots = outcome.limits.depth;
  const named = slots <= NAMED_FRAMES;
  const count = h("span", { class: "sb-viz-count" }, `0 / ${plural(slots, "frame")}`);
  const frames = Array.from({ length: slots }, () => h("li", { class: "sb-frame" }));
  const fill = (names) => {
    frames.forEach((frame, i) => {
      const on = i < names.length;
      const name = on ? names[i] || "frame" : "";
      frame.classList.toggle("on", on);
      if (named) frame.textContent = name;
      frame.title = on ? `frame ${i + 1}: ${name}` : "";
    });
    count.textContent = `${names.length} / ${plural(slots, "frame")}`;
  };
  const hit = hitLine(run, outcome.source, `The stack already held ${plural(t.frames, "frame")}, so the VM refused this call.`);
  const node = h("div", { class: `sb-viz sb-viz-stack ${named ? "" : "is-compact"}`.trim() },
    vizHead("Call stack, read from a real checkpoint at each slice", count),
    h("div", { class: "sb-ceiling" }, h("span", null, `DEPTH LIMIT ${slots}`)),
    h("ol", { class: "sb-tower", "aria-label": "Call frames, oldest first" }, frames),
    hit, realTime([run]));
  return {
    node,
    sample(_, at, point) {
      if (point.stack) fill(stackNames(t, point.stack));
    },
    impact() {
      fill(trapStack(t));
      node.classList.add("hit");
      reveal(hit);
    },
  };
}

// Everything else: each export in turn, with the check that stopped it.
function listView(outcome) {
  const count = h("span", { class: "sb-viz-count" }, `0 / ${outcome.runs.length}`);
  const rows = outcome.runs.map((run) => {
    const t = run.telemetry;
    const text = lineText(outcome.source, t.site);
    let out;
    let why;
    if (t.state === "trap") {
      out = [mark(CROSS), t.trap];
      why = [text ? [`line ${t.site.line}: `, code(text), " tripped the "] : "Tripped the ",
        `${GUARDS[t.trap] || "VM"}. The VM reported: ${t.message}.`];
    } else if (t.state === "done") {
      out = [mark(CHECK), "returned"];
      why = ["Returned ", code(t.value), ` after ${fmtInt(t.fuel_used)} fuel. No limit was hit.`];
    } else if (t.state === "stopped") {
      out = ["stopped"];
      why = [`Cancelled by the host between slices, at fuel ${fmtInt(t.fuel_used)}.`];
    } else {
      out = ["error"];
      why = [t.error];
    }
    return h("li", { class: "sb-guard", dataset: { state: "pending", export: t.export } },
      h("div", { class: "sb-guard-top" }, code(`${t.export}()`), h("span", { class: "sb-guard-out is-waiting" }, out)),
      h("p", { class: "sb-guard-why is-waiting" }, why));
  });
  const node = h("div", { class: "sb-viz sb-viz-list" },
    vizHead("Exports, each in its own fresh VM", count),
    h("ol", { class: "sb-guards" }, rows), realTime(outcome.runs));
  return {
    node,
    enter(i) {
      rows[i].dataset.state = "running";
    },
    sample() {},
    impact(i) {
      rows[i].dataset.state = outcome.runs[i].telemetry.state;
      rows[i].querySelectorAll(".is-waiting").forEach(reveal);
      count.textContent = `${i + 1} / ${outcome.runs.length}`;
    },
  };
}

function shieldIcon() {
  const stroke = { fill: "none", stroke: "currentColor", "stroke-width": "1.7", "stroke-linecap": "round", "stroke-linejoin": "round" };
  return svg("svg", { class: "sb-shield-icon", viewBox: "0 0 24 24", width: "38", height: "38", "aria-hidden": "true" },
    svg("path", { d: "M12 2.5 4.5 5.2v5.9c0 4.7 3.1 8.8 7.5 10.4 4.4-1.6 7.5-5.7 7.5-10.4V5.2L12 2.5Z", ...stroke }),
    svg("path", { d: "m9.2 9.2 5.6 5.6m0-5.6-5.6 5.6", ...stroke }));
}

function blockedCard(title, ...body) {
  return h("div", { class: "sb-viz sb-shield is-waiting" },
    h("div", { class: "sb-shield-top" }, shieldIcon(),
      h("div", null, h("strong", { class: "sb-shield-title" }, title), h("span", { class: "sb-shield-zero" }, "0 instructions ran"))),
    body);
}

// Static rejection: the call graph edges the host read from the compiled program.
function shieldView(outcome) {
  const { vetted } = outcome;
  const rows = vetted.reach.flatMap((row) => row.edges.map((edge) => h("li", { class: "sb-edge is-waiting", dataset: { status: edge.status } },
    code(`${row.export}()`), h("span", { class: "sb-edge-arrow", "aria-hidden": "true" }, ARROW), code(edge.name),
    h("span", { class: "sb-edge-status" }, edge.status))));
  for (const error of vetted.contractErrors) {
    rows.push(h("li", { class: "sb-edge is-waiting", dataset: { status: "contract" } },
      h("span", { class: "sb-edge-text" }, error), h("span", { class: "sb-edge-status" }, "contract")));
  }
  const node = blockedCard("Blocked Before Load",
    h("p", { class: "sb-viz-label" }, "Static call graph, read from the compiled program:"),
    h("ul", { class: "sb-edges" }, rows),
    h("p", { class: "sb-viz-foot" }, `Compile and audit took ${fmtMs(outcome.vetMs)} in real time. No VM was created.`));
  return { node, rows };
}

function compilerView(outcome) {
  const count = outcome.vetted.errorCount;
  return blockedCard("Rejected by the Compiler",
    h("p", { class: "sb-viz-label" },
      `${plural(count, "compile error")}. The script never became a program, so there was nothing to audit and nothing to run.`));
}

// ---------------------------------------------------------------------------------
// The stage
// ---------------------------------------------------------------------------------

// Wire the pipeline, meters, and attack view. `meters` maps "fuel", "memory", and
// "depth" to their `{ bar, text }` elements.
export function createStage({ root, pipeline, view, meters }) {
  let limits = { fuel: 1, memory: 1, depth: 1 };
  let active = null;
  let plays = 0;

  function gate(stage, state, status, detail) {
    const node = pipeline.querySelector(`[data-stage="${stage}"]`);
    node.dataset.state = state;
    node.querySelector(".sb-gate-status").textContent = status;
    put(node.querySelector(".sb-gate-detail"), detail || []);
  }

  const meterOf = (key) => meters[key].bar.closest(".sb-meter");
  const share = (used, limit) => `${Math.min(100, (used / limit) * 100).toFixed(2)}%`;

  // Show one sample. A field left undefined keeps what its meter shows now.
  function showMeters(point) {
    if (point.fuel !== undefined) {
      meters.fuel.bar.style.width = share(point.fuel, limits.fuel);
      meters.fuel.bar.classList.toggle("hot", point.fuel >= limits.fuel);
      meters.fuel.text.textContent = `${fmtInt(point.fuel)} / ${fmtInt(limits.fuel)} fuel`;
    }
    if (point.mem !== undefined) {
      meters.memory.bar.style.width = share(point.mem, limits.memory);
      meters.memory.text.textContent = `${fmtInt(point.mem)} B peak / ${fmtBytes(limits.memory)}`;
    }
    if (point.depth !== undefined) {
      const known = point.depth !== null;
      meters.depth.bar.style.width = share(known ? point.depth : 0, limits.depth);
      meters.depth.bar.classList.toggle("hot", known && point.depth >= limits.depth);
      meters.depth.text.textContent = known
        ? `${point.deepest ? "deepest sample " : ""}${fmtInt(point.depth)} / ${plural(limits.depth, "frame")}`
        : `not sampled / ${plural(limits.depth, "frame")}`;
    }
  }

  function reset() {
    for (const key of Object.keys(meters)) meterOf(key).classList.remove("hit", "refused");
    showMeters({ fuel: 0, mem: 0, depth: 0 });
    gate("compile", "pending", "Waiting");
    gate("audit", "pending", "Waiting");
    gate("vm", "pending", "Waiting");
  }

  const compiled = (vetted) => gate("compile", "passed", "Compiled", `${fmtInt(vetted.bytecodeBytes)} B of bytecode`);

  function audited(vetted) {
    const reachable = new Set(vetted.reach.flatMap((row) => row.edges.map((edge) => edge.name))).size;
    gate("audit", "passed", "Reach approved",
      reachable ? `${plural(reachable, "host function")} reachable, all granted` : "no host function reachable");
  }

  // Steps for a script that ran: the two checks pass, then each export plays in turn.
  function ranSteps(outcome, hooks, add) {
    const { runs, vetted } = outcome;
    const only = runs.length === 1 && runs[0].telemetry.state === "trap" ? runs[0] : null;
    const trap = only ? only.telemetry.trap : "";
    const shown = trap === "OutOfFuel" ? fuelView(outcome, only)
      : trap === "OutOfMemory" ? memoryView(outcome, only)
        : trap === "CallDepthExceeded" ? stackView(outcome, only)
          : listView(outcome);
    add(0, () => put(view, shown.node));
    add(COMPILED_AT, () => {
      compiled(vetted);
      gate("audit", "running", "Checking reach");
    });
    add(AUDITED_AT, () => audited(vetted));

    const span = runs.length === 1 ? RUN_MS : EACH_MS;
    const lines = [];
    let from = VM_AT;
    runs.forEach((run, i) => {
      const t = run.telemetry;
      const points = pointsOf(run);
      const total = points.at(-1).fuel || 1;
      const impactAt = from + span * IMPACT;
      add(from, () => {
        gate("vm", "running", `Running ${t.export}()`);
        for (const key of Object.keys(meters)) meterOf(key).classList.remove("hit", "refused");
        showMeters({ fuel: 0, mem: 0, depth: 0 });
        if (shown.enter) shown.enter(i);
      });
      points.forEach((point, at) => add(from + span * IMPACT * Math.min(1, point.fuel / total), () => {
        showMeters(point);
        shown.sample(i, at, point);
      }));
      add(impactAt, () => {
        shown.impact(i);
        if (t.trap === "OutOfFuel") meterOf("fuel").classList.add("hit");
        if (t.trap === "OutOfMemory") meterOf("memory").classList.add("hit", "refused");
        if (t.trap === "CallDepthExceeded") meterOf("depth").classList.add("hit");
        if (t.state === "trap" && t.site && t.site.module === "main") lines.push(t.site.line);
        hooks.mark(lines);
      });
      if (shown.after) add(impactAt + TEARDOWN_MS, () => shown.after(i));
      from += span;
    });

    add(from + TAIL_MS, () => {
      const traps = runs.map((run) => run.result).filter((result) => result.state === "trap");
      if (outcome.stopped) {
        gate("vm", "stopped", "Stopped by the host");
      } else if (traps.length === 1) {
        const hit = traps[0];
        gate("vm", "blocked", `Trapped: ${hit.trap}`,
          `${hit.site && hit.site.module === "main" ? `line ${hit.site.line}, ` : ""}fuel ${fmtInt(hit.fuel_used)} of ${fmtInt(outcome.limits.fuel)}`);
      } else if (traps.length) {
        gate("vm", "blocked", `${traps.length} exports trapped`, "each in its own fresh VM");
      } else {
        gate("vm", "passed", "Finished inside its limits");
      }
    });
    return from + TAIL_MS;
  }

  // Steps for a script the host refused to load: the audit stage turns red.
  function loadSteps(outcome, hooks, add) {
    const { vetted } = outcome;
    const shield = shieldView(outcome);
    const denied = [...new Map(vetted.denied.map((edge) => [edge.name, edge.status])).entries()];
    add(0, () => put(view, shield.node));
    add(COMPILED_AT, () => {
      compiled(vetted);
      gate("audit", "running", "Checking reach");
    });
    add(BLOCKED_AT, () => {
      gate("audit", "blocked", "Blocked before load", [
        denied.map(([name, status]) => h("span", { class: "sb-deny" }, code(name), ` ${status}`)),
        denied.length ? null : h("span", { class: "sb-deny" }, "contract check failed"),
        h("span", { class: "sb-zero" }, "0 instructions executed"),
      ]);
      gate("vm", "unreached", "Never started", "no VM was created");
      reveal(shield.node);
      hooks.mark((outcome.denied || []).map((entry) => entry.line));
    });
    const gap = Math.min(90, EDGES_MS / Math.max(1, shield.rows.length));
    shield.rows.forEach((row, i) => add(BLOCKED_AT + gap * (i + 1), () => reveal(row)));
    return BLOCKED_AT + gap * shield.rows.length + TAIL_MS;
  }

  // Steps for a script that did not compile: the first stage turns red.
  function compilerSteps(outcome, hooks, add) {
    const card = compilerView(outcome);
    add(0, () => put(view, card));
    add(COMPILER_AT, () => {
      gate("compile", "blocked", "Rejected by the compiler", plural(outcome.vetted.errorCount, "error"));
      gate("audit", "unreached", "Never started", "nothing to audit");
      gate("vm", "unreached", "Never started", "0 instructions executed");
      reveal(card);
      hooks.mark(outcome.vetted.errorLines);
    });
    return COMPILER_AT + TAIL_MS;
  }

  function emptySteps(outcome, hooks, add) {
    add(0, () => put(view, h("p", { class: "sb-viz sb-viz-foot" },
      "Nothing to run yet. Add a zero-argument `pub fn` and the runner calls it.")));
    add(COMPILED_AT, () => {
      compiled(outcome.vetted);
      gate("audit", "running", "Checking reach");
    });
    add(AUDITED_AT, () => {
      audited(outcome.vetted);
      gate("vm", "idle", "Nothing to run");
    });
    return AUDITED_AT + TAIL_MS;
  }

  function plan(outcome, hooks) {
    const steps = [];
    const add = (at, run) => steps.push({ at, run });
    add(0, () => {
      view.classList.remove("is-stale");
      reset();
      gate("compile", "running", "Compiling");
      hooks.mark([]);
    });
    const build = { ran: ranSteps, load: loadSteps, compiler: compilerSteps, empty: emptySteps }[outcome.kind];
    const end = build(outcome, hooks, add);
    add(end, hooks.settle);
    // A stable sort keeps steps that share a moment in the order they were planned.
    return steps.sort((a, b) => a.at - b.at);
  }

  function cancel() {
    if (active) active.end(false);
  }

  // Jump to the end of the replay in flight.
  function finish() {
    if (active) active.finish();
  }

  // Show `outcome`. With `hooks.animate` the steps play over time, otherwise they all
  // run at once. `hooks.mark(lines)` marks editor lines and `hooks.settle()` renders the
  // result cards. Resolves true at the end, or false when another run cancelled it.
  function play(outcome, hooks) {
    cancel();
    limits = outcome.limits;
    const steps = plan(outcome, hooks);
    return new Promise((resolve) => {
      let next = 0;
      let frame = 0;
      const state = {
        end(finished) {
          if (active !== state) return;
          active = null;
          cancelAnimationFrame(frame);
          if (finished) {
            root.dataset.playback = "settled";
            root.dataset.plays = String(++plays);
          }
          resolve(finished);
        },
        finish() {
          drain(Infinity);
        },
      };
      // A step that throws must not leave the page waiting on this replay forever.
      function drain(elapsed) {
        try {
          while (next < steps.length && steps[next].at <= elapsed) steps[next++].run();
        } catch (err) {
          state.end(false);
          throw err;
        }
        if (next >= steps.length) state.end(true);
      }
      active = state;
      // A hidden tab gets no animation frames, so there is nothing to play it on.
      if (!hooks.animate || document.hidden) {
        state.finish();
        return;
      }
      root.dataset.playback = "playing";
      const began = performance.now();
      const tick = (now) => {
        if (active !== state) return;
        drain(now - began);
        if (active === state) frame = requestAnimationFrame(tick);
      };
      drain(0);
      if (active === state) frame = requestAnimationFrame(tick);
    });
  }

  // The same goes for a tab that is hidden halfway through a replay.
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) finish();
  });

  return {
    // Start showing a real run as it happens.
    begin(nextLimits) {
      cancel();
      limits = nextLimits;
      root.dataset.playback = "live";
      view.classList.add("is-stale");
      reset();
      gate("compile", "running", "Compiling");
    },
    // Nothing is running and nothing finished, as after a worker restart.
    idle() {
      cancel();
      root.dataset.playback = "idle";
      reset();
    },
    // The script passed both checks and `exportName` is now running for real.
    running(vetted, exportName) {
      compiled(vetted);
      audited(vetted);
      gate("vm", "running", `Running ${exportName}()`);
    },
    progress(fuel, mem) {
      showMeters({ fuel, mem });
    },
    play,
    cancel,
    finish,
    get playing() {
      return active !== null;
    },
  };
}
