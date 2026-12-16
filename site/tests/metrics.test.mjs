import assert from "node:assert/strict";
import test from "node:test";
import worker from "../worker.mjs";

test("only fixed, empty, same-origin POSTs can reach the private counters", async () => {
  const origin = "https://morrow-lang.org";
  const calls = [];
  const env = {
    COUNTERS: {
      record: async (action) => {
        calls.push(action);
        return true;
      },
    },
    EVENT_LIMIT: { limit: async () => ({ success: true }) },
  };
  async function send(action, headers = {}, options = {}) {
    const request = new Request(origin + "/_events/" + action, {
      method: "POST",
      headers: {
        Origin: origin,
        "Sec-Fetch-Site": "same-origin",
        "X-Site-Event": "1",
        ...headers,
      },
      ...options,
    });
    return (await worker.fetch(request, env)).status;
  }
  for (const headers of [
    { DNT: "1" },
    { "Sec-GPC": "1" },
    { Origin: "https://example.org" },
    { "Sec-Fetch-Site": "same-site" },
    { "User-Agent": "HeadlessChrome" },
    { "X-Site-Event": "0" },
  ])
    assert.equal(await send("view", headers), 204);
  assert.equal(await send("rule-change", {}, { body: "private text" }), 204);
  assert.equal(await send("view?code=test"), 404);
  assert.equal(await send("other"), 404);
  assert.equal(await send("view", {}, { method: "GET" }), 405);
  assert.deepEqual(calls, []);
  const actions = [
    "view",
    "game-run",
    "rule-change",
    "playground-view",
    "github",
    "docs",
  ];
  for (const action of actions) assert.equal(await send(action), 204);
  env.EVENT_LIMIT.limit = async () => ({ success: false });
  assert.equal(await send("view"), 204);
  assert.deepEqual(calls, actions);
  env.EVENT_LIMIT.limit = async () => {
    throw Error("unavailable");
  };
  assert.equal(await send("view"), 503);
});

import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";

const script = readFileSync(new URL("../counts.js", import.meta.url), "utf8");
const origin = "https://morrow-lang.org";
function visit({ navigator = {}, host = origin, playground = false } = {}) {
  const calls = [];
  const document = Object.assign(new EventTarget(), {
    visibilityState: "hidden",
    body: { classList: { contains: () => playground } },
  });
  runInNewContext(script, {
    document, navigator, location: { origin: host },
    fetch: async (url, options) => {
      calls.push({ url, options });
      throw Error("offline");
    },
  });
  assert.deepEqual(calls, []);
  document.visibilityState = "visible";
  for (let i = 0; i < 2; i++) {
    for (const name of ["visibilitychange", "morrow:game-run", "morrow:rule-change", "morrow:unknown"])
      document.dispatchEvent(new Event(name));
    for (const href of [origin + "/docs.html#local", "https://github.com/morrow-lang/morrow"]) {
      document.closest = () => new URL(href);
      document.dispatchEvent(new Event("click"));
    }
  }
  return calls;
}

test("fixed, empty requests count once, including when blocked", () => {
  const calls = visit();
  assert.deepEqual(calls.map(c => c.url), ["view", "game-run", "rule-change", "docs", "github"].map(a => "/_events/" + a));
  for (const { options } of calls) {
    assert.equal(options.body, undefined);
    assert.equal(options.credentials, "omit");
    assert.equal(options.referrerPolicy, "no-referrer");
    assert.equal(options.method, "POST");
  }
  assert.equal(visit({ playground: true, host: "https://www.morrow-lang.org" })[0].url, "/_events/playground-view");
  for (const navigator of [{ webdriver: true }, { globalPrivacyControl: true }, { doNotTrack: "1" }])
    assert.deepEqual(visit({ navigator }), []);
  assert.deepEqual(visit({ host: "http://localhost" }), []);
});
