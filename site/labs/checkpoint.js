// Lab: Checkpoint Handoff. Freeze a paused run in Worker A, terminate that worker, and
// finish the run in a brand-new Worker B from the checkpoint bytes alone.
//
// Both workers are real, separate Web Workers with their own WASM instance. The page
// plays the host: it answers host calls and carries the checkpoint between them. By
// default the bytes travel sealed in an MRSE v1 envelope: an HMAC-SHA256 tag over the
// key ID, the workflow ID, and the MRCK checkpoint, checked before Worker B restores.

import { $, badge, code, h, put, tok } from "./dom.js";
import { fmtBytes, fmtInt, plural } from "./format.js";
import { ReplyBook } from "./host-values.js";
import { FLIP_TARGETS, base64ToBytes, bytesToBase64, flipBit, readHeader } from "./mrck.js";
import { readEnvelope, sealedFlipTargets } from "./mrse.js";
import { answerHostCall, recordRun, typedArgs } from "./stepped-run.js";
import { errorPre } from "./syntax.js";
import { RuntimeWorker } from "./worker-client.js";

export function createCheckpointLab(ctx) {
  const { editor, preset } = ctx;
  const stateEl = $("#ck-state");
  const argsInput = $("#ck-args");
  const repliesInput = $("#ck-replies");
  const sliceSel = $("#ck-slice");
  const btnStart = $("#ck-start");
  const btnStep = $("#ck-step");
  const btnFreeze = $("#ck-freeze");
  const btnFlip = $("#ck-flip");
  const btnThaw = $("#ck-thaw");
  const flipSel = $("#ck-flip-target");
  const lowCeiling = $("#ck-low-ceiling");
  const b64 = $("#ck-b64");
  const bytesEl = $("#ck-bytes");
  const headerEl = $("#ck-header");
  const flipNote = $("#ck-flip-note");
  const verifyEl = $("#ck-verify");
  const formatSel = $("#ck-format");
  const keyIdInput = $("#ck-key-id");
  const workflowInput = $("#ck-workflow");
  const keyInput = $("#ck-key");
  const wrongKey = $("#ck-wrong-key");
  const sealRow = $("#ck-seal-row");
  const btnTamper = $("#ck-tamper");
  const pane = {
    a: { state: $("#ck-a-state"), fuel: $("#ck-a-fuel"), mem: $("#ck-a-mem"), calls: $("#ck-a-calls"), log: $("#ck-a-log") },
    b: { state: $("#ck-b-state"), fuel: $("#ck-b-fuel"), mem: $("#ck-b-mem"), calls: $("#ck-b-calls"), log: $("#ck-b-log") },
  };
  const limits = { fuel: preset.fuel, memory: preset.memory, depth: preset.depth };

  let workerA = null;
  let workerB = null;
  let run = null; // Worker A's live run: { session, schema, book, pending, calls }
  let frozen = null; // { source, args, repliesText, book, callsBefore, raw, sealed, original }
  let busy = false;
  let generation = 0;

  argsInput.value = preset.args;
  repliesInput.value = preset.replies;
  keyIdInput.value = preset.keyId;
  workflowInput.value = preset.workflowId;
  keyInput.value = preset.key;

  const sealed = () => formatSel.value === "sealed";

  function flipTargets() {
    if (!sealed()) return FLIP_TARGETS;
    let bytes = null;
    try {
      bytes = frozen ? base64ToBytes(frozen.sealed) : null;
    } catch {
      bytes = null;
    }
    return sealedFlipTargets(readEnvelope(bytes)) || [];
  }

  function fillFlipTargets() {
    const keep = flipSel.value;
    const targets = sealed() && !frozen
      ? [{ id: "fuel-used", label: "inner fuel used counter (raw MRCK accepts this flip)" }]
      : flipTargets();
    put(flipSel, targets.map((t) => h("option", { value: t.id }, t.label)));
    if (targets.some((t) => t.id === keep)) flipSel.value = keep;
  }

  function setState(label, kind) {
    stateEl.textContent = label;
    stateEl.className = `pg-badge ${kind || ""}`.trim();
  }

  function paneState(which, label, kind) {
    put(pane[which].state, badge(label, kind));
  }

  function stats(which, res, calls) {
    pane[which].fuel.textContent = fmtInt(res.fuel_used || 0);
    pane[which].mem.textContent = `${fmtInt(res.mem_peak || 0)} B`;
    pane[which].calls.textContent = String(calls);
  }

  function log(which, kind, ...children) {
    const list = pane[which].log;
    list.append(h("li", { class: kind || null }, ...children));
    list.scrollTop = list.scrollHeight;
  }

  function resetPane(which, label) {
    put(pane[which].log);
    paneState(which, label);
    stats(which, {}, 0);
  }

  function setButtons() {
    btnStart.disabled = busy;
    btnStep.disabled = busy || !run;
    btnFreeze.disabled = busy || !run;
    btnFlip.disabled = busy || !frozen;
    btnThaw.disabled = busy || !frozen;
    btnTamper.disabled = busy || !frozen || !sealed();
    sealRow.hidden = !sealed();
  }

  function decoded() {
    try {
      return base64ToBytes(b64.value.trim());
    } catch {
      return null;
    }
  }

  function mrckRows(header) {
    return [
      ["paused on", header.pendingHostCall ? "a deferred host call" : "a fuel slice boundary"],
      ["program SHA-256", header.programSha256],
      ["fuel used / limit", `${fmtInt(header.fuelUsed)} / ${fmtInt(header.fuelLimit)}`],
      ["peak memory / limit", `${fmtInt(header.memPeak)} B / ${fmtBytes(header.memLimit)}`],
      ["call depth limit", String(header.callDepthLimit)],
    ];
  }

  function showRows(rows) {
    put(headerEl, rows.map(([name, value]) => h("div", null, h("dt", null, name), h("dd", null, value))));
  }

  function showCheckpoint() {
    const bytes = decoded();
    if (sealed()) {
      const envelope = bytes && readEnvelope(bytes);
      bytesEl.textContent = bytes ? `${plural(bytes.length, "byte")} of MRSE v1 (sealed)` : "not valid Base64";
      if (!envelope) {
        showRows([["envelope", "too short to decode"]]);
        return;
      }
      showRows([
        ["magic", JSON.stringify(envelope.magic)],
        ["format", `MRSE v${envelope.version}, HMAC-SHA256`],
        ["key ID", envelope.keyId],
        ["workflow ID", envelope.workflowId],
        ["created_at_ms (from the host)", String(envelope.createdAtMs)],
        ["HMAC-SHA256 tag", envelope.tagHex],
        ["sealed MRCK payload", `${fmtInt(envelope.payloadLen)} bytes`],
        ...(envelope.inner ? mrckRows(envelope.inner) : [["inner MRCK", "too short to decode"]]),
      ]);
      return;
    }
    const header = bytes && readHeader(bytes);
    bytesEl.textContent = bytes ? `${plural(bytes.length, "byte")} of MRCK v1` : "not valid Base64";
    if (!header) {
      showRows([["header", "too short to decode"]]);
      return;
    }
    showRows([
      ["magic", JSON.stringify(header.magic)],
      ["format / fuel schedule / builtin table", `v${header.format} / v${header.fuelSchedule} / v${header.builtinTable}`],
      ["paused on", header.pendingHostCall ? "a deferred host call" : "a fuel slice boundary"],
      ["declared length", `${fmtInt(header.totalLen)} bytes`],
      ...mrckRows(header).slice(1),
    ]);
  }

  function clearVerdict() {
    put(verifyEl);
    delete verifyEl.dataset.identical;
  }

  function clearCheckpoint() {
    frozen = null;
    fillFlipTargets();
    b64.value = "";
    b64.disabled = true;
    bytesEl.textContent = "no checkpoint yet";
    put(headerEl);
    put(flipNote, "Freeze Worker A to put a checkpoint here.");
    clearVerdict();
  }

  async function start() {
    const mine = ++generation;
    busy = true;
    setButtons();
    if (workerA) workerA.terminate();
    if (workerB) workerB.terminate();
    workerA = null;
    workerB = null;
    run = null;
    clearCheckpoint();
    resetPane("a", "starting");
    resetPane("b", "not spawned");
    setState("Worker A starting", "warn");

    const fail = (message, rendered) => {
      busy = false;
      paneState("a", "error", "err");
      setState("Error", "err");
      log("a", "err", rendered ? errorPre(message) : tok("err", message));
      setButtons();
    };

    let args;
    let book;
    try {
      args = JSON.parse(argsInput.value.trim() || "[]");
      book = ReplyBook.parse(repliesInput.value);
    } catch (err) {
      fail(err.message);
      return;
    }
    const worker = new RuntimeWorker();
    workerA = worker;
    const call = (op, payload) => worker.call(op, payload);
    const ready = await worker.init();
    if (mine !== generation) return;
    if (!ready.ok) {
      fail(ready.error || "Worker A could not load the WASM module");
      return;
    }
    const source = editor.value;
    const built = await call("compile", { root: "main", sources: ctx.sources() });
    if (mine !== generation) return;
    if (!built.ok) {
      editor.markErrors((built.diagnostics || []).filter((d) => d.module === "main").map((d) => d.line));
      fail(built.rendered || built.error || "compile failed", true);
      return;
    }
    editor.markErrors([]);
    let tagged;
    try {
      tagged = typedArgs(built.schema, preset.export, args);
    } catch (err) {
      fail(err.message);
      return;
    }
    const started = await call("start", {
      handle: built.handle, export: preset.export, args_tagged: tagged,
      fuel: limits.fuel, memory: limits.memory, depth: limits.depth, defer_all: true, tagged: true,
    });
    if (mine !== generation) return;
    if (!started.ok || started.state === "trap") {
      fail(started.rendered || started.error || "could not start", Boolean(started.rendered));
      return;
    }
    run = {
      session: started.session, schema: built.schema, book, pending: null, calls: 0,
      source, args, repliesText: repliesInput.value,
    };
    busy = false;
    paneState("a", "paused", "warn");
    setState("Worker A paused", "warn");
    log("a", null, tok("ty", "start"), ` ${preset.export}() with fuel ${fmtInt(limits.fuel)}, `,
      `sha256 ${built.sha256.slice(0, 12)}`);
    setButtons();
  }

  // One move in Worker A: answer the waiting host call, or run one fuel slice.
  async function step() {
    if (!run || busy) return;
    busy = true;
    setButtons();
    const call = (op, payload) => workerA.call(op, payload);
    let res;
    if (run.pending) {
      const pending = run.pending;
      run.pending = null;
      let answered;
      try {
        answered = await answerHostCall(call, run.session, pending, run.schema, run.book);
      } catch (err) {
        log("a", "err", tok("err", err.message));
        run = null;
        paneState("a", "error", "err");
        busy = false;
        setButtons();
        return;
      }
      run.calls++;
      const reply = answered.recorded.error !== undefined
        ? tok("err", `HostError: ${answered.recorded.error}`)
        : code(JSON.stringify(answered.recorded.plain));
      log("a", "ok", tok("ok", "host replied"), " ", reply);
      res = answered.response.state === "trap" ? answered.response : null;
    }
    if (!res) res = await call("step", { session: run.session, slice_fuel: Number(sliceSel.value) || 25 });
    if (!res.ok) {
      log("a", "err", tok("err", res.error || "step failed"));
      run = null;
    } else {
      stats("a", res, run.calls);
      if (res.state === "yielded") {
        log("a", null, tok("kw", "Yielded"), " ", tok("dim", `fuel ${fmtInt(res.fuel_used)}, peak ${fmtInt(res.mem_peak)} B`));
        paneState("a", "paused on a slice", "warn");
      } else if (res.state === "host_call") {
        run.pending = res;
        const arg = (res.args_tagged || []).map((a) => JSON.stringify(a.v)).join(", ");
        log("a", "warn", tok("kw", "Step::HostCall"), " ", code(`${res.extern_name}(${arg})`), " ",
          tok("dim", `fuel ${fmtInt(res.fuel_used)}`));
        paneState("a", "waiting on a host call", "warn");
      } else if (res.state === "done") {
        log("a", "ok", tok("ok", "Done"), " ", code(res.value_canonical), " ",
          tok("dim", "finished before any freeze. Start Worker A again to try a handoff."));
        paneState("a", "finished", "ok");
        setState("Finished in Worker A", "ok");
        run = null;
      } else {
        log("a", "err", tok("err", `Trap ${res.trap.trap}`), errorPre(res.rendered));
        paneState("a", "trapped", "err");
        run = null;
      }
    }
    busy = false;
    setButtons();
  }

  async function freeze() {
    if (!run || busy) return;
    busy = true;
    setButtons();
    const snapshot = await workerA.call("vm_snapshot", { session: run.session });
    // The host seals the same paused state. It supplies the timestamp; the VM has no clock.
    const seal = snapshot.ok ? await workerA.call("checkpoint_seal", {
      session: run.session, key: keyInput.value, key_id: keyIdInput.value,
      workflow_id: workflowInput.value, created_at_ms: Date.now(),
    }) : snapshot;
    if (!snapshot.ok || !seal.ok) {
      log("a", "err", tok("err", (snapshot.ok ? seal.error : snapshot.error) || "freezing failed"));
      busy = false;
      setButtons();
      return;
    }
    // The run now lives only in these bytes: Worker A and its WASM memory are gone.
    workerA.terminate();
    workerA = null;
    frozen = {
      source: run.source, args: run.args, repliesText: run.repliesText,
      book: run.book, callsBefore: run.calls, raw: snapshot.checkpoint, sealed: seal.sealed,
      original: sealed() ? seal.sealed : snapshot.checkpoint,
    };
    run = null;
    b64.disabled = false;
    b64.value = frozen.original;
    fillFlipTargets();
    showCheckpoint();
    put(flipNote, "Untouched: these are the exact bytes Worker A wrote.");
    log("a", "err", tok("err", "worker.terminate()"), " ",
      tok("dim", `froze ${plural(snapshot.checkpoint_bytes, "byte")} while paused on ${snapshot.state === "host_call" ? "a host call" : "a slice"}`
        + `, sealed into ${plural(seal.sealed_bytes, "byte")} under key ${seal.key_id}`));
    paneState("a", "terminated", "err");
    setState("Frozen: Worker A is gone", "warn");
    busy = false;
    setButtons();
  }

  function flip() {
    if (!frozen) return;
    const targets = flipTargets();
    const target = targets.find((t) => t.id === flipSel.value) || targets[0];
    let bytes;
    try {
      bytes = base64ToBytes(b64.value.trim());
    } catch {
      put(flipNote, tok("err", "The text is no longer valid Base64, so there is no bit to flip."));
      return;
    }
    b64.value = bytesToBase64(flipBit(bytes, target.offset, target.mask));
    showCheckpoint();
    const tampered = b64.value !== frozen.original;
    put(flipNote, tampered
      ? [tok("err", "Tampered"), `: one bit flipped in the ${target.label}. `,
        sealed()
          ? "The HMAC tag no longer matches, so Worker B must refuse it before restore."
          : target.rejected
            ? "The restore validator must refuse it."
            : "This flip leaves a well-formed state, so the validator cannot see it. The comparison below does."]
      : "Bit flipped back: the bytes match what Worker A wrote.");
  }

  async function thaw() {
    if (!frozen || busy) return;
    const mine = ++generation;
    busy = true;
    setButtons();
    clearVerdict();
    if (workerB) workerB.terminate();
    resetPane("b", "spawning");
    const worker = new RuntimeWorker();
    workerB = worker;
    const call = (op, payload) => worker.call(op, payload);
    const done = () => { busy = false; setButtons(); };

    const ready = await worker.init();
    if (mine !== generation) return;
    if (!ready.ok) {
      log("b", "err", tok("err", ready.error || "Worker B could not load the WASM module"));
      done();
      return;
    }
    log("b", null, tok("ty", "new Worker()"), " ", tok("dim", `fresh WASM instance, ${ready.importsCount} host imports`));
    const sources = { ...preset.libs, [preset.root]: frozen.source };
    const built = await call("compile", { root: "main", sources });
    if (mine !== generation) return;
    if (!built.ok) {
      log("b", "err", errorPre(built.rendered || built.error || "compile failed"));
      done();
      return;
    }
    const ceilings = lowCeiling.checked
      ? { ...limits, fuel: Math.floor(limits.fuel / 2) }
      : limits;
    const limitsFields = { fuel: ceilings.fuel, memory: ceilings.memory, depth: ceilings.depth, defer_all: true, tagged: true };
    const op = sealed() ? "checkpoint_open" : "vm_restore";
    const restored = sealed()
      ? await call("checkpoint_open", {
        handle: built.handle, sealed: b64.value.trim(),
        key: wrongKey.checked ? `${keyInput.value}-rotated` : keyInput.value,
        expected_workflow_id: workflowInput.value, ...limitsFields,
      })
      : await call("vm_restore", { handle: built.handle, checkpoint: b64.value.trim(), ...limitsFields });
    if (mine !== generation) return;
    if (!restored.ok) {
      log("b", "err", tok("err", `${op} rejected the checkpoint`), h("pre", { class: "pg-pre is-error" }, restored.error));
      paneState("b", "rejected", "err");
      setState("Checkpoint rejected", "err");
      put(verifyEl, badge("Rejected", "err"), " ",
        h("span", { class: "ck-reject", id: "ck-reject" }, restored.error),
        h("p", { class: "pg-meta" }, sealed()
          ? "The HMAC check runs before the VM sees a byte, so nothing ran in Worker B. Flip the bit back or use the right key to thaw the genuine checkpoint."
          : "Nothing ran in Worker B. Flip the bit back, or untick the lower ceiling, to thaw the genuine checkpoint."));
      done();
      return;
    }
    if (sealed()) {
      log("b", "ok", tok("ok", "HMAC verified"), " ", tok("dim", `key ${restored.key_id}, workflow ${restored.workflow_id}`));
    }
    log("b", "ok", tok("ok", sealed() ? "checkpoint_open" : "vm_restore"), " ", tok("dim", `resumed at fuel ${fmtInt(restored.fuel_used)}, state ${restored.state}`));
    paneState("b", "running", "warn");

    // Finish the run, continuing the host's reply sequence where Worker A stopped.
    const book = frozen.book.clone();
    let calls = frozen.callsBefore;
    let res = restored;
    while (res.ok && (res.state === "yielded" || res.state === "host_call")) {
      if (res.state === "host_call") {
        let answered;
        try {
          answered = await answerHostCall(call, restored.session, res, built.schema, book);
        } catch (err) {
          res = { ok: false, error: err.message };
          break;
        }
        calls++;
        if (answered.response.state === "trap" || !answered.response.ok) {
          res = answered.response;
          break;
        }
      }
      res = await call("step", { session: restored.session, slice_fuel: 1000 });
      if (mine !== generation) return;
    }
    if (!res.ok) {
      log("b", "err", tok("err", res.error || "the thawed run failed"));
      paneState("b", "error", "err");
      done();
      return;
    }
    stats("b", res, calls);
    const outcome = res.state === "done" ? res.value_canonical : `trap ${res.trap.trap}`;
    log("b", res.state === "done" ? "ok" : "err", tok(res.state === "done" ? "ok" : "err", res.state === "done" ? "Done" : "Trap"),
      " ", code(outcome), " ", tok("dim", `fuel ${fmtInt(res.fuel_used)}, peak ${fmtInt(res.mem_peak)} B`));
    paneState("b", res.state === "done" ? "finished" : "trapped", res.state === "done" ? "ok" : "err");

    // Reference: the same call, start to finish, with no pause and no checkpoint.
    const plain = await recordRun(call, {
      handle: built.handle, schema: built.schema, exportName: preset.export, args: frozen.args,
      limits, book: ReplyBook.parse(frozen.repliesText),
    });
    if (mine !== generation) return;
    if (!plain.ok) {
      log("b", "err", tok("err", plain.error));
      done();
      return;
    }
    const reference = plain.final;
    const referenceOutcome = reference.state === "done" ? reference.value_canonical : `trap ${reference.trap.trap}`;
    const rows = [
      ["return value", outcome, referenceOutcome],
      ["fuel_used", fmtInt(res.fuel_used), fmtInt(reference.fuel_used)],
      ["mem_peak", `${fmtInt(res.mem_peak)} B`, `${fmtInt(reference.mem_peak)} B`],
    ];
    const identical = rows.every(([, got, want]) => got === want);
    const tampered = b64.value.trim() !== frozen.original;
    put(verifyEl,
      badge(identical ? "Bit for bit identical" : "Mismatch", identical ? "ok" : "err"),
      h("span", { class: "pg-meta" }, identical
        ? " Worker A + checkpoint + Worker B equals one uninterrupted run."
        : tampered
          ? " The tampered state was well formed, so restore accepted it. Hosts that keep checkpoints in untrusted storage sign them (for example with an HMAC)."
          : " The thawed run differs from the uninterrupted run."),
      h("table", { class: "ts-table ck-table" },
        h("thead", null, h("tr", null, h("th", null), h("th", null, "A, frozen, thawed in B"), h("th", null, "uninterrupted run"), h("th", null))),
        h("tbody", null, rows.map(([name, got, want]) => h("tr", { class: got === want ? null : "fail" },
          h("td", null, name), h("td", null, got), h("td", null, want),
          h("td", null, got === want ? tok("ok", "✓") : tok("err", "✗")))))));
    verifyEl.dataset.identical = String(identical);
    setState(identical ? "Handoff verified" : "Mismatch detected", identical ? "ok" : "err");
    done();
  }

  btnStart.addEventListener("click", start);
  btnStep.addEventListener("click", step);
  btnFreeze.addEventListener("click", freeze);
  btnFlip.addEventListener("click", flip);
  btnThaw.addEventListener("click", thaw);
  // One click: flip the bit raw MRCK cannot see, then try to thaw it.
  btnTamper.addEventListener("click", async () => {
    if (!frozen || !sealed()) return;
    if (b64.value.trim() === frozen.original) {
      flipSel.value = "fuel-used";
      flip();
    }
    await thaw();
  });
  formatSel.addEventListener("change", () => {
    if (frozen) {
      frozen.original = sealed() ? frozen.sealed : frozen.raw;
      b64.value = frozen.original;
      put(flipNote, "Untouched: these are the exact bytes Worker A wrote.");
      clearVerdict();
    }
    fillFlipTargets();
    showCheckpoint();
    setButtons();
  });
  b64.addEventListener("input", () => {
    showCheckpoint();
    if (frozen) put(flipNote, b64.value.trim() === frozen.original ? "Untouched: these are the exact bytes Worker A wrote." : [tok("err", "Edited by hand"), ": Worker B will validate whatever is in this box."]);
  });

  clearCheckpoint();
  setButtons();

  return {
    enter() { setButtons(); },
    onChange: null,
    // Both workers belong to this lab only; leaving it stops them.
    leave() {
      generation++;
      if (workerA) workerA.terminate();
      if (workerB) workerB.terminate();
      workerA = null;
      workerB = null;
      run = null;
      busy = false;
      resetPane("a", "not started");
      resetPane("b", "not spawned");
      clearCheckpoint();
      setState("Idle");
      setButtons();
    },
    reset() {
      argsInput.value = preset.args;
      repliesInput.value = preset.replies;
      keyIdInput.value = preset.keyId;
      workflowInput.value = preset.workflowId;
      keyInput.value = preset.key;
    },
  };
}
