// Language tour. Each program runs in the VM and has one deliberate error to try.

import { $, $$, badge, code, h, put, tok, withCode } from "./dom.js";
import { debounce, fmtInt } from "./format.js";
import { TOUR, toggleTourBreak } from "./presets.js";
import { renderedNodes } from "./syntax.js";

// Run `entry.export` to the end, answering host calls from `entry.replies`.
export async function runTour(call, sources, entry) {
  const built = await call("compile", { root: "main", sources });
  if (!built.ok) return { built, calls: [], final: null };
  const started = await call("start", { handle: built.handle, export: entry.export, args_json: entry.args });
  const calls = [];
  let res = started.ok ? await call("step", { session: started.session, slice_fuel: 100000 }) : started;
  while (res.ok && res.state === "host_call") {
    const known = Object.prototype.hasOwnProperty.call(entry.replies, res.extern_name);
    calls.push({ name: res.extern_name, args: res.args_json || [], reply: known ? entry.replies[res.extern_name] : undefined });
    const provided = known
      ? await call("provide", { session: started.session, value_json: JSON.stringify(entry.replies[res.extern_name]) })
      : await call("provide", { session: started.session, error: `the host does not grant ${res.extern_name}` });
    if (!provided.ok || provided.state === "trap") {
      res = provided;
      break;
    }
    res = await call("step", { session: started.session, slice_fuel: 100000 });
  }
  await call("drop", { handle: built.handle });
  return { built, calls, final: res };
}

export function createTourLab(ctx) {
  const { rpc, editor } = ctx;
  const stateEl = $("#tr-state");
  const pickEl = $("#tr-pick");
  const summaryEl = $("#tr-summary");
  const btnRun = $("#tr-run");
  const btnBreak = $("#tr-break");
  const outLabel = $("#tr-out-label");
  const out = $("#tr-out");
  let current = TOUR[0];
  const drafts = Object.fromEntries(TOUR.map((entry) => [entry.id, entry.source]));
  let seq = 0;

  put(pickEl, TOUR.map((entry) => {
    const btn = h("button", { class: "tab-btn", type: "button", "data-tour": entry.id }, entry.label);
    btn.addEventListener("click", () => pick(entry.id));
    return btn;
  }));

  function setState(label, kind) {
    stateEl.textContent = label;
    stateEl.className = `pg-badge ${kind || ""}`.trim();
  }

  const prefix = $("#tr-prefix");
  function example() {
    return current.id === "complete" ? { ...current, args: [prefix.value] } : current;
  }

  function clearOutput() {
    put(out);
    out.dataset.state = "";
    outLabel.textContent = "Output";
  }

  prefix.addEventListener("input", () => {
    if (out.dataset.state !== "rejected") clearOutput();
    syncPicker();
  });

  function syncPicker() {
    $("#tr-input").hidden = current.id !== "complete";
    $("#pg-libs").hidden = current.id !== "contracts";
    $$("[data-tour]").forEach((btn) => {
      const on = btn.dataset.tour === current.id;
      btn.classList.toggle("active", on);
      btn.setAttribute("aria-pressed", String(on));
    });
    $("#pg-file").textContent = current.file;
    put($("#pg-blurb"), withCode(current.blurb));
    btnRun.textContent = `Run ${current.export}(${example().args.map((a) => JSON.stringify(a)).join(", ")})`;
    const broken = editor.value.includes(current.breakTo);
    btnBreak.textContent = broken ? "Undo the breaking edit" : `Break it: ${current.breakLabel}`;
    btnBreak.classList.toggle("btn-danger", !broken);
    btnBreak.classList.toggle("btn-secondary", broken);
  }

  function pick(id) {
    if (id === current.id) return;
    drafts[current.id] = editor.value;
    current = TOUR.find((entry) => entry.id === id) || TOUR[0];
    editor.clearMarks();
    editor.set(drafts[current.id]);
    clearOutput();
    syncPicker();
    check();
  }

  async function check() {
    const mine = ++seq;
    const res = await rpc("check", { root: "main", sources: ctx.sources() });
    if (mine !== seq || !ctx.isActive()) return;
    syncPicker();
    if (!res.ok) {
      const diags = res.diagnostics || [];
      const lines = new Set();
      for (const d of diags) {
        if (d.module === "main") lines.add(d.line);
        for (const label of d.labels || []) if (label.module === "main") lines.add(label.line);
      }
      editor.markErrors([...lines]);
      const codes = [...new Set(diags.map((d) => d.code))];
      summaryEl.dataset.codes = codes.join(",");
      put(summaryEl, badge(`${diags.length} ${diags.length === 1 ? "error" : "errors"}`, "err"), " ", codes.map((c) => code(c)));
      outLabel.textContent = "morrow check";
      out.dataset.state = "rejected";
      put(out, renderedNodes(res.rendered || res.error || "compile failed"));
      setState("Rejected", "err");
      return;
    }
    editor.markErrors([]);
    summaryEl.dataset.codes = "";
    const schema = typeof res.schema_json === "string" ? JSON.parse(res.schema_json) : res.schema_json;
    put(summaryEl, badge("Checks pass", "ok"), " ", (schema.exports || []).map((e) => h("span", { class: "tr-reach" },
      code(e.name), " may call ", e.may_call.length ? e.may_call.map((name) => code(name)) : tok("ok", "nothing (pure)"))));
    if (out.dataset.state === "rejected") {
      put(out);
      out.dataset.state = "";
      outLabel.textContent = "Output";
    }
    setState("Ready", "ok");
  }

  async function run() {
    const mine = ++seq;
    btnRun.disabled = true;
    const entry = example();
    const { built, calls, final } = await runTour(rpc, ctx.sources(), entry);
    btnRun.disabled = false;
    if (mine !== seq || !ctx.isActive() || (entry.id === "complete" && entry.args[0] !== prefix.value)) return;
    if (!built.ok) {
      outLabel.textContent = "Refused before load";
      out.dataset.state = "rejected";
      put(out, renderedNodes(built.rendered || built.error || "compile failed"));
      return;
    }
    if (!final.ok) {
      out.dataset.state = "error";
      put(out, tok("err", final.error || "the run failed"));
      return;
    }
    outLabel.textContent = `${current.export}() in the VM`;
    out.dataset.state = final.state;
    out.dataset.fuel = String(final.fuel_used);
    put(out,
      calls.map((c) => [tok("dim", "host "), tok("fn", c.name), `(${c.args.map((a) => JSON.stringify(a)).join(", ")})`,
        tok("dim", " -> "), c.reply === undefined ? tok("err", "denied") : JSON.stringify(c.reply), "\n"]).flat(),
      final.state === "done" ? [tok("ok", "done "), final.value_canonical] : [tok("err", `trap ${final.trap.trap}`), "\n", renderedNodes(final.rendered || "")],
      "\n", tok("kw", `fuel_used=${fmtInt(final.fuel_used)} mem_peak=${fmtInt(final.mem_peak)} B`));
  }

  function toggleBreak() {
    const next = toggleTourBreak(current, editor.value);
    if (next === null) {
      ctx.flash("Reset to try this edit", "err");
      return;
    }
    editor.set(next);
    if (editor.onChange) editor.onChange();
  }

  const recheck = debounce(() => { if (ctx.isActive()) check(); }, 150);

  btnRun.addEventListener("click", run);
  btnBreak.addEventListener("click", toggleBreak);
  syncPicker();

  return {
    enter() {
      syncPicker();
      check();
    },
    onChange() {
      ++seq;
      clearOutput();
      syncPicker();
      recheck();
    },
    reset() {
      if (current.id === "complete") prefix.value = current.args[0];
      drafts[current.id] = current.source;
      editor.set(current.source);
      put(out);
      out.dataset.state = "";
    },
  };
}
