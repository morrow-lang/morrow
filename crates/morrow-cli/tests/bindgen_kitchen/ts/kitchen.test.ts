import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { Morrow } from "@morrow-lang/morrow";
import * as k from "./kitchen.ts";

const runtime = await Morrow.load(process.env.MORROW_WASM);
const iface = await readFile(process.env.KITCHEN_IFACE!, "utf8");
const plugin = await readFile(process.env.KITCHEN_PLUGIN!, "utf8");
const program = runtime.compile({ kitchen: iface, plugin }, "plugin");

const item = (cls: string): k.Item => ({
  class: cls, func: 3n, default: true, def: 2.0, var: ["a"], this: new Map([["x", 1n]]),
  interface: k.morrowSome(undefined), package: k.morrowNone, from: new Map([[2n, 0.5]]),
  switch: null, none: -1n, error: "e", chan: false, with: -9223372036854775808n,
});

const host: k.KitchenHost = {
  logs: [] as string[],
  lookup: async (key: string, limit: bigint) =>
    key === "missing" ? k.morrowErr("no such key") : k.morrowOk({ ...item(key), func: limit }),
  log(message: string) { (this as unknown as { logs: string[] }).logs.push(message); return null; },
  nested: (value) => (value.some && value.value === undefined ? k.morrowSome(null) : k.morrowNone),
  scores: () => new Map([["b", 2n], ["a", 1n]]),
  paint: (color) => [color, "Red"],
} as k.KitchenHost;

test("verify and blocking calls", async () => {
  k.verify(program);
  const out = await k.run(program, host, item("k"), { tag: "Tagged", values: [item("k"), ["t"]] });
  assert.ok(out.ok);
  const r = out.value;
  assert.equal(r.color, "Blue");
  assert.equal(r.big, 9223372036854775807n);
  assert.equal(r.ratio, 0.25);
  assert.deepEqual(r.maybe, { some: true, value: undefined });
  assert.deepEqual(r.unitOpt, { some: true, value: null });
  assert.deepEqual(r.nested, [new Map([["a", 1n], ["b", undefined]])]);
  assert.ok(r.outcome.ok && r.outcome.value.class === "k" && r.outcome.value.func === 3n);
  assert.deepEqual(r.shape, { tag: "Tagged", values: [item("k"), ["t"]] });
  for (const v of [k.morrowNone, k.morrowSome(undefined), k.morrowSome(7n)]) {
    assert.deepEqual(await k.echo(program, host, v, "Green"), v);
  }
  assert.equal(await k.biggest(program, host), -9223372036854775808n);
  assert.equal(await k.touch(program, host, null, k.morrowSome(null)), null);
  const missing = await k.run(program, host, item("missing"), { tag: "Empty" });
  assert.ok(missing.ok);
  assert.deepEqual(missing.value.outcome, { ok: false, error: "no such key" });
});

test("stepped", () => {
  const session = k.startRun(program, item("s"), { tag: "Circle", value: 1.5 });
  const names: string[] = [];
  for (;;) {
    const step = session.step(1000);
    if (step.state === "done") {
      const out = k.decodeRunReturn(step);
      assert.ok(out.ok && out.value.outcome.ok && out.value.outcome.value.class === "s");
      break;
    }
    assert.notEqual(step.state, "trap");
    if (step.state !== "host_call") continue;
    const call = k.decodePendingCall(step);
    names.push(call.extern);
    switch (call.extern) {
      case "kitchen.log": session.provide(k.encodeLogReply(null)); break;
      case "kitchen.lookup": session.provide(k.encodeLookupReply(k.morrowOk(item(call.args.key)))); break;
      case "kitchen.nested": session.provide(k.encodeNestedReply(k.morrowNone)); break;
      case "kitchen.paint": session.provide(k.encodePaintReply([call.args.color])); break;
      case "kitchen.scores": session.provide(k.encodeScoresReply(new Map())); break;
    }
  }
  assert.equal(names.length, 5);
});

test("verify rejects a mismatched plugin", () => {
  const bad = runtime.compile({ kitchen: iface, plugin: "import kitchen\npub const VERSION: Int = 1\npub fn run(input: kitchen.Item, shape: kitchen.Shape) -> Int { 1 }\n" }, "plugin");
  assert.throws(() => k.verify(bad), /export `run` has signature/);
});
