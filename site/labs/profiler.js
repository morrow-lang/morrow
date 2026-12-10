// Lab: Deterministic Profiler. `profile_run` charges every instruction's fuel and every
// allocated byte to its function, source line, and call stack. The page draws the stacks
// as an icicle graph, checks that a second profile is byte for byte the first, and diffs
// the script against a faster version with `profile_diff`, like `morrow profile --diff`.

import { $, badge, code, h, put, tok } from "./dom.js";
import { debounce, fmtInt } from "./format.js";
import { errorPre } from "./syntax.js";

// Merge `stacks` (each a root-first path with its self fuel) into one call tree.
export function flameTree(stacks, rootName = "all") {
  const root = { name: rootName, self: 0, total: 0, calls: 0, alloc: 0, children: new Map() };
  for (const stack of stacks || []) {
    let node = root;
    root.total += stack.self_fuel;
    for (const name of stack.path) {
      let child = node.children.get(name);
      if (!child) {
        child = { name, self: 0, total: 0, calls: 0, alloc: 0, children: new Map() };
        node.children.set(name, child);
      }
      child.total += stack.self_fuel;
      node = child;
    }
    node.self += stack.self_fuel;
    node.calls += stack.calls;
    node.alloc += stack.alloc_bytes;
  }
  return root;
}

// Lay the tree out as rows of [left, width] fractions of `zoom`, deepest last.
export function flameRows(zoom) {
  const rows = [];
  const walk = (node, depth, left) => {
    (rows[depth] ||= []).push({ node, left, width: zoom.total ? node.total / zoom.total : 0 });
    let offset = left;
    const kids = [...node.children.values()].sort((a, b) => b.total - a.total || a.name.localeCompare(b.name));
    for (const child of kids) {
      walk(child, depth + 1, offset);
      offset += zoom.total ? child.total / zoom.total : 0;
    }
  };
  walk(zoom, 0, 0);
  return rows;
}

const pct = (part, whole) => (whole ? `${((part / whole) * 100).toFixed(1)}%` : "0.0%");
const signed = (n) => (n > 0 ? `+${fmtInt(n)}` : n < 0 ? `−${fmtInt(-n)}` : "0");
const signedPct = (p) => (p === null || p === undefined ? "" : ` (${p > 0 ? "+" : p < 0 ? "−" : ""}${Math.abs(p).toFixed(2)}%)`);

function hue(name) {
  let x = 0;
  for (const ch of name) x = (x * 31 + ch.charCodeAt(0)) >>> 0;
  return ["fl-a", "fl-b", "fl-c", "fl-d"][x % 4];
}

export function createProfilerLab(ctx) {
  const { rpc, editor, preset } = ctx;
  const stateEl = $("#pf-state");
  const argsInput = $("#pf-args");
  const btnRun = $("#pf-run");
  const btnDiff = $("#pf-diff-run");
  const btnZoomOut = $("#pf-zoom-out");
  const statsEl = $("#pf-stats");
  const repeatEl = $("#pf-repeat");
  const flameEl = $("#pf-flame");
  const crumbEl = $("#pf-crumb");
  const fnsEl = $("#pf-functions");
  const linesEl = $("#pf-lines");
  const diffEl = $("#pf-diff");
  const errorEl = $("#pf-error");

  let last = null; // { source, args, json, report }
  let first = null; // the first profile of this source and these arguments
  let runs = 0;
  let tree = null;
  let zoom = null;
  let seq = 0;

  argsInput.value = preset.args;

  function setState(label, kind) {
    stateEl.textContent = label;
    stateEl.className = `pg-badge ${kind || ""}`.trim();
  }

  function parseArgs() {
    const parsed = JSON.parse(argsInput.value.trim() || "[]");
    if (!Array.isArray(parsed)) throw new Error("Args must be a JSON array");
    return parsed;
  }

  async function profileOf(source, args) {
    return rpc("profile_run", {
      root: preset.root, sources: { ...preset.libs, [preset.root]: source },
      export: preset.export, args_json: args,
    });
  }

  function renderFlame() {
    if (!tree) {
      put(flameEl);
      put(crumbEl);
      btnZoomOut.disabled = true;
      return;
    }
    const rows = flameRows(zoom);
    const total = tree.total;
    put(flameEl, rows.map((row, depth) => h("div", { class: "pf-row", style: `top: ${depth * 26}px` },
      row.filter((cell) => cell.width > 0).map(({ node, left, width }) => {
        const cell = h("button", {
          class: `pf-cell ${depth === 0 ? "fl-root" : hue(node.name)}`,
          type: "button",
          style: `left: ${(left * 100).toFixed(4)}%; width: ${(width * 100).toFixed(4)}%`,
          title: `${node.name}\nself ${fmtInt(node.self)} fuel, total ${fmtInt(node.total)} fuel (${pct(node.total, total)} of the run)\n${fmtInt(node.calls)} calls, ${fmtInt(node.alloc)} B allocated`,
          "data-name": node.name,
          "data-total": String(node.total),
        }, h("span", null, `${node.name} ${pct(node.total, total)}`));
        cell.addEventListener("click", () => {
          if (depth === 0 && node === zoom) return;
          zoom = node;
          renderFlame();
        });
        return cell;
      }))));
    flameEl.style.height = `${rows.length * 26}px`;
    btnZoomOut.disabled = zoom === tree;
    put(crumbEl, zoom === tree
      ? "Click a frame to zoom. Width is inclusive fuel, so every pixel is exact, not sampled."
      : [`Zoomed into `, code(zoom.name), `: ${fmtInt(zoom.total)} fuel, ${pct(zoom.total, tree.total)} of the run.`]);
  }

  function renderReport(report) {
    put(statsEl,
      h("div", { class: "stat" }, h("span", null, "Total fuel"), h("strong", { id: "pf-fuel" }, fmtInt(report.total_fuel))),
      h("div", { class: "stat" }, h("span", null, "Peak memory"), h("strong", { id: "pf-mem" }, `${fmtInt(report.mem_peak)} B`)),
      h("div", { class: "stat" }, h("span", null, "Instructions"), h("strong", null, fmtInt(report.instructions))),
      h("div", { class: "stat sha" }, h("span", null, "Returned"), h("code", null,
        report.outcome.value !== undefined ? report.outcome.value : `trap ${report.outcome.trap.kind}`)));
    tree = flameTree(report.stacks, `all (${report.export})`);
    zoom = tree;
    renderFlame();
    const total = report.total_fuel || 1;
    put(fnsEl, h("table", { class: "ts-table pf-table" },
      h("thead", null, h("tr", null, h("th", null, "function"), h("th", null, "calls"), h("th", null, "self fuel"), h("th", null, "inclusive"), h("th", null, "alloc"))),
      h("tbody", null, report.functions.map((f) => h("tr", null,
        h("td", null, code(f.name)), h("td", null, fmtInt(f.calls)),
        h("td", null, fmtInt(f.self_fuel)),
        h("td", null, `${fmtInt(f.inclusive_fuel)} `, tok("dim", pct(f.inclusive_fuel, total))),
        h("td", null, `${fmtInt(f.alloc_bytes)} B`))))));
    const hot = report.lines.filter((l) => l.source === preset.root).slice(0, 5);
    put(linesEl, hot.map((l) => {
      const row = h("li", null,
        h("button", { class: "mini-btn", type: "button", "data-line": String(l.line) }, `line ${l.line}`),
        ` ${fmtInt(l.fuel)} fuel `, tok("dim", `${pct(l.fuel, total)}, ${fmtInt(l.steps)} steps, ${fmtInt(l.alloc_bytes)} B`));
      row.querySelector("button").addEventListener("click", () => editor.markCurrent(l.line));
      return row;
    }));
  }

  async function run() {
    const mine = ++seq;
    let args;
    try {
      args = parseArgs();
    } catch (err) {
      setState("Bad args", "err");
      errorEl.hidden = false;
      put(errorEl, err.message);
      return;
    }
    btnRun.disabled = true;
    setState("Profiling", "warn");
    const source = editor.value;
    const res = await profileOf(source, args);
    if (mine !== seq || !ctx.isActive()) return;
    btnRun.disabled = false;
    if (!res.ok) {
      editor.markErrors((res.diagnostics || []).filter((d) => d.module === preset.root).map((d) => d.line));
      errorEl.hidden = false;
      put(errorEl, ...(res.rendered ? [errorPre(res.rendered)] : [res.error || "profile failed"]));
      setState("Error", "err");
      btnDiff.disabled = true;
      return;
    }
    editor.markErrors([]);
    errorEl.hidden = true;
    const key = JSON.stringify([source, args]);
    if (!first || first.key !== key) {
      first = { key, json: res.profile_json };
      runs = 0;
    }
    runs++;
    last = { source, args, json: res.profile_json, report: res.report };
    renderReport(res.report);
    const same = res.profile_json === first.json;
    repeatEl.dataset.runs = String(runs);
    repeatEl.dataset.identical = String(same);
    put(repeatEl, runs === 1
      ? [badge("Profile #1", "ok"), " Profile again: a deterministic VM gives the same bytes every time."]
      : [badge(same ? `Profile #${runs}: identical` : `Profile #${runs}: differs`, same ? "ok" : "err"),
        same ? ` Byte for byte the same ${fmtInt(res.profile_json.length)}-byte report as profile #1.` : " The report changed."]);
    setState(`${fmtInt(res.report.total_fuel)} fuel`, "ok");
    btnDiff.disabled = false;
  }

  async function diff() {
    if (!last) return;
    const mine = ++seq;
    btnDiff.disabled = true;
    const head = await profileOf(preset.optimized, last.args);
    if (mine !== seq || !ctx.isActive()) return;
    if (!head.ok) {
      btnDiff.disabled = false;
      put(diffEl, tok("err", head.error || "the optimized version did not profile"));
      return;
    }
    const res = await rpc("profile_diff", { base_json: last.json, head_json: head.profile_json, max_fuel_regression_pct: "5" });
    if (mine !== seq || !ctx.isActive()) return;
    btnDiff.disabled = false;
    if (!res.ok) {
      put(diffEl, tok("err", res.error || "profile_diff failed"));
      return;
    }
    const d = res.diff;
    diffEl.dataset.fuelOld = String(d.fuel.old);
    diffEl.dataset.fuelNew = String(d.fuel.new);
    diffEl.dataset.memOld = String(d.memory.old);
    diffEl.dataset.memNew = String(d.memory.new);
    diffEl.dataset.ok = String(d.ok);
    const sameOutput = head.report.outcome.value === last.report.outcome.value;
    const row = (name, cost, unit) => h("tr", { class: cost.delta < 0 ? "pf-better" : cost.delta > 0 ? "fail" : null },
      h("td", null, name), h("td", null, `${fmtInt(cost.old)}${unit}`), h("td", null, `${fmtInt(cost.new)}${unit}`),
      h("td", null, tok(cost.delta < 0 ? "ok" : cost.delta > 0 ? "err" : "dim", `${signed(cost.delta)}${unit}${signedPct(cost.pct)}`)));
    const changes = [...d.improvements, ...d.regressions].filter((f) => f.inclusive_fuel.delta !== 0 || f.change === "added" || f.change === "removed");
    const load = h("button", { class: "btn btn-secondary btn-sm", type: "button", id: "pf-load-opt" }, "Load the optimized version into the editor");
    load.addEventListener("click", () => {
      editor.set(preset.optimized);
      if (editor.onChange) editor.onChange();
    });
    put(diffEl,
      h("div", { class: "pf-diff-head" },
        badge(d.ok ? "within the +5% fuel budget" : "over the +5% fuel budget", d.ok ? "ok" : "err"),
        " ", tok("dim", sameOutput ? `same result: ${head.report.outcome.value}` : "the optimized version returns a different value")),
      h("table", { class: "ts-table pf-table" },
        h("thead", null, h("tr", null, h("th", null), h("th", null, "your script"), h("th", null, "optimized"), h("th", null, "delta"))),
        h("tbody", null, row("total fuel", d.fuel, ""), row("peak memory", d.memory, " B"), row("instructions", d.instructions, ""))),
      changes.length ? h("ul", { class: "pf-changes" }, changes.map((f) => h("li", null,
        code(f.name), ` ${f.change}: inclusive fuel ${fmtInt(f.inclusive_fuel.old)} → ${fmtInt(f.inclusive_fuel.new)} `,
        tok(f.inclusive_fuel.delta < 0 ? "ok" : "err", `(${signed(f.inclusive_fuel.delta)})`)))) : null,
      h("div", { class: "pg-actions" }, load),
      h("p", { class: "pg-meta" }, "In CI: ", code("morrow profile --json tags.mr --arg 20 > base.json"), " on main, then ",
        code("morrow profile --diff --max-fuel-regression-pct 5 base.json head.json"), " on the branch. Fuel is exact, so the budget never flakes."));
  }

  const auto = debounce(() => { if (ctx.isActive()) run(); }, 450);

  btnRun.addEventListener("click", run);
  btnDiff.addEventListener("click", diff);
  btnZoomOut.addEventListener("click", () => {
    zoom = tree;
    renderFlame();
  });
  argsInput.addEventListener("change", run);

  return {
    enter() { run(); },
    onChange() {
      put(diffEl);
      auto();
    },
    reset() {
      argsInput.value = preset.args;
      put(diffEl);
    },
  };
}
