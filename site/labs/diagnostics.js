// Lab 01, Compiler Diagnostics: live `morrow check` with quick fixes.

import { $, badge, code, h, meta, put, tok } from "./dom.js";
import { debounce, fmtMs, plural } from "./format.js";
import { renderedNodes } from "./syntax.js";
import { capPills } from "./capabilities.js";

const encoder = new TextEncoder();
const decoder = new TextDecoder();

// Apply compiler edits. Offsets are UTF-8 byte offsets into the module source.
function applyEdits(source, edits) {
  let bytes = encoder.encode(source);
  for (const edit of [...edits].sort((a, b) => b.start - a.start)) {
    const inserted = encoder.encode(edit.new_text);
    const next = new Uint8Array(bytes.length - (edit.end - edit.start) + inserted.length);
    next.set(bytes.subarray(0, edit.start), 0);
    next.set(inserted, edit.start);
    next.set(bytes.subarray(edit.end), edit.start + inserted.length);
    bytes = next;
  }
  return decoder.decode(bytes);
}

export function createDiagnosticsLab(ctx) {
  const { editor, rpc } = ctx;
  const summary = $("#bi-summary");
  const list = $("#bi-diags");
  const out = $("#bi-rendered");
  const fixBtn = $("#bi-fix");
  let seq = 0;

  function exportRow(entry) {
    const signature = `${entry.name}(${entry.params.join(", ")}) -> ${entry.return}`;
    return h("li", { class: "diag ok" },
      h("span", { class: "diag-code" }, "export"), code(signature), capPills(entry.may_call));
  }

  function diagnosticRow(diag) {
    const fix = (diag.fixes || [])[0];
    const row = h("li", { class: "diag" },
      h("span", { class: "diag-code" }, diag.code),
      h("span", { class: "diag-msg" }, diag.message),
      h("span", { class: "diag-loc" }, `line ${diag.line}:${diag.col}`));
    if (fix) {
      const label = fix.applicability === "machine_applicable" ? "Fix" : "Apply suggestion";
      const button = h("button", { class: "mini-btn", type: "button" }, `${label}: ${fix.title}`);
      button.addEventListener("click", () => {
        editor.set(applyEdits(editor.value, fix.edits.filter((edit) => edit.module === "main")));
        check();
      });
      row.append(button);
    }
    return row;
  }

  async function check() {
    const mine = ++seq;
    const res = await rpc("check", { root: "main", sources: ctx.sources() });
    if (mine !== seq || !ctx.isActive()) return;
    const diags = (res.diagnostics || []).filter((d) => !d.module || d.module === "main");
    editor.markErrors(diags.filter((d) => d.severity === "error").map((d) => d.line));
    const machine = (res.fixes || []).filter((f) => f.applicability === "machine_applicable").length;
    fixBtn.disabled = machine === 0;
    fixBtn.textContent = machine ? `Apply Quick Fix (${machine})` : "Apply Quick Fix";
    const command = `$ morrow check ${ctx.preset.file}`;
    if (res.ok) {
      const exports = (res.schema_json && res.schema_json.exports) || [];
      put(summary, badge("Compiles clean", "ok"), meta(`0 diagnostics in ${fmtMs(res.elapsedMs || 0)}`));
      put(list, exports.map(exportRow));
      put(out, tok("ok", command), "\n", tok("ok", "ok"),
        ": no diagnostics. The plugin type-checks against the zdeck host interface.");
      return;
    }
    if (!res.diagnostics) {
      put(summary, badge("Error", "err"));
      put(list);
      put(out, res.error || "unknown error");
      return;
    }
    const errors = diags.filter((d) => d.severity === "error").length;
    put(summary, badge(plural(errors, "error"), "err"),
      meta(`caught before load in ${fmtMs(res.elapsedMs || 0)}`));
    put(list, diags.map(diagnosticRow));
    put(out, tok("dim", command), "\n", renderedNodes(res.rendered));
  }

  fixBtn.addEventListener("click", async () => {
    const res = await rpc("apply_fixes", { root: "main", sources: ctx.sources() });
    if (res.ok && res.applied > 0) {
      editor.set(res.source);
      ctx.flash(`morrow fix applied ${res.applied} machine-applicable fix${res.applied === 1 ? "" : "es"}`, "ok");
    }
    check();
  });

  return { enter: check, onChange: debounce(check, 200) };
}
