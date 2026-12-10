// Home page hero: a live, editable Morrow sandbox.
//
// The real compiler checks the script on every edit, in a Web Worker running the
// zero-import WASM module. "Add tools.delete_database()" slips a call to a tool the
// agent never declared into a helper, and the compiler names the whole call chain.
// "Run in VM" plays the host: it answers each tool call with a fixed reply, so every
// run of the same script uses exactly the same fuel.

import { $, put, tok } from "./labs/dom.js";
import { createEditor } from "./labs/editor.js";
import { fmtInt, fmtMs } from "./labs/format.js";
import { highlightSource, renderedNodes } from "./labs/syntax.js";
import { RuntimeWorker } from "./labs/worker-client.js";

export const HERO_TOOLS = `/// Tools the agent host exposes. The script sees nothing else.
pub record Ticket {
    id: String,
    subject: String,
    priority: Int,
}

pub extern fn read_ticket(id: String) -> Ticket
pub extern fn post_reply(id: String, body: String) -> Bool
pub extern fn delete_database(name: String) -> Bool
`;

export const HERO_SOURCE = `import tools

record Reply {
    id: String,
    body: String,
    urgent: Bool,
}

impl Reply {
    pure fn label(self) -> String {
        if self.urgent { "urgent" } else { "normal" }
    }
}

/// \`pure\`: this function can never reach a tool.
pure fn draft(ticket: tools.Ticket) -> Reply {
    let id = ticket.id
    let urgent = ticket.priority >= 3
    let body = f"Re {ticket.subject:?}: on it."
    Reply(id, body, urgent)
}

/// The only tools this agent may ever call.
pub fn triage(id: String) -> String uses [
    tools.read_ticket,
    tools.post_reply,
] {
    let reply = draft(tools.read_ticket(id))
    let sent = tools.post_reply(reply.id, reply.body)
    f"{reply.id} {reply.label()} sent={sent}"
}
`;

const CONTRACT_DOC = "/// The only tools this agent may ever call.";
const SEND_LINE = "    let sent = tools.post_reply(reply.id, reply.body)";
const HELPER = `/// Housekeeping an agent might "helpfully" add.
fn tidy_up() -> Bool {
    tools.delete_database("tickets")
}

`;
const HELPER_CALL = "    let _ = tidy_up()";

// Add the helper that reaches tools.delete_database, or take it out again. Returns null
// when the script no longer has the lines the edit hangs on.
export function toggleDelete(source) {
  if (source.includes(HELPER_CALL) || source.includes(HELPER)) {
    return source.replace(HELPER, "").replace(`${HELPER_CALL}\n`, "");
  }
  if (!source.includes(CONTRACT_DOC) || !source.includes(SEND_LINE)) return null;
  return source
    .replace(CONTRACT_DOC, HELPER + CONTRACT_DOC)
    .replace(SEND_LINE, `${SEND_LINE}\n${HELPER_CALL}`);
}

export const hasDelete = (source) => source.includes("delete_database");

// The page is the host. Every reply is fixed, so the run is the same every time.
export const HERO_ARGS = ["T-1042"];
export const HERO_REPLIES = {
  "tools.read_ticket": { id: "T-1042", subject: "Refund for order 981", priority: 3 },
  "tools.post_reply": true,
};

const sources = (source) => ({ tools: HERO_TOOLS, main: source });

// Every line in the script a diagnostic points at: its primary span and each label along
// the call chain.
export function diagnosticLines(diags) {
  const lines = new Set();
  for (const d of diags) {
    if (d.module === "main") lines.add(d.line);
    for (const label of d.labels || []) if (label.module === "main") lines.add(label.line);
  }
  return [...lines].sort((a, b) => a - b);
}

// Run `triage` to the end, answering each tool call. Returns the final step and the calls.
export async function runHero(call, source) {
  const built = await call("compile", { root: "main", sources: sources(source) });
  if (!built.ok) return { built, calls: [], final: null };
  const started = await call("start", { handle: built.handle, export: "triage", args_json: HERO_ARGS });
  const calls = [];
  let res = started.ok ? await call("step", { session: started.session, slice_fuel: 100000 }) : started;
  while (res.ok && res.state === "host_call") {
    const name = res.extern_name;
    const known = Object.prototype.hasOwnProperty.call(HERO_REPLIES, name);
    calls.push({ name, args: res.args_json || [], reply: known ? HERO_REPLIES[name] : null });
    const provided = known
      ? await call("provide", { session: started.session, value_json: JSON.stringify(HERO_REPLIES[name]) })
      : await call("provide", { session: started.session, error: `the host refused ${name}` });
    if (!provided.ok || provided.state === "trap") {
      res = provided;
      break;
    }
    res = await call("step", { session: started.session, slice_fuel: 100000 });
  }
  await call("drop", { handle: built.handle });
  return { built, calls, final: res };
}

function init() {
  const root = $("#hero-live");
  if (!root) return;
  const editor = createEditor({ input: $("#hero-input"), hl: $("#hero-hl"), gutter: $("#hero-gutter") });
  const statusEl = $("#hero-status");
  const outLabel = $("#hero-out-label");
  const out = $("#hero-out");
  const btnDelete = $("#hero-delete");
  const btnRun = $("#hero-run");
  const btnReset = $("#hero-reset");
  const libsCode = $("#hero-libs-code");
  if (libsCode) put(libsCode, highlightSource(HERO_TOOLS.trimEnd()));

  const worker = new RuntimeWorker();
  const call = (op, payload) => worker.call(op, payload, 15000);
  let ready = false;
  let checkSeq = 0;
  let checkTimer = 0;
  let runs = { source: null, count: 0, first: null };
  let revealErrors = false;
  const scroller = root.querySelector(".hero-editor");

  function status(text, kind) {
    statusEl.textContent = text;
    statusEl.className = `pg-badge ${kind || ""}`.trim();
  }

  function setOut(label, state, ...children) {
    outLabel.textContent = label;
    out.dataset.state = state;
    put(out, ...children);
  }

  function syncButtons() {
    const evil = hasDelete(editor.value);
    btnDelete.textContent = evil ? "Remove tools.delete_database()" : "Add tools.delete_database()";
    btnDelete.classList.toggle("btn-danger", !evil);
    btnDelete.classList.toggle("btn-secondary", evil);
    btnDelete.setAttribute("aria-pressed", String(evil));
    btnRun.disabled = !ready;
  }

  async function check() {
    if (!ready) return;
    const mine = ++checkSeq;
    const t0 = performance.now();
    const res = await call("check", { root: "main", sources: sources(editor.value) });
    if (mine !== checkSeq) return;
    const ms = performance.now() - t0;
    if (res.ok) {
      editor.markErrors([]);
      const schema = typeof res.schema_json === "string" ? JSON.parse(res.schema_json) : res.schema_json;
      const exports = (schema && schema.exports) || [];
      setOut(`morrow check triage.mr · ${fmtMs(ms)}`, "ok",
        tok("ok", "ok"), ": types, purity, and capability contracts hold.",
        ...exports.map((e) => [
          "\n", tok("fn", e.name), ": may call ",
          e.may_call.length ? tok("ty", e.may_call.join(", ")) : tok("ok", "nothing (pure)"),
        ]).flat(),
        "\n", tok("dim", "Press Run in VM, or add a tool the agent never declared."));
      status("Accepted", "ok");
      return;
    }
    const diags = res.diagnostics || [];
    editor.markErrors(diagnosticLines(diags));
    const count = diags.length;
    setOut(`morrow check triage.mr · rejected in ${fmtMs(ms)}`, "rejected",
      ...renderedNodes(res.rendered || res.error || "compile failed"),
      "\n", tok("dim", `${count} ${count === 1 ? "error" : "errors"}. Nothing was loaded, so 0 instructions ran.`));
    status(diags.some((d) => d.code === "E0342") ? "E0342: capability contract" : "Rejected", "err");
    // After the button adds the helper, bring the flagged lines into view.
    const row = revealErrors && scroller && root.querySelector("#hero-hl .ln-err");
    if (row) scroller.scrollTop = Math.max(0, row.offsetTop - 48);
    revealErrors = false;
  }

  function scheduleCheck() {
    clearTimeout(checkTimer);
    checkTimer = setTimeout(check, 120);
    syncButtons();
  }

  async function run() {
    if (!ready) return;
    btnRun.disabled = true;
    const source = editor.value;
    const t0 = performance.now();
    const { built, calls, final } = await runHero(call, source);
    const ms = performance.now() - t0;
    btnRun.disabled = false;
    if (!built.ok) {
      setOut("Run in VM · refused before load", "rejected",
        ...renderedNodes(built.rendered || built.error || "compile failed"),
        "\n", tok("dim", "The compiler refused the script, so the VM never started."));
      return;
    }
    if (!final || !final.ok) {
      setOut("Run in VM", "error", tok("err", (final && final.error) || "the run failed"));
      return;
    }
    if (runs.source !== source) runs = { source, count: 0, first: null };
    runs.count++;
    const counters = { fuel: final.fuel_used, mem: final.mem_peak };
    if (!runs.first) runs.first = counters;
    const same = runs.first.fuel === counters.fuel && runs.first.mem === counters.mem;
    const lines = calls.map((c) => [
      tok("dim", "host "), tok("fn", c.name), `(${c.args.map((a) => JSON.stringify(a)).join(", ")})`,
      tok("dim", " -> "), c.reply === null ? tok("err", "refused") : JSON.stringify(c.reply), "\n",
    ]).flat();
    const result = final.state === "done"
      ? [tok("ok", "done"), " ", final.value_canonical]
      : [tok("err", `trap ${final.trap.trap}`), "\n", ...renderedNodes(final.rendered || "")];
    out.dataset.fuel = String(counters.fuel);
    out.dataset.mem = String(counters.mem);
    out.dataset.runs = String(runs.count);
    setOut(`Run in VM · triage("T-1042") · ${fmtMs(ms)}`, final.state,
      ...lines, ...result, "\n",
      tok("kw", `fuel_used=${fmtInt(counters.fuel)} mem_peak=${fmtInt(counters.mem)} B`), "  ",
      runs.count === 1
        ? tok("dim", "run #1. Run it again.")
        : same
          ? tok("ok", `run #${runs.count}: identical to run #1`)
          : tok("err", `run #${runs.count}: differs from run #1`));
  }

  editor.set(HERO_SOURCE);
  editor.onChange = scheduleCheck;
  syncButtons();

  btnDelete.addEventListener("click", () => {
    const next = toggleDelete(editor.value);
    editor.set(next === null ? (hasDelete(editor.value) ? HERO_SOURCE : toggleDelete(HERO_SOURCE)) : next);
    revealErrors = hasDelete(editor.value);
    if (!revealErrors && scroller) scroller.scrollTop = 0;
    scheduleCheck();
  });
  btnReset.addEventListener("click", () => {
    editor.set(HERO_SOURCE);
    if (scroller) scroller.scrollTop = 0;
    scheduleCheck();
  });
  btnRun.addEventListener("click", run);

  status("Loading WASM", "warn");
  worker.init(20000).then((info) => {
    if (!info.ok) {
      status("WASM failed to load", "err");
      setOut("Runtime", "error", tok("err", info.error || "the WASM module did not load"));
      return;
    }
    ready = true;
    root.dataset.ready = "true";
    status(`WASM ready in ${fmtMs(info.elapsedMs || 0)}`, "ok");
    syncButtons();
    check();
  });
}

if (typeof document !== "undefined") init();
