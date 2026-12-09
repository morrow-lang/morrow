// Lab 05, Capability Audit: static `morrow reach`, a live `reach_diff` against the
// approved baseline, and a stepped run where every host call waits for an answer.

import { $, badge, code, h, meta, put, tok } from "./dom.js";
import { debounce, fmtInt } from "./format.js";
import { diffNodes, errorPre } from "./syntax.js";
import { CAP_NET_LINE, toggleNetFetch } from "./presets.js";

// Pills for the host functions an export may reach, or a PURE pill for none.
export function capPills(mayCall) {
  if (!mayCall || !mayCall.length) return h("span", { class: "cap-pill pure" }, "PURE");
  return [
    h("span", { class: "cap-label" }, "may call:"),
    mayCall.map((name) => h("span", { class: "cap-pill" }, name)),
  ];
}

export function createCapabilitiesLab(ctx) {
  const { editor, rpc, preset } = ctx;
  const exportsBox = $("#cap-exports");
  const metaBox = $("#cap-meta");
  const toggle = $("#cap-toggle");
  const exportSel = $("#cap-export");
  const argsInput = $("#cap-args");
  const runBtn = $("#cap-run");
  const log = $("#cap-log");
  const ask = $("#cap-ask");
  const askTitle = $("#cap-ask-title");
  const reply = $("#cap-reply");
  const diffBadge = $("#cap-diff-badge");
  const diffPre = $("#cap-diff");
  let handle = null;
  let session = null;
  let seq = 0;

  function setToggle() {
    const hasNet = editor.value.includes(CAP_NET_LINE);
    toggle.textContent = hasNet ? "Remove host.net_fetch call" : "Add host.net_fetch call";
    toggle.classList.toggle("on", hasNet);
  }

  // Compare the editor against the approved preset: which host functions became reachable?
  async function reachDiff(mine) {
    const res = await rpc("reach_diff", {
      old_source: preset.source,
      new_source: editor.value,
      libs: preset.libs,
    });
    if (mine !== seq || !ctx.isActive()) return;
    if (!res.ok) {
      put(diffBadge, badge("no diff", "err"));
      put(diffPre, tok("dim", "Fix the script to compare it with the approved baseline."));
      return;
    }
    diffBadge.dataset.widened = String(res.widened);
    put(diffBadge, badge(`widened: ${res.widened}`, res.widened ? "err" : "ok"));
    if (!res.changed) {
      put(diffPre, tok("ok", "no capability change"), " against the approved baseline\n",
        tok("dim", "Add the host.net_fetch call above, or call a host function in the editor."));
    } else {
      put(diffPre, diffNodes(res.rendered.trimEnd()));
    }
  }

  async function audit() {
    const mine = ++seq;
    setToggle();
    const res = await rpc("compile", { root: "main", sources: ctx.sources() });
    if (mine !== seq || !ctx.isActive()) {
      if (res.ok) rpc("drop", { handle: res.handle });
      return;
    }
    reachDiff(mine);
    if (!res.ok) {
      editor.markErrors((res.diagnostics || []).filter((d) => d.module === "main").map((d) => d.line));
      put(metaBox, badge("Does not compile", "err"));
      put(exportsBox, errorPre(res.rendered || res.error || ""));
      return;
    }
    editor.markErrors([]);
    if (handle !== null) rpc("drop", { handle });
    handle = res.handle;
    const exports = res.schema.exports;
    put(metaBox, badge("Audited statically", "ok"),
      meta(`0 instructions executed · ${fmtInt(res.bytecode_bytes)} B bytecode · sha256 `,
        code(res.sha256.slice(0, 16))));
    put(exportsBox, exports.map((x) => h("div", { class: `cap-row ${x.may_call.length ? "" : "is-pure"}`.trim() },
      h("code", { class: "cap-sig" }, `${x.name}(${x.params.join(", ")}) -> ${x.return}`),
      h("div", { class: "cap-pills" }, capPills(x.may_call)))));
    const previous = exportSel.value;
    put(exportSel, exports.map((x) => h("option", { value: x.name }, x.name)));
    if (exports.some((x) => x.name === previous)) exportSel.value = previous;
    else syncArgs();
  }

  function syncArgs() {
    argsInput.value = preset.args[exportSel.value] || "[]";
  }

  function addLog(kind, ...children) {
    log.append(h("li", { class: kind || null }, ...children));
  }

  function callText(name, args) {
    return `${name}(${args.map((a) => JSON.stringify(a)).join(", ")})`;
  }

  async function pump() {
    while (session !== null) {
      const res = await rpc("step", { session, slice_fuel: 1000 });
      if (!res.ok) {
        addLog("err", tok("err", "error"), ` ${res.error}`);
        session = null;
        break;
      }
      if (res.state === "yielded") continue;
      if (res.state === "host_call") {
        const text = callText(res.extern_name, res.args_json || []);
        addLog("warn", tok("kw", "Step::HostCall"), " ", code(text), " ",
          tok("dim", `VM paused at fuel ${fmtInt(res.fuel_used)}`));
        put(askTitle, "The plugin wants ", code(text));
        reply.value = preset.replies[res.extern_name] || "null";
        ask.hidden = false;
        return;
      }
      session = null;
      if (res.state === "done") {
        addLog("ok", tok("ok", "Done"), " ", code(res.value_canonical), " ",
          tok("dim", `fuel ${fmtInt(res.fuel_used)}, peak ${fmtInt(res.mem_peak)} B`));
      } else if (res.state === "trap") {
        addLog("err", tok("err", `Trap ${res.trap.trap}`), errorPre(res.rendered));
      }
    }
    ask.hidden = true;
    runBtn.disabled = false;
  }

  async function run() {
    if (handle === null) await audit();
    if (handle === null) return;
    if (session !== null) await rpc("cancel", { session });
    put(log);
    ask.hidden = true;
    let args;
    try {
      args = JSON.parse(argsInput.value || "[]");
      if (!Array.isArray(args)) throw new Error("not an array");
    } catch {
      addLog("err", tok("err", "args must be a JSON array"));
      return;
    }
    const res = await rpc("start", {
      handle, export: exportSel.value, args_json: args, fuel: 100000, memory: 1048576, depth: 64, defer_all: true,
    });
    if (!res.ok || res.trap) {
      addLog("err", tok("err", res.error || res.trap.trap), res.rendered ? errorPre(res.rendered) : null);
      return;
    }
    session = res.session;
    runBtn.disabled = true;
    addLog(null, tok("ty", "start"), " ", code(callText(exportSel.value, args)), " with every host call deferred");
    pump();
  }

  toggle.addEventListener("click", () => {
    const next = toggleNetFetch(editor.value);
    if (next === null) {
      ctx.flash("Edit the `let status = ...` line in label() yourself", "err");
      return;
    }
    editor.set(next);
    audit();
  });
  exportSel.addEventListener("change", syncArgs);
  runBtn.addEventListener("click", run);
  $("#cap-allow").addEventListener("click", async () => {
    if (session === null) return;
    ask.hidden = true;
    const res = await rpc("provide", { session, value_json: reply.value });
    if (!res.ok) {
      addLog("err", tok("err", "reply rejected"), ` ${res.error}`);
      ask.hidden = false;
      return;
    }
    addLog("ok", tok("ok", "Allowed"), " host replied ", code(reply.value));
    if (res.trap) {
      session = null;
      runBtn.disabled = false;
      addLog("err", tok("err", `Trap ${res.trap.trap}`));
      return;
    }
    pump();
  });
  $("#cap-deny").addEventListener("click", async () => {
    if (session === null) return;
    ask.hidden = true;
    await rpc("provide", { session, error: "denied by host policy" });
    addLog("err", tok("err", "Denied"), " host returned ", code('HostError("denied by host policy")'));
    // The next step reports the HostError trap the script could not catch.
    pump();
  });

  return {
    enter: audit,
    onChange: debounce(audit, 250),
    leave() {
      if (session !== null) rpc("cancel", { session });
      session = null;
      ask.hidden = true;
      runBtn.disabled = false;
    },
  };
}
