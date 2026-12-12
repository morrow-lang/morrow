// The CLI walkthrough and the homepage run the same source. Only Morrow computes prices.
import { $, put } from "../labs/dom.js";
import { recordedToPlain } from "../labs/host-values.js";
import { recordRun } from "../labs/stepped-run.js";
import { highlightSource } from "../labs/syntax.js";

export async function recordCheckout(call, original) {
  const built = await call("compile", { root: "main", sources: { main: original } });
  if (!built.ok) throw new Error(built.error);
  const { handle, schema } = built;
  try {
    const run = await recordRun(call, {
      handle, schema, exportName: "main", args: [],
      limits: { fuel: 20000, memory: 1048576, depth: 64 },
    });
    if (!run.ok || !run.transcript.outcome.value) throw new Error("Could not record checkout");
    const before = recordedToPlain(run.transcript.outcome.value, schema);
    const traces = JSON.stringify([{ name: "order", transcript: run.transcript }]);

    return async (percent, fixed) => {
      let source = original.replace("percent = 5", `percent = ${percent}`);
      if (fixed) source = source.replace("net >= 5000", "subtotal >= 5000");
      const result = await call("impact", { source, baseline_source: original, traces_json: traces });
      if (!result.ok || !["changed", "unchanged"].includes(result.report.executions[0].status)) {
        throw new Error("Could not replay checkout");
      }
      const after = { ...before };
      for (const group of result.report.groups) after[group.path_text] = Number(group.after.int);
      return { before, after, source };
    };
  } finally {
    await call("drop", { handle });
  }
}

const price = (cents) => "$" + (cents / 100).toFixed(2);

export async function startCheckout(call) {
  const form = $("#checkout");
  const controls = $("#order-controls");
  const note = $("#order-note");
  function unavailable() {
    controls.disabled = true;
    note.textContent = "Live replay unavailable. Follow the checkout example in the README.";
    form.dataset.state = "error";
  }

  try {
    const response = await fetch("/demos/checkout.mr");
    if (!response.ok) throw new Error("Missing checkout example");
    const replay = await recordCheckout(call, await response.text());
    let seq = 0;
    async function update() {
      const current = ++seq;
      const percent = Number(form.elements.percent.value);
      const fixed = form.elements.fixed.checked;
      form.dataset.state = "loading";
      const { before, after, source } = await replay(percent, fixed);
      if (current !== seq) return;
      $("#replay-rate").textContent = `Edit · ${percent}%`;
      put($("#order-source"), highlightSource(source.trimEnd()));
      for (const field of ["discount", "shipping", "total"]) {
        for (const [side, receipt] of [["before", before], ["after", after]]) {
          const value = receipt[field];
          $(`#${side}-${field}`).textContent = field === "shipping" && !value ? "Free" :
            (field === "discount" ? "−" : "") + price(value);
        }
      }
      const delta = after.total - before.total;
      $("#order-delta").textContent = delta === 0 ? "Same total" :
        `${price(Math.abs(delta))} ${delta > 0 ? "more" : "less"}`;
      note.textContent = after.shipping
        ? `At ${price(after.total - after.shipping)}, the order lost free shipping.`
        : fixed ? "Shipping now uses the original $53 subtotal." : "The discounted order still qualifies for free shipping.";
      form.dataset.state = delta > 0 ? "higher" : delta < 0 ? "lower" : "same";
    }
    await update();
    controls.disabled = false;
    form.addEventListener("change", () => update().catch(unavailable));
  } catch {
    unavailable();
  }
}
