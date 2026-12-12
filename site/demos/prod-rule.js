// Home page demo 3, "Change a production rule": replay recorded orders against an edit.
//
// The checkout service calls one Morrow rule, `customer_discount(order) -> Discount`.
// The page records a day of orders with today's rule (one v1 transcript per order, as
// `morrow run --record` writes them). Every edit is then checked by the WASM `impact` op,
// the browser build of `morrow impact`: each recorded order is replayed offline against
// the edited rule, and changed outputs are grouped by field. Clicking an order shows its
// before and after, and "Create regression test" turns it into a real `.mr` test with
// the WASM `generate_test` op.
//
// Everything except `createProdRule` is DOM-free, so Node checks run the same code.

import { $, code, h, put, tok } from "../labs/dom.js";
import { fmtInt, fmtMs, plural } from "../labs/format.js";
import { ReplyBook, recordedToPlain } from "../labs/host-values.js";
import { recordRun } from "../labs/stepped-run.js";
import { renderedNodes } from "../labs/syntax.js";

export const PR_SHOP = `/// Types the checkout service passes to the discount rule.
pub enum Tier {
    Bronze,
    Silver,
    Gold,
}

pub record Order {
    order_id: String,
    customer_id: String,
    tier: Tier,
    subtotal_cents: Int,
    items: Int,
}

pub record Discount {
    percent: Int,
    cents: Int,
    reason: String,
}
`;

export const PR_RULE = `import shop

/// Loyalty discount, applied at checkout to every order.
pub fn customer_discount(order: shop.Order) -> shop.Discount {
    let percent = match order.tier {
        shop.Tier::Gold => 10,
        shop.Tier::Silver => 5,
        shop.Tier::Bronze => if order.subtotal_cents >= 20000 { 3 } else { 0 },
    }
    let cents = order.subtotal_cents * percent / 100
    let capped = if cents > 2500 { 2500 } else { cents }
    let reason = if percent == 0 { "no discount" } else { f"{percent}% loyalty" }
    shop.Discount(percent, cents: capped, reason)
}
`;

export const PR_ROOT = "main";
export const PR_MODULE = "main";
export const PR_EXPORT = "customer_discount";
export const PR_LIBS = { shop: PR_SHOP };
export const ruleSources = (source) => ({ ...PR_LIBS, main: source });

// One-click edits a product manager might ask for.
export const PR_EDITS = [
  { id: "gold", label: "Gold 10% → 12%", from: "shop.Tier::Gold => 10,", to: "shop.Tier::Gold => 12," },
  { id: "cap", label: "Cap 25.00 → 20.00", from: "if cents > 2500 { 2500 }", to: "if cents > 2000 { 2000 }" },
  { id: "bronze", label: "Bronze from 150.00", from: "order.subtotal_cents >= 20000", to: "order.subtotal_cents >= 15000" },
];

// Apply or undo one edit. Returns null when the rule no longer has the line.
export function toggleEdit(source, id) {
  const edit = PR_EDITS.find((e) => e.id === id);
  if (!edit) return null;
  if (source.includes(edit.to)) return source.replace(edit.to, edit.from);
  if (source.includes(edit.from)) return source.replace(edit.from, edit.to);
  return null;
}

export const editApplied = (source, id) => {
  const edit = PR_EDITS.find((e) => e.id === id);
  return Boolean(edit) && source.includes(edit.to);
};

const TIERS = ["Bronze", "Silver", "Gold"];
export const ORDER_COUNT = 60;
export const CUSTOMER_COUNT = 24;
const LIMITS = { fuel: 20000, memory: 1048576, depth: 64 };

// A deterministic day of orders: 24 customers, each with a fixed tier.
export function makeOrders(seed = 2026, count = ORDER_COUNT) {
  let x = seed >>> 0 || 1;
  const next = () => {
    x = (Math.imul(x, 1664525) + 1013904223) >>> 0;
    return x;
  };
  const tierOf = (c) => TIERS[(c * 7 + 3) % 5 === 0 ? 2 : (c * 7 + 3) % 5 < 3 ? 0 : 1];
  const orders = [];
  for (let i = 0; i < count; i++) {
    const c = next() % CUSTOMER_COUNT;
    orders.push({
      order_id: `O-${4100 + i}`,
      customer_id: `C-${String(101 + c)}`,
      tier: tierOf(c),
      subtotal_cents: 800 + (next() % 31200),
      items: 1 + (next() % 6),
    });
  }
  return orders;
}

// Record every order with today's rule, as `morrow run --record` would in production.
export async function recordOrders(call, orders = makeOrders(), source = PR_RULE) {
  const built = await call("compile", { root: PR_ROOT, sources: ruleSources(source) });
  if (!built.ok) throw new Error(built.rendered || built.error || "the recorded rule does not compile");
  const book = new ReplyBook({});
  const recorded = [];
  try {
    for (const order of orders) {
      const run = await recordRun(call, {
        handle: built.handle, schema: built.schema, exportName: PR_EXPORT, args: [order], limits: LIMITS, book,
      });
      if (!run.ok) throw new Error(run.error);
      recorded.push({
        name: order.order_id,
        order,
        transcript: run.transcript,
        before: recordedToPlain(run.transcript.outcome.value, built.schema),
      });
    }
  } finally {
    await call("drop", { handle: built.handle });
  }
  return { schema: built.schema, source, recorded };
}

// The WASM `impact` report of `source` over the recorded orders.
export async function runImpact(call, source, day) {
  return call("impact", {
    source,
    libs: PR_LIBS,
    baseline_source: day.source,
    traces_json: JSON.stringify(day.recorded.map((r) => ({ name: r.name, transcript: r.transcript }))),
  });
}

// Run the edited rule on the given orders and return each one's new discount.
export async function afterValues(call, source, orders) {
  const built = await call("compile", { root: PR_ROOT, sources: ruleSources(source) });
  if (!built.ok) return null;
  const out = new Map();
  try {
    for (const order of orders) {
      const run = await recordRun(call, {
        handle: built.handle, schema: built.schema, exportName: PR_EXPORT, args: [order], limits: LIMITS, book: new ReplyBook({}),
      });
      const outcome = run.ok && run.transcript.outcome;
      out.set(order.order_id, outcome && outcome.value
        ? recordedToPlain(outcome.value, built.schema)
        : { error: outcome.trap || run.error || "No result" });
    }
  } finally {
    await call("drop", { handle: built.handle });
  }
  return out;
}

// Summarize an impact report: totals, affected customers, and the changed orders.
export function summarize(report, day) {
  const byName = new Map(day.recorded.map((r) => [r.name, r]));
  const changed = report.executions.filter((e) => e.status === "changed").map((e) => byName.get(e.name)).filter(Boolean);
  const customers = new Set(changed.map((r) => r.order.customer_id));
  return {
    replayed: report.summary.total,
    changed: report.summary.changed,
    unchanged: report.summary.unchanged,
    incomplete: report.summary.incomplete + report.summary.invalid,
    customers: customers.size,
    changedOrders: changed,
    widened: Boolean(report.permissions && report.permissions.widened),
  };
}

// Field-by-field differences between two plain discounts.
export function fieldDiffs(before, after) {
  if (!before || !after) return [];
  return Object.keys(before).filter((k) => JSON.stringify(before[k]) !== JSON.stringify(after[k]))
    .map((k) => ({ field: k, before: before[k], after: after[k] }));
}

// A regression test from one recorded order, generated against the edited rule. It pins
// the recorded discount, so it passes on today's rule and fails on a behavior change.
export async function regressionTest(call, source, entry, label) {
  return call("generate_test", {
    source,
    libs: PR_LIBS,
    transcript_json: JSON.stringify(entry.transcript),
    test_name: `impact: ${label} (${entry.order.order_id})`,
  });
}

export async function testAgainst(call, ruleSource, testSource, name) {
  const res = await call("run_tests", { root: PR_ROOT, sources: ruleSources(`${ruleSource.trimEnd()}\n\n${testSource}`) });
  const t = res.ok ? (res.tests || []).find((x) => x.name === name) : null;
  return t ? (t.ok ? "pass" : "fail") : "error";
}

const money = (cents) => `${(cents / 100).toFixed(2)}`;

// ---------------------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------------------

export function createProdRule(ctx) {
  const stage = $("#pr-stage");
  const metricsEl = $("#pr-metrics");
  const groupsEl = $("#pr-groups");
  const ordersEl = $("#pr-orders");
  const inspectEl = $("#pr-inspect");
  const testBtn = $("#pr-test");
  const testOut = $("#pr-test-out");
  const editsEl = $("#pr-edits");

  let day = null;
  let seq = 0;
  let summary = null;
  let after = new Map();
  let selected = null;
  let wantedOrder = null;

  function renderEdits() {
    const source = ctx.source();
    put(editsEl, PR_EDITS.map((edit) => {
      const on = editApplied(source, edit.id);
      const button = h("button", {
        type: "button",
        class: `btn btn-sm ${on ? "btn-primary" : "btn-secondary"}`,
        "aria-pressed": String(on),
        dataset: { edit: edit.id },
      }, edit.label);
      button.addEventListener("click", () => {
        const next = toggleEdit(ctx.source(), edit.id);
        if (next === null) {
          ctx.flash("The rule no longer has the line this edit changes. Reset it first.", "err");
          return;
        }
        ctx.setSource(next);
        analyze();
      });
      return button;
    }));
  }

  function metric(id, value, label, kind) {
    return h("div", { class: `pr-metric ${kind || ""}`.trim(), dataset: { metric: id, value: String(value) } },
      h("strong", null, fmtInt(value)), h("span", null, label));
  }

  function select(name) {
    const entry = day && day.recorded.find((r) => r.name === name);
    if (!entry) return;
    testOut.hidden = true;
    selected = entry;
    stage.dataset.selected = name;
    for (const row of ordersEl.querySelectorAll("button[data-order]")) {
      row.classList.toggle("active", row.dataset.order === name);
      row.setAttribute("aria-pressed", String(row.dataset.order === name));
    }
    const now = after.get(name) || entry.before;
    if (now.error) {
      put(inspectEl, code(name), tok("err", " · Replay failed: " + now.error));
      testBtn.disabled = false;
      return;
    }
    const diffs = fieldDiffs(entry.before, now);
    const changedFields = new Set(diffs.map((d) => d.field));
    const o = entry.order;
    const fields = (value) => Object.entries(value).map(([k, v]) => h("div", { class: changedFields.has(k) ? "pr-field changed" : "pr-field" },
      h("span", null, k), h("code", null, JSON.stringify(v))));
    put(inspectEl,
      h("p", { class: "pr-order-line" }, tok("dim", "order "), code(o.order_id), tok("dim", " · customer "), code(o.customer_id),
        tok("dim", " · "), o.tier, tok("dim", " · subtotal "), money(o.subtotal_cents), tok("dim", ` · ${o.items} items`)),
      h("div", { class: "pr-sides" },
        h("div", { class: "pr-side" }, h("h4", null, "Recorded (today's rule)"), fields(entry.before)),
        h("div", { class: `pr-side ${diffs.length ? "b" : ""}` }, h("h4", null, "Replayed (your edit)"), fields(now))),
      diffs.length
        ? h("p", { class: "pr-diffs" }, diffs.map((d) => [code(d.field), ": ", JSON.stringify(d.before), " → ", tok("kw", JSON.stringify(d.after)), "  "]))
        : h("p", { class: "pr-diffs" }, tok("ok", "Unchanged by your edit.")));
    testBtn.disabled = false;
  }

  async function analyze() {
    renderEdits();
    if (!day) return;
    const mine = ++seq;
    stage.dataset.state = "checking";
    testOut.hidden = true;
    testBtn.disabled = true;
    delete stage.dataset.selected;
    for (const el of [metricsEl, groupsEl, ordersEl, inspectEl]) put(el);
    const source = ctx.source();
    const t0 = performance.now();
    const res = await runImpact(ctx.call, source, day);
    if (mine !== seq) return;
    const ms = performance.now() - t0;
    if (!res.ok || !res.report) {
      const diags = res.diagnostics || [];
      ctx.markErrors(diags.filter((d) => d.module === PR_MODULE).map((d) => d.line));
      stage.dataset.state = "rejected";
      ctx.setStatus(diags[0] ? `${diags[0].code}: rejected` : "Rejected", "err");
      ctx.report("morrow impact · the edited rule does not compile", "rejected",
        ...renderedNodes(res.rendered || res.error || "impact failed"));
      return;
    }
    ctx.markErrors([]);
    const report = res.report;
    summary = summarize(report, day);
    if (summary.incomplete) {
      const problem = report.executions.find((e) => e.status === "invalid" || e.status === "incomplete");
      stage.dataset.state = "incomplete";
      ctx.setStatus("Replay incomplete", "warn");
      const message = `${summary.incomplete} of ${summary.replayed} orders could not be compared. ${problem?.note || ""}`;
      put(metricsEl, h("p", { class: "pg-meta" }, message));
      ctx.report("morrow impact", "rejected", tok("warn", message));
      return;
    }
    const values = await afterValues(ctx.call, source, summary.changedOrders.map((r) => r.order));
    if (mine !== seq) return;
    if (!values) {
      stage.dataset.state = "error";
      ctx.setStatus("Replay failed", "err");
      ctx.report("morrow impact", "rejected", tok("err", "Could not load the edited rule."));
      return;
    }
    after = values;
    stage.dataset.state = "ok";
    stage.dataset.replayed = String(summary.replayed);
    stage.dataset.changed = String(summary.changed);
    stage.dataset.customers = String(summary.customers);
    put(metricsEl,
      metric("replayed", summary.replayed, "recorded orders replayed offline"),
      metric("changed", summary.changed, "orders would change", summary.changed ? "warn" : "ok"),
      metric("customers", summary.customers, "affected customers", summary.customers ? "warn" : "ok"));
    ctx.setStatus(summary.changed ? `${plural(summary.changed, "order")} change` : "No behavior change", summary.changed ? "warn" : "ok");
    ctx.report(`morrow impact --against orders/ discount.mr · ${fmtMs(ms)}`, "ok",
      tok(summary.changed ? "warn" : "ok", summary.changed ? "behavior changed" : "no behavior change"),
      `: ${fmtInt(summary.replayed)} recorded orders replayed offline, ${fmtInt(summary.changed)} changed, ${fmtInt(summary.customers)} customers affected.`,
      "\n", tok("dim", summary.widened ? "Permissions widened." : "Permissions unchanged: the rule still reaches no host function."));
    put(groupsEl, report.groups.length
      ? report.groups.map((g) => h("li", { dataset: { group: g.id, path: g.path_text } },
        code(g.path_text || "(result)"), ": ", g.before_display, " → ", tok("kw", g.after_display),
        tok("dim", ` · ${plural(g.affected_executions, "order")}${g.certain ? "" : " (uncertain)"}`)))
      : h("li", { class: "tt-empty" }, `Every one of the ${fmtInt(summary.replayed)} recorded orders gets exactly the same discount.`));
    const rows = summary.changedOrders.map((entry) => {
      const now = after.get(entry.name);
      const button = h("button", { type: "button", class: "pr-row", dataset: { order: entry.name }, "aria-pressed": "false" },
        h("span", null, entry.name), h("span", null, entry.order.customer_id), h("span", null, entry.order.tier),
        h("span", null, money(entry.order.subtotal_cents)),
        h("span", { class: "pr-delta" }, money(entry.before.cents), " → ", now.error ? "Error" : money(now.cents)));
      button.addEventListener("click", () => select(entry.name));
      return h("li", null, button);
    });
    put(ordersEl, rows.length ? rows : h("li", { class: "tt-empty" }, "No order changed. Try one of the edits above."));
    const keep = wantedOrder
      || (selected && summary.changedOrders.some((r) => r.name === selected.name) ? selected.name : null);
    wantedOrder = null;
    const pick = (keep && day.recorded.some((r) => r.name === keep)) ? keep
      : (summary.changedOrders[0] ? summary.changedOrders[0].name : day.recorded[0].name);
    select(pick);
  }

  async function createTest() {
    if (!selected) return;
    testBtn.disabled = true;
    const source = ctx.source();
    const current = selected;
    const generation = seq;
    const stale = () => generation !== seq || current !== selected || source !== ctx.source();
    const now = after.get(selected.name) || selected.before;
    const diffs = fieldDiffs(selected.before, now);
    const label = diffs.length ? diffs.map((d) => `${d.field} ${JSON.stringify(d.before)} -> ${JSON.stringify(d.after)}`).join(", ") : "discount unchanged";
    const res = await regressionTest(ctx.call, source, selected, label);
    if (stale()) return;
    if (!res.ok) {
      testBtn.disabled = false;
      testOut.hidden = false;
      put(testOut, tok("err", res.rendered || res.error || "generate_test failed"));
      return;
    }
    const today = await testAgainst(ctx.call, day.source, res.source, res.test_name);
    const edited = await testAgainst(ctx.call, source, res.source, res.test_name);
    if (stale()) return;
    testBtn.disabled = false;
    testOut.hidden = false;
    testOut.dataset.today = today;
    testOut.dataset.edited = edited;
    put(testOut,
      tok("dim", "// generate_test: pins the recorded discount for this order.\n"),
      res.source,
      "\n", tok(today === "pass" ? "ok" : "err", `// today's rule: ${today}`),
      "\n", tok(edited === "pass" ? "ok" : "warn", `// your edit:   ${edited}`),
      edited === "fail" ? tok("dim", "  (the test catches this change; update its expected value if the change is intended)") : "");
  }

  testBtn.addEventListener("click", createTest);
  renderEdits();

  return {
    async ready() {
      stage.dataset.state = "recording";
      put(metricsEl, h("p", { class: "pg-meta" }, `Recording ${fmtInt(ORDER_COUNT)} orders with today's rule...`));
      day = await recordOrders(ctx.call);
      await analyze();
    },
    enter() {
      renderEdits();
    },
    leave() {},
    onSourceChange() {
      analyze();
    },
    reset() {
      testOut.hidden = true;
      analyze();
    },
    shareState() {
      return { inputs: selected ? { order: selected.name } : {}, seed: 0, tick: 0 };
    },
    async restore(link) {
      if (typeof link.inputs.order === "string") wantedOrder = link.inputs.order;
      if (day) await analyze();
    },
  };
}
