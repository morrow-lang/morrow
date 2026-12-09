// Lab 06, Tests + Mocks: run the embedded `test` blocks, each in a fresh sandbox.

import { $, badge, h, meta, put, tok } from "./dom.js";
import { fmtInt, fmtMs } from "./format.js";
import { errorPre } from "./syntax.js";

export function createTestsLab(ctx) {
  const { editor, rpc } = ctx;
  const summary = $("#ts-summary");
  const table = $("#ts-results");
  const runBtn = $("#ts-run");

  function testRow(test) {
    const failure = test.ok || !test.error
      ? null
      : errorPre(test.error.rendered || test.error.message || test.error.trap);
    return h("tr", { class: test.ok ? null : "fail" },
      h("td", null, test.ok ? tok("ok", "✓") : tok("err", "✗")),
      h("td", null, test.name, failure),
      h("td", null, fmtInt(test.fuel_used)),
      h("td", null, `${fmtInt(test.mem_peak)} B`));
  }

  async function run() {
    runBtn.disabled = true;
    const res = await rpc("run_tests", { root: "main", sources: ctx.sources(), fuel: 100000, memory: 1048576 });
    runBtn.disabled = false;
    if (!ctx.isActive()) return;
    if (!res.ok) {
      editor.markErrors((res.diagnostics || []).filter((d) => d.module === "main").map((d) => d.line));
      put(summary, badge("Does not compile", "err"));
      put(table, errorPre(res.rendered || res.error || ""));
      return;
    }
    editor.markErrors([]);
    put(summary, badge(`${res.passed} passed; ${res.failed} failed`, res.failed ? "err" : "ok"),
      meta(`each test ran in a fresh sandbox, ${fmtMs(res.elapsedMs || 0)} total`));
    put(table, h("table", { class: "ts-table" },
      h("thead", null, h("tr", null,
        h("th", null), h("th", null, "test"), h("th", null, "fuel"), h("th", null, "peak memory"))),
      h("tbody", null, res.tests.map(testRow))));
  }

  runBtn.addEventListener("click", run);
  return { enter: run, onChange: null };
}
