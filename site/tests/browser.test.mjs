// The site in headless Chrome, served with the production headers from `_headers`.
// Run: node --test site/tests/browser.test.mjs   (CHROME_BIN picks the browser)

import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { ATTACKS, CAPABILITIES } from "../labs/attacks.js";
import { LAB_ORDER, PRESETS } from "../labs/presets.js";
import { runVerified, vet } from "../labs/sandbox-run.js";
import { decodeShare, encodeShare } from "../labs/share.js";
import { launchChrome } from "./cdp.mjs";
import { ATTACK_COUNTERS } from "./expected.mjs";
import { serve } from "./serve.mjs";
import { loadRuntime } from "./wasm.mjs";

const WIDTHS = [320, 390, 768, 1024, 1440];
const PAGES = ["/", "/playground.html", "/sandbox.html", "/scenarios.html", "/config.html", "/docs.html", "/changelog.html"];
// The header keeps its full link row down to this width.
const DESKTOP_NAV_MIN = 961;

// Runs before any page script: count Workers, and let a check make one go silent.
const WORKER_PROBE = `(() => {
  const Real = window.Worker;
  window.__workers = [];
  window.Worker = class extends Real {
    constructor(...args) {
      super(...args);
      this.__entry = { url: String(args[0]), terminated: false, silent: false };
      window.__workers.push(this.__entry);
    }
    postMessage(...args) {
      if (!this.__entry.silent) super.postMessage(...args);
    }
    terminate() {
      this.__entry.terminated = true;
      super.terminate();
    }
  };
})();`;

let server;
let chrome;
let base;

before(async () => {
  server = await serve(0);
  chrome = await launchChrome();
  base = `http://127.0.0.1:${server.port}`;
});

after(async () => {
  if (chrome) await chrome.close();
  if (server) await server.close();
});

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const js = (value) => JSON.stringify(value);

// `media` emulates CSS media features, such as { "prefers-reduced-motion": "reduce" }.
async function open(path, width = 1440, media = {}) {
  const page = await chrome.newPage();
  await page.cdp("Page.addScriptToEvaluateOnNewDocument", { source: WORKER_PROBE });
  // Headless Chrome marks an unfocused tab hidden after about two seconds and stops its
  // animation frames. Keep the tab visible, as it is for a visitor looking at it.
  await page.cdp("Emulation.setFocusEmulationEnabled", { enabled: true });
  await page.cdp("Emulation.setEmulatedMedia", {
    features: Object.entries(media).map(([name, value]) => ({ name, value })),
  });
  await page.resize(width, 900);
  await page.goto(base + path);
  await page.waitFor("document.readyState === 'complete' && document.fonts.status === 'loaded'");
  page.text = (selector) => page.evaluate(`document.querySelector(${js(selector)}).textContent.trim()`);
  page.click = (selector) => page.evaluate(`document.querySelector(${js(selector)}).click()`);
  // Set a form field the way typing does, so the page's input handlers run.
  page.fill = (selector, value) => page.evaluate(`(() => {
    const el = document.querySelector(${js(selector)});
    el.value = ${js(String(value))};
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  })()`);
  return page;
}

// Fail on anything a visitor's console would show, and on any blocked resource.
async function assertClean(page, label) {
  assert.deepEqual(await page.evaluate("window.__csp"), [], `${label}: CSP violations`);
  assert.deepEqual(page.errors, [], `${label}: console errors`);
}

async function assertNoOverflow(page, label) {
  const size = await page.evaluate("({ scroll: document.documentElement.scrollWidth, view: document.documentElement.clientWidth })");
  assert.ok(size.scroll <= size.view, `${label}: page is ${size.scroll}px wide in a ${size.view}px viewport`);
}

const labSettled = {
  diagnostics: "document.querySelector('#bi-diags').childElementCount > 0",
  config: "document.querySelector('#cfg-out').textContent.trim().length > 0",
  "time-travel": "/^Paused at fuel/.test(document.querySelector('#tt-state').textContent)",
  checkpoint: "!document.querySelector('#ck-start').disabled",
  v09: "document.querySelector('#tr-state').textContent.trim() === 'Ready'",
  profiler: "Number(document.querySelector('#pf-repeat').dataset.runs || 0) >= 1",
  capabilities: "document.querySelector('#cap-diff-badge').dataset.widened !== undefined",
  tests: "document.querySelector('#ts-results').childElementCount > 0",
};

const sandboxSettled = (runs) => `Number(document.querySelector('#sb-verdict').dataset.runs || 0) >= ${runs}`;
const sandboxRuns = (page) => page.evaluate("Number(document.querySelector('#sb-verdict').dataset.runs || 0)");

// The line numbers the sandbox editor marks for each attack: its trap sites, or the
// lines that name a denied host function.
const ATTACK_LINES = {
  "infinite-loop": [5],
  "memory-bomb": [5],
  "stack-overflow": [3],
  "number-poisoning": [4, 10, 16],
  "out-of-bounds": [7, 16],
  "capability-escape": [4, 8, 9],
};

// Each containment stage as [state, status text, detail text].
function sandboxPipeline(page) {
  return page.evaluate(`Object.fromEntries([...document.querySelectorAll('#sb-pipeline [data-stage]')].map((gate) => [
    gate.dataset.stage,
    [gate.dataset.state, gate.querySelector('.sb-gate-status').textContent, gate.querySelector('.sb-gate-detail').textContent],
  ]))`);
}

const sandboxMarkedLines = (page) => page.evaluate(`({
  gutter: [...document.querySelectorAll('#sb-gutter .g-err')].map((el) => Number(el.textContent)),
  rows: document.querySelectorAll('#sb-hl .ln-err').length,
})`);

// Record every change to the replay state, the three stages, and the fuel and depth
// readouts, each with a timestamp. `sandboxTape` hands back what was recorded and clears it.
const TAPE_PROBE = `(() => {
  window.__tape = [];
  const push = (what, value) => window.__tape.push([Math.round(performance.now()), what, value]);
  const live = document.querySelector('#sb-live');
  new MutationObserver(() => push('playback', live.dataset.playback))
    .observe(live, { attributes: true, attributeFilter: ['data-playback'] });
  new MutationObserver((records) => {
    for (const record of records) push(record.target.dataset.stage, record.target.dataset.state);
  }).observe(document.querySelector('#sb-pipeline'), { attributes: true, attributeFilter: ['data-state'], subtree: true });
  for (const what of ['fuel', 'depth']) {
    new MutationObserver((records) => {
      for (const record of records) for (const node of record.addedNodes) push(what, node.textContent);
    }).observe(document.querySelector('#sb-' + what + '-text'), { childList: true });
  }
})()`;

async function sandboxTape(page) {
  const tape = await page.evaluate("window.__tape.splice(0)");
  const of = (what) => tape.filter((entry) => entry[1] === what);
  const at = (state) => (of("playback").find((entry) => entry[2] === state) || [])[0];
  // Changes made in one task are reported together, so drop immediate repeats.
  const changes = (values) => values.filter((value, i) => i === 0 || value !== values[i - 1]);
  return {
    playback: of("playback").map((entry) => entry[2]),
    replayMs: at("playing") === undefined ? null : at("settled") - at("playing"),
    stages: (what) => changes(of(what).map((entry) => entry[2])),
    // The leading number of each readout in order: "1,788 / 50,000 fuel" is 1788.
    numbers: (what) => changes(of(what).map((entry) => Number(entry[2].split(" / ")[0].replace(/[^0-9]/g, "")))),
  };
}

async function sandboxResults(page) {
  return page.evaluate(`[...document.querySelectorAll('#sb-results .sb-result')].map((card) => ({
    export: card.dataset.export ?? null, state: card.dataset.state, trap: card.dataset.trap || null,
    fuel: Number(card.dataset.fuel), mem: card.dataset.mem === undefined ? null : Number(card.dataset.mem),
    repeat: card.dataset.repeat ?? null,
  }))`);
}

test("the server sends the strict Content Security Policy", async () => {
  const res = await fetch(`${base}/sandbox.html`);
  assert.equal(res.headers.get("content-security-policy"),
    "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; "
    + "media-src 'self'; worker-src 'self'; connect-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'self'");
});

test("every page at every width: no sideways scroll, console errors, or CSP violations", async () => {
  const views = [
    ...PAGES.filter((path) => path !== "/playground.html" && path !== "/sandbox.html").map((path) => ({ path })),
    ...LAB_ORDER.map((lab) => ({ path: `/playground.html#${lab}`, settled: labSettled[lab] })),
    ...ATTACKS.map((attack) => ({ path: `/sandbox.html#${attack.id}`, settled: sandboxSettled(1) })),
  ];
  for (const width of WIDTHS) {
    for (const view of views) {
      const label = `${view.path} at ${width}px`;
      const page = await open(view.path, width);
      if (view.settled) await page.waitFor(view.settled, 20000, `${label} to settle`);
      else await sleep(350);
      await assertNoOverflow(page, label);
      await assertClean(page, label);
      await page.close();
    }
  }
});

test("the header keeps one row of links down to 961px on every page", async () => {
  for (const path of PAGES) {
    for (const width of [DESKTOP_NAV_MIN, 1024, 1440]) {
      const page = await open(path, width);
      const nav = await page.evaluate(`(() => {
        const header = document.querySelector("header.nav");
        const links = [...document.querySelectorAll("#nav-links a")].filter((a) => a.offsetParent !== null);
        const tops = new Set(links.map((a) => Math.round(a.getBoundingClientRect().top)));
        const install = document.querySelector(".nav-install").getBoundingClientRect();
        const last = links.at(-1).getBoundingClientRect();
        return {
          labels: links.map((a) => a.textContent.trim()),
          rows: tops.size,
          fits: header.scrollWidth <= header.clientWidth,
          gap: document.querySelector(".nav-actions").getBoundingClientRect().left - last.right,
          installRight: install.right,
          toggleShown: document.querySelector("#nav-toggle").offsetParent !== null,
        };
      })()`);
      const label = `${path} at ${width}px`;
      assert.deepEqual(nav.labels, ["Playground", "Sandbox", "Scenarios", "Docs", "Config", "Changelog"], label);
      assert.equal(nav.rows, 1, `${label}: links wrapped`);
      assert.equal(nav.fits, true, `${label}: header overflows`);
      assert.ok(nav.gap >= 0, `${label}: links overlap the actions by ${-nav.gap}px`);
      assert.ok(nav.installRight <= width, `${label}: Install button is cut off`);
      assert.equal(nav.toggleShown, false, `${label}: menu button shown`);
      await assertNoOverflow(page, label);
      await page.close();
    }
    // One pixel narrower, the links move into the menu.
    for (const width of [DESKTOP_NAV_MIN - 1, 320]) {
      const page = await open(path, width);
      const label = `${path} at ${width}px`;
      assert.equal(await page.evaluate("document.querySelector('#nav-toggle').offsetParent !== null"), true, `${label}: no menu button`);
      await page.click("#nav-toggle");
      await page.waitFor("document.querySelector('#nav-toggle').getAttribute('aria-expanded') === 'true'");
      const shown = await page.evaluate("[...document.querySelectorAll('#nav-links a')].filter((a) => a.offsetParent !== null).map((a) => a.textContent.trim())");
      assert.deepEqual(shown, ["Playground", "Sandbox", "Scenarios", "Docs", "Config", "Changelog", "GitHub"], label);
      await assertNoOverflow(page, label);
      await assertClean(page, label);
      await page.close();
    }
  }
});

test("home hero: live check, E0342 call chain, and identical fuel on every run", async () => {
  const page = await open("/");
  const out = (key) => page.evaluate(`document.querySelector('#hero-out').dataset.${key} || ''`);
  await page.waitFor("document.querySelector('#hero-out').dataset.state === 'ok'", 20000, "hero check");
  assert.match(await page.text("#hero-out"), /triage: may call tools\.post_reply, tools\.read_ticket/);

  await page.click("#hero-delete");
  await page.waitFor("document.querySelector('#hero-out').dataset.state === 'rejected'", 8000, "E0342");
  const rejected = await page.text("#hero-out");
  assert.match(rejected, /error\[E0342\]: function `triage` can reach disallowed host extern `tools\.delete_database`/);
  assert.match(rejected, /call chain: triage -> tidy_up -> tools\.delete_database/);
  assert.match(await page.text("#hero-status"), /E0342/);
  assert.ok(await page.evaluate("document.querySelectorAll('#hero-gutter .g-err').length") >= 3);
  assert.equal(await page.text("#hero-delete"), "Remove tools.delete_database()");

  await page.click("#hero-run");
  await page.waitFor("/refused before load/.test(document.querySelector('#hero-out-label').textContent)", 8000, "refused run");

  await page.click("#hero-delete");
  await page.waitFor("document.querySelector('#hero-out').dataset.state === 'ok'", 8000, "contract holds again");
  const fuels = [];
  for (let run = 1; run <= 3; run++) {
    await page.click("#hero-run");
    await page.waitFor(`document.querySelector('#hero-out').dataset.runs === '${run}' && document.querySelector('#hero-out').dataset.state === 'done'`, 8000, `run ${run}`);
    fuels.push([await out("fuel"), await out("mem")]);
  }
  assert.deepEqual(fuels, [["78", "561"], ["78", "561"], ["78", "561"]]);
  const ran = await page.text("#hero-out");
  assert.match(ran, /host tools\.read_ticket\("T-1042"\)/);
  assert.match(ran, /done "T-1042 urgent sent=true"/);
  assert.match(ran, /run #3: identical to run #1/);

  await page.click("#hero-reset");
  await page.waitFor("document.querySelector('#hero-out').dataset.state === 'ok'", 8000, "reset");
  await assertClean(page, "home hero");
  await page.close();
});

test("time travel: scrubbing and stepping move named locals forwards and back", async () => {
  const page = await open("/playground.html#time-travel");
  await page.waitFor(labSettled["time-travel"]);
  const snapshot = () => page.evaluate(`({
    step: Number(document.querySelector('#tt-range').value),
    last: Number(document.querySelector('#tt-range').max),
    state: document.querySelector('#tt-state').textContent.trim(),
    line: document.querySelector('#pg-gutter .g-cur')?.textContent.trim() || null,
    frames: [...document.querySelectorAll('#tt-frames strong')].map((el) => el.textContent),
    locals: Object.fromEntries([...document.querySelectorAll('#tt-locals .tt-local')].map((el) => [el.dataset.name, el.querySelector('dd').textContent])),
    calls: document.querySelectorAll('#tt-calls li:not(.tt-empty)').length,
    fuel: document.querySelector('#tt-fuel-text').textContent,
    result: document.querySelector('#tt-result').textContent,
  })`);
  const seek = async (step) => {
    await page.fill("#tt-range", step);
    await page.waitFor(`document.querySelector('#tt-pos').textContent.startsWith('step ${step} ')`, 5000, `seek to ${step}`);
    return snapshot();
  };
  const press = async (button) => {
    const before = await page.text("#tt-pos");
    await page.click(button);
    await page.waitFor(`document.querySelector('#tt-pos').textContent.trim() !== ${js(before)}`, 5000, `${button} to move`);
    return snapshot();
  };

  const opened = await snapshot();
  assert.equal(opened.last, 162);
  assert.equal(opened.state, "Paused at fuel 108");
  assert.deepEqual(opened.frames.map((label) => label.split(/\s+/)[0]), ["line_total", "main"]);
  assert.deepEqual(opened.locals, { sku: '"mouse-2"', qty: "3", cents: "5900", subtotal: "17700" });
  assert.equal(opened.line, "7");
  assert.equal(opened.calls, 2);

  // Scrub across the whole recording: every step answers, and the view tracks it.
  const seen = new Set();
  for (let step = 0; step <= opened.last; step += 9) seen.add(js((await seek(step)).locals));
  assert.ok(seen.size > 10, `locals took only ${seen.size} distinct shapes across the run`);

  const start = await seek(0);
  assert.equal(start.calls, 0);
  const end = await seek(opened.last);
  assert.equal(end.state, "Finished");
  assert.equal(end.calls, 3);
  assert.match(end.result, /^returned "total 72090 cents, priciest line: kb-75"$/);

  // Late in the run `total` holds two lines; rewinding takes it back to the first.
  const late = await seek(130);
  const early = await seek(60);
  assert.notEqual(late.locals.total, early.locals.total);
  assert.deepEqual(await seek(130), late, "seeking forward again reproduces the same stop");
  assert.deepEqual(await seek(60), early, "seeking back again reproduces the same stop");

  const back = await press("#tt-back");
  assert.equal(back.step, 59);
  const forward = await press("#tt-forward");
  assert.deepEqual(forward, early, "Step Back then Step Forward returns to the same stop");
  const nextLine = await press("#tt-next-line");
  assert.ok(nextLine.step > early.step);
  assert.notEqual(nextLine.line, early.line);
  const backLine = await press("#tt-back-line");
  assert.ok(backLine.step < nextLine.step);
  assert.notEqual(backLine.line, nextLine.line);

  // Editing a host reply re-records the run with the new price.
  await page.fill("#tt-replies", '{"host.price_cents": [100, 200, 300]}');
  await page.waitFor("document.querySelector('#tt-range').value !== '' && /^(Paused|Finished)/.test(document.querySelector('#tt-state').textContent) && document.querySelector('#tt-calls').textContent.includes('100')", 8000, "re-record with new replies");
  const edited = await seek(Number((await snapshot()).last));
  assert.match(edited.result, /^returned "total 1620 cents, priciest line: hub-usb4"$/);
  await assertClean(page, "time travel");
  await page.close();
});

test("time travel: a bug link reopens the same script at the same instruction", async () => {
  const page = await open("/playground.html#time-travel");
  await page.waitFor(labSettled["time-travel"]);
  await page.fill("#tt-args", '[["kb-75", "hub-usb4"], 5]');
  await page.waitFor("document.querySelector('#tt-calls-title').textContent.endsWith('of 2')", 8000, "re-record with new args");
  await page.fill("#tt-range", 77);
  await page.waitFor("document.querySelector('#tt-pos').textContent.startsWith('step 77 ')");
  const here = await page.evaluate(`({
    pos: document.querySelector('#tt-pos').textContent,
    state: document.querySelector('#tt-state').textContent.trim(),
    locals: document.querySelector('#tt-locals').textContent,
  })`);
  await page.click("#tt-share");
  const hash = await page.waitFor("location.hash.startsWith('#v1.') && location.hash");
  await page.close();

  const link = decodeShare(hash);
  assert.equal(link.v, 1);
  assert.equal(link.lab, "time-travel");
  assert.equal(link.export, "main");
  assert.equal(link.args, '[["kb-75", "hub-usb4"], 5]');
  assert.equal(link.source, PRESETS["time-travel"].source);
  assert.equal(`Paused at fuel ${link.at}`, here.state);

  const shared = await open(`/playground.html${hash}`);
  await shared.waitFor(`document.querySelector('#tt-pos').textContent === ${js(here.pos)}`, 10000, "shared link to reach its step");
  assert.equal(await shared.text("#tt-state"), here.state);
  assert.equal(await shared.evaluate("document.querySelector('#tt-locals').textContent"), here.locals);
  assert.equal(await shared.evaluate("document.querySelector('#tt-args').value"), link.args);
  assert.equal(await shared.evaluate("document.querySelector('#time-travel-tab').getAttribute('aria-selected')"), "true");
  await assertClean(shared, "shared bug link");
  await shared.close();
});

test("share links cannot inject markup or script", async () => {
  const payload = '"><img src=x onerror="window.__xss=1"><script>window.__xss=1</script>';
  const hostile = [
    `/playground.html${encodeShare({ lab: "time-travel", source: payload, export: payload, args: payload, replies: payload, fuel: payload, at: payload })}`,
    `/playground.html${encodeShare({ lab: payload })}`,
    `/sandbox.html${encodeShare({ kind: "sandbox", attack: payload, source: payload, fuel: payload, memory: payload, depth: payload, grants: [payload] })}`,
    "/playground.html#v1.%3Cimg%20src%3Dx%20onerror%3Dalert(1)%3E",
    "/sandbox.html#%3Cimg%20src%3Dx%20onerror%3Dalert(1)%3E",
  ];
  for (const path of hostile) {
    const page = await open(path);
    await sleep(900);
    const found = await page.evaluate(`({
      xss: window.__xss,
      injected: document.querySelectorAll('img[src="x"], script:not([src])').length,
      editor: document.querySelector('#pg-input, #sb-input').value,
    })`);
    assert.equal(found.xss, undefined, path);
    assert.equal(found.injected, 0, path);
    await assertClean(page, path);
    await page.close();
  }
  // The hostile source does arrive, as plain text in the editor, where it is only a compile error.
  const page = await open(hostile[2]);
  await page.waitFor(sandboxSettled(1));
  assert.equal(await page.evaluate("document.querySelector('#sb-input').value"), payload);
  assert.equal(await page.text("#sb-verdict"), "Rejected by the compiler");
  assert.equal(await page.evaluate("document.querySelector('#sb-fuel').value"), String(ATTACKS[0].limits.fuel));
  await page.close();
});

test("checkpoint: Worker A is terminated and a fresh Worker B finishes bit for bit", async () => {
  const page = await open("/playground.html#checkpoint");
  await page.waitFor(labSettled.checkpoint);
  // This check covers raw MRCK bytes; the sealed default has its own check below.
  await page.fill("#ck-format", "raw");
  const state = () => page.text("#ck-state");
  const enabled = (selector) => `!document.querySelector(${js(selector)}).disabled`;
  const workers = () => page.evaluate("window.__workers.map((w) => w.terminated)");
  const shared = (await workers()).length;

  await page.click("#ck-start");
  await page.waitFor(`document.querySelector('#ck-state').textContent.trim() === 'Worker A paused' && ${enabled("#ck-step")}`);
  assert.deepEqual((await workers()).slice(shared), [false], "Worker A is its own live Worker");

  // Step Worker A until it has answered one host call and waits on the second.
  for (let moves = 0; ; moves++) {
    assert.ok(moves < 80, "Worker A never reached its second host call");
    const calls = Number(await page.text("#ck-a-calls"));
    const waiting = (await page.text("#ck-a-state")) === "waiting on a host call";
    if (calls >= 1 && waiting) break;
    await page.click("#ck-step");
    await page.waitFor(enabled("#ck-step"), 5000, "step to finish");
  }
  const fuelAtFreeze = await page.text("#ck-a-fuel");

  await page.click("#ck-freeze");
  await page.waitFor("document.querySelector('#ck-state').textContent.trim() === 'Frozen: Worker A is gone'");
  assert.deepEqual((await workers()).slice(shared), [true], "worker.terminate() was called on Worker A");
  assert.equal(await page.text("#ck-a-state"), "terminated");
  const frozen = await page.evaluate(`({
    b64: document.querySelector('#ck-b64').value,
    bytes: document.querySelector('#ck-bytes').textContent,
    header: Object.fromEntries([...document.querySelectorAll('#ck-header > div')].map((row) => [row.querySelector('dt').textContent, row.querySelector('dd').textContent])),
  })`);
  const size = Buffer.from(frozen.b64, "base64").length;
  assert.ok(size > 88);
  assert.match(frozen.bytes, new RegExp(`^${size} bytes`));
  assert.equal(frozen.header["paused on"], "a deferred host call");
  assert.equal(frozen.header["declared length"], `${size} bytes`);
  assert.match(frozen.header["program SHA-256"], /^[0-9a-f]{64}$/);
  assert.ok(frozen.header["fuel used / limit"].startsWith(`${fuelAtFreeze} / `));

  const thaw = async () => {
    await page.click("#ck-thaw");
    await page.waitFor(`${enabled("#ck-thaw")} && document.querySelector('#ck-verify').childElementCount > 0`, 10000, "thaw to finish");
  };
  const flipTo = async (target) => {
    await page.fill("#ck-flip-target", target);
    await page.click("#ck-flip");
  };
  const rejection = () => page.text("#ck-reject");

  // Every header flip is refused with the validator's exact error, and nothing runs.
  const refusals = {
    hash: "invalid checkpoint: checkpoint belongs to a different program",
    magic: "invalid checkpoint: not an MRCK checkpoint",
    length: `invalid checkpoint: checkpoint declares ${size ^ 1} bytes but ${size} were supplied`,
    "fuel-limit": "invalid checkpoint: checkpoint fuel limit exceeds the allowed limit",
  };
  for (const [target, error] of Object.entries(refusals)) {
    await flipTo(target);
    assert.notEqual(await page.evaluate("document.querySelector('#ck-b64').value"), frozen.b64);
    await thaw();
    assert.equal(await state(), "Checkpoint rejected", target);
    assert.equal(await rejection(), error, target);
    assert.equal(await page.text("#ck-b-fuel"), "0", `${target}: nothing ran in Worker B`);
    await flipTo(target);
    assert.equal(await page.evaluate("document.querySelector('#ck-b64').value"), frozen.b64, "flipping back restores the bytes");
  }

  // A host that allows less fuel than the checkpoint was granted refuses it too.
  await page.click("#ck-low-ceiling");
  await thaw();
  assert.equal(await rejection(), refusals["fuel-limit"]);
  await page.click("#ck-low-ceiling");

  // The genuine bytes finish in a brand-new worker, identical to an uninterrupted run.
  const before = (await workers()).length;
  await thaw();
  assert.equal(await state(), "Handoff verified");
  assert.equal(await page.evaluate("document.querySelector('#ck-verify').dataset.identical"), "true");
  const rows = await page.evaluate("[...document.querySelectorAll('#ck-verify tbody tr')].map((tr) => [...tr.children].map((td) => td.textContent))");
  assert.deepEqual(rows.map((row) => row[0]), ["return value", "fuel_used", "mem_peak"]);
  for (const [name, thawed, uninterrupted] of rows) assert.equal(thawed, uninterrupted, name);
  assert.equal(rows[0][1], '"4 items, 28200 cents (kb-75=12900, mouse-2=5900, hub-usb4=7900, cable-c=1500)"');
  const all = await workers();
  assert.equal(all.length, before + 1, "the thaw spawned a new Worker B");
  assert.equal(all.at(-1), false);
  assert.equal(await page.text("#ck-b-state"), "finished");

  // A flip inside the counters is well formed: restore accepts it and the comparison catches it.
  await flipTo("fuel-used");
  await thaw();
  assert.equal(await state(), "Mismatch detected");
  assert.equal(await page.evaluate("document.querySelector('#ck-verify').dataset.identical"), "false");
  await assertClean(page, "checkpoint");
  await page.close();
});

test("sealed checkpoint: one flipped bit, a rotated key, or another workflow is rejected before restore", async () => {
  const page = await open("/playground.html#checkpoint");
  await page.waitFor(labSettled.checkpoint);
  const enabled = (selector) => `!document.querySelector(${js(selector)}).disabled`;
  const state = () => page.text("#ck-state");
  assert.equal(await page.evaluate("document.querySelector('#ck-format').value"), "sealed");

  await page.click("#ck-start");
  await page.waitFor(enabled("#ck-step"));
  for (let i = 0; i < 6; i++) {
    await page.click("#ck-step");
    await page.waitFor(enabled("#ck-step"));
  }
  await page.click("#ck-freeze");
  await page.waitFor(`${enabled("#ck-thaw")} && ${enabled("#ck-tamper")}`);
  const header = await page.evaluate("Object.fromEntries([...document.querySelectorAll('#ck-header > div')].map((row) => [row.querySelector('dt').textContent, row.querySelector('dd').textContent]))");
  assert.equal(header.magic, '"MRSE"');
  assert.equal(header["key ID"], "ops-2026-12");
  assert.equal(header["workflow ID"], "order-981");
  assert.match(header["HMAC-SHA256 tag"], /^[0-9a-f]{64}$/);
  const original = await page.evaluate("document.querySelector('#ck-b64').value");

  const thawDone = `${enabled("#ck-thaw")} && document.querySelector('#ck-verify').childElementCount > 0`;
  const reject = async (label) => {
    await page.waitFor(thawDone, 10000, `${label} to finish`);
    assert.equal(await state(), "Checkpoint rejected", label);
    assert.equal(await page.text("#ck-b-fuel"), "0", `${label}: nothing ran in Worker B`);
    return page.text("#ck-reject");
  };

  // The tamper test flips the fuel counter raw MRCK would accept, then thaws.
  await page.click("#ck-tamper");
  assert.equal(await reject("tamper test"),
    "rejected before restore: sealed checkpoint authentication failed (wrong key or tampered bytes)");
  assert.notEqual(await page.evaluate("document.querySelector('#ck-b64').value"), original);
  await page.click("#ck-flip");
  assert.equal(await page.evaluate("document.querySelector('#ck-b64').value"), original, "flipping back restores the bytes");

  await page.click("#ck-wrong-key");
  await page.click("#ck-thaw");
  assert.match(await reject("rotated key"), /authentication failed/);
  await page.click("#ck-wrong-key");

  await page.fill("#ck-workflow", "order-982");
  await page.click("#ck-thaw");
  assert.match(await reject("other workflow"), /workflow mismatch/);
  await page.fill("#ck-workflow", "order-981");

  await page.click("#ck-thaw");
  await page.waitFor("document.querySelector('#ck-verify').dataset.identical !== undefined", 10000, "the genuine thaw");
  assert.equal(await state(), "Handoff verified");
  assert.equal(await page.evaluate("document.querySelector('#ck-verify').dataset.identical"), "true");
  await assertClean(page, "sealed checkpoint");
  await page.close();
});

test("profiler: identical fuel on every profile, a clickable flame graph, and a one-click diff", async () => {
  const page = await open("/playground.html#profiler");
  await page.waitFor(labSettled.profiler, 15000, "the first profile");
  const fuel = () => page.text("#pf-fuel");
  const first = await fuel();
  assert.equal(first, "36,225");
  const cells = await page.evaluate("[...document.querySelectorAll('#pf-flame .pf-cell')].map((b) => b.dataset.name)");
  assert.ok(cells.includes("main") && cells.includes("count_tags"), cells.join(","));

  await page.click("#pf-run");
  await page.waitFor("document.querySelector('#pf-repeat').dataset.runs === '2'");
  assert.equal(await page.evaluate("document.querySelector('#pf-repeat').dataset.identical"), "true");
  assert.equal(await fuel(), first);

  await page.evaluate("document.querySelector('#pf-flame .pf-cell[data-name=\"count_tags\"]').click()");
  await page.waitFor("document.querySelector('#pf-crumb').textContent.includes('count_tags')");

  await page.click("#pf-diff-run");
  await page.waitFor("document.querySelector('#pf-diff').dataset.ok !== undefined", 15000, "the profile diff");
  const diff = await page.evaluate("({ ...document.querySelector('#pf-diff').dataset })");
  assert.deepEqual(diff, { fuelOld: "36225", fuelNew: "20853", memOld: "14016", memNew: "3440", ok: "true" });
  await assertClean(page, "profiler");
  await page.close();
});

test("v0.9 tour: each program runs, and its breaking edit shows the diagnostic", async () => {
  const page = await open("/playground.html#v09");
  await page.waitFor(labSettled.v09, 15000, "the first check");
  const expected = { contracts: ["E0342", "48"], impl: ["E0200", "141"], bytes: ["E0016", "1235"] };
  for (const [id, [code, fuel]] of Object.entries(expected)) {
    await page.click(`[data-tour="${id}"]`);
    await page.waitFor("document.querySelector('#tr-state').textContent.trim() === 'Ready'", 10000, `${id} check`);
    await page.click("#tr-run");
    await page.waitFor("document.querySelector('#tr-out').dataset.state === 'done'", 10000, `${id} run`);
    assert.equal(await page.evaluate("document.querySelector('#tr-out').dataset.fuel"), fuel, id);
    await page.click("#tr-break");
    await page.waitFor(`document.querySelector('#tr-summary').dataset.codes === ${js(code)}`, 10000, `${id} break`);
    await page.click("#tr-break");
    await page.waitFor("document.querySelector('#tr-state').textContent.trim() === 'Ready'", 10000, `${id} fixed`);
  }
  await assertClean(page, "v0.9 tour");
  await page.close();
});

test("scenarios: the AI agent pipeline generates, checks, tests, records, and replays in the browser", async () => {
  const page = await open("/scenarios.html#agents");
  await page.waitFor("document.querySelector('#sc-code-agents').textContent.includes('uses [')", 10000, "the agent script");
  await page.click('[data-run-scenario="agents"]');
  await page.waitFor("/uses contract held/.test(document.querySelector('#sc-stats-agents').textContent)", 15000, "the agent pipeline");
  const body = await page.text("#sc-body-agents");
  assert.match(body, /morrow interface from-mcp tools\.json/);
  assert.match(body, /error\[E0342\]: function `triage` can reach disallowed host extern `tools\.delete_database`/);
  assert.match(body, /triage: tools\.post_reply, tools\.read_ticket/);
  assert.match(body, /pass: same tool calls, same output/);
  assert.match(body, /mismatch: host call #1 to `tools\.post_reply` changed arguments/);
  await assertClean(page, "agent scenario");
  await page.close();
});

test("capabilities: adding host.net_fetch widens the live reach diff", async () => {
  const page = await open("/playground.html#capabilities");
  await page.waitFor(labSettled.capabilities);
  const widened = () => page.evaluate("document.querySelector('#cap-diff-badge').dataset.widened");
  assert.equal(await widened(), "false");
  assert.equal(await page.text("#cap-diff-badge"), "widened: false");

  await page.click("#cap-toggle");
  await page.waitFor("document.querySelector('#cap-diff-badge').dataset.widened === 'true'", 8000, "diff to widen");
  assert.equal(await page.text("#cap-diff-badge"), "widened: true");
  const diff = await page.evaluate("document.querySelector('#cap-diff').textContent");
  assert.match(diff, /^\+ label -> host\.net_fetch$/m);
  assert.match(diff, /capabilities widened: \d+ new edge\(s\), 0 signature change\(s\)/);
  assert.match(await page.evaluate("document.querySelector('#cap-exports').textContent"), /host\.net_fetch/);

  await page.click("#cap-toggle");
  await page.waitFor("document.querySelector('#cap-diff-badge').dataset.widened === 'false'", 8000, "diff to narrow");
  await assertClean(page, "capabilities");
  await page.close();
});

test("sandbox: all six attacks trap or are rejected with exact, repeatable counters", async () => {
  const page = await open("/sandbox.html");
  await page.waitFor(sandboxSettled(1), 20000);
  assert.deepEqual(await page.evaluate("[...document.querySelectorAll('[data-attack]')].map((b) => b.dataset.attack)"), ATTACKS.map((a) => a.id));
  assert.equal(await page.evaluate("document.querySelector('#sb-wasm-status strong').textContent"), "0", "host imports");

  for (const attack of ATTACKS) {
    const runs = await sandboxRuns(page);
    await page.click(`[data-attack="${attack.id}"]`);
    await page.waitFor(sandboxSettled(runs + 1), 20000, `${attack.id} to finish`);
    const results = await sandboxResults(page);
    const verdict = await page.text("#sb-verdict");
    const pipeline = await sandboxPipeline(page);
    assert.deepEqual(await sandboxMarkedLines(page),
      { gutter: ATTACK_LINES[attack.id], rows: ATTACK_LINES[attack.id].length }, `${attack.id}: marked lines`);
    assert.equal(await page.evaluate("document.querySelector('#sb-what').hidden"), false);
    assert.equal(await page.evaluate("document.querySelector('#sb-what').dataset.contained"), "true");
    assert.equal(await page.evaluate(`document.querySelector('[data-attack="${attack.id}"]').dataset.contained`), "true");
    assert.equal(await page.evaluate("document.querySelector('#sb-replay').disabled"), false);

    if (attack.id === "capability-escape") {
      // The audit stage is the wall here: it turns red and the VM stage is never reached.
      assert.deepEqual(pipeline.compile.slice(0, 2), ["passed", "Compiled"]);
      assert.deepEqual(pipeline.audit.slice(0, 2), ["blocked", "Blocked before load"]);
      assert.equal(pipeline.audit[2], "host.net_fetch withheldread_file undeclared0 instructions executed");
      assert.deepEqual(pipeline.vm, ["unreached", "Never started", "no VM was created"]);
      assert.equal(await page.text("#sb-stage .sb-shield-title"), "Blocked Before Load");
      assert.equal(await page.text("#sb-stage .sb-shield-zero"), "0 instructions ran");
      assert.deepEqual(await page.evaluate("[...document.querySelectorAll('#sb-stage .sb-edge')].map((li) => [li.dataset.status, li.classList.contains('is-waiting')])"),
        [["granted", false], ["withheld", false], ["undeclared", false], ["contract", false]]);
      assert.equal(await page.text("#sb-mem-text"), "0 B peak / 1.00 MiB");
      assert.equal(await page.text("#sb-depth-text"), "0 / 64 frames");
      assert.match(await page.text("#sb-what-text"), /^The script compiled, but its compiled program can reach host\.net_fetch \(withheld by this host\) and read_file/);
      assert.equal(verdict, "Rejected before load");
      assert.deepEqual(results, [{ export: null, state: "rejected", trap: null, fuel: 0, mem: null, repeat: null }]);
      assert.equal(await page.text("#sb-summary .pg-badge"), "0 instructions executed");
      const reasons = await page.evaluate("[...document.querySelectorAll('#sb-results .sb-facts li')].map((li) => li.textContent)");
      assert.deepEqual(reasons, [
        "main() may reach host.net_fetch, which this host withholds.",
        "main() may reach read_file, which is not part of the host interface.",
        "Contract check: plugin imports extern `read_file`, which the contract does not declare.",
      ]);
      const proof = await page.evaluate("[...document.querySelectorAll('#sb-proof .cap-pill')].map((pill) => pill.textContent)");
      assert.deepEqual(proof, ["host.log: granted", "host.net_fetch: withheld", "read_file: undeclared"]);
      assert.equal(await page.text("#sb-fuel-text"), "0 / 100,000 fuel");
      continue;
    }

    const want = ATTACK_COUNTERS[attack.id];
    assert.deepEqual(results, Object.entries(want).map(([name, counters]) => ({
      export: name, state: "trap", trap: counters.trap, fuel: counters.fuel, mem: counters.mem, repeat: "identical",
    })), attack.id);
    const traps = Object.values(want);
    assert.equal(verdict, traps.length === 1 ? `Trapped: ${traps[0].trap}` : `${traps.length} exports trapped`);
    assert.match(await page.text("#sb-summary"), /^Host unharmed/);
    assert.equal(await page.evaluate("location.hash"), `#${attack.id}`);

    // Both checks pass, then the bounded VM is the wall that stops the attack.
    assert.deepEqual(pipeline.compile.slice(0, 2), ["passed", "Compiled"]);
    assert.deepEqual(pipeline.audit.slice(0, 2), ["passed", "Reach approved"]);
    assert.deepEqual(pipeline.vm.slice(0, 2), ["blocked", verdict]);
    const last = traps.at(-1);
    assert.equal(await page.text("#sb-fuel-text"), `${last.fuel.toLocaleString("en-US")} / ${attack.limits.fuel.toLocaleString("en-US")} fuel`);
    assert.match(await page.text("#sb-mem-text"), new RegExp(`^${last.mem.toLocaleString("en-US")} B peak / `));
    assert.equal(await page.text("#sb-depth-text"), attack.id === "stack-overflow" ? "64 / 64 frames" : "1 / 64 frames");
    const hit = await page.evaluate("[...document.querySelectorAll('.sb-meter.hit')].map((meter) => meter.querySelector('.meter-head span').textContent)");
    assert.deepEqual(hit, { "infinite-loop": ["Fuel"], "memory-bomb": ["Peak memory"], "stack-overflow": ["Call depth"] }[attack.id] || [], `${attack.id}: meter at its limit`);
    assert.match(await page.text("#sb-what-text"), /matched exactly: same outcome, same fuel, same peak memory\.$/);
  }

  // Each attack has its own picture of the wall it hit.
  assert.equal(await page.text("#sb-progress"), "6 / 6 attacks contained");
  const view = async (id) => {
    const runs = await sandboxRuns(page);
    await page.click(`[data-attack="${id}"]`);
    await page.waitFor(sandboxSettled(runs + 1), 20000, `${id} to finish`);
  };
  await view("infinite-loop");
  assert.deepEqual(await page.evaluate("[document.querySelectorAll('#sb-stage .sb-tick').length, document.querySelectorAll('#sb-stage .sb-tick.on').length]"), [28, 28]);
  assert.match(await page.text("#sb-stage .sb-hit"), /^\u2715OutOfFuel on line 5: n \+= 1\. /);
  await view("memory-bomb");
  assert.deepEqual(await page.evaluate("[...document.querySelectorAll('#sb-stage .sb-block.on')].map((block) => block.title || block.textContent)"),
    ["+73,840 B, peak 73,840 B", "+73,728 B, peak 147,568 B", "+147,456 B, peak 295,024 B", "+294,912 B, peak 589,936 B", "refused"]);
  assert.match(await page.text("#sb-stage .sb-hit"), /more than the 458,640 B still free, so the VM refused it\.$/);
  assert.match(await page.text("#sb-stage .sb-freed"), /^\u2713Arena freed: 0 B live\./);
  assert.equal(await page.evaluate("document.querySelector('.sb-meter.refused .meter-head span').textContent"), "Peak memory");
  await view("stack-overflow");
  const tower = await page.evaluate("[...document.querySelectorAll('#sb-stage .sb-frame')].map((frame) => [frame.classList.contains('on'), frame.textContent])");
  assert.equal(tower.length, 64);
  assert.deepEqual(tower.slice(0, 5), [[true, "main"], [true, "ping"], [true, "pong"], [true, "ping"], [true, "pong"]]);
  assert.ok(tower.every(([on]) => on), "every slot up to the depth limit is filled");
  await view("number-poisoning");
  assert.deepEqual(await page.evaluate("[...document.querySelectorAll('#sb-stage .sb-guard')].map((row) => [row.dataset.export, row.dataset.state, row.querySelector('.sb-guard-why').textContent])"), [
    ["not_a_number", "trap", "line 4: zero / zero tripped the finite-float check. The VM reported: float result is not finite."],
    ["infinity", "trap", "line 10: big * 10.0 tripped the finite-float check. The VM reported: float result is not finite."],
    ["overflow", "trap", "line 16: max + 1 tripped the checked 64-bit integer math. The VM reported: integer overflow."],
  ]);
  await assertClean(page, "sandbox attacks");
  await page.close();
});

test("sandbox: the ceilings decide where each attack stops, and the page stays smooth", async (t) => {
  const page = await open("/sandbox.html#infinite-loop");
  await page.waitFor(sandboxSettled(1), 20000);
  const rerun = async () => {
    const runs = await sandboxRuns(page);
    await page.click("#sb-run");
    await page.waitFor(sandboxSettled(runs + 1), 30000, "run to finish");
    return sandboxResults(page);
  };

  await page.fill("#sb-fuel", 1234);
  assert.deepEqual((await rerun()).map((r) => [r.trap, r.fuel]), [["OutOfFuel", 1234]]);

  // About a second of VM work in the worker. A frozen main thread would show as one long frame.
  await page.fill("#sb-fuel", 50000000);
  assert.deepEqual((await rerun()).map((r) => [r.trap, r.fuel]), [["OutOfFuel", 50000000]]);
  const worst = Number.parseFloat(await page.text("#sb-fps-worst"));
  t.diagnostic(`worst main-thread frame during a 50,000,000-fuel run: ${worst} ms`);
  assert.ok(worst > 0 && worst < 250, `worst main-thread frame during the run was ${worst} ms`);
  assert.ok(Number(await page.text("#sb-fps-now")) >= 20, "frame meter is running");
  // A run this long is watched live through its meters, so it is not recorded or replayed.
  assert.match(await page.text("#sb-stage .sb-viz-foot"), /in 200 slices\. Runs above 500,000 fuel are shown live and not recorded\.$/);
  assert.equal(await page.text("#sb-fuel-text"), "50,000,000 / 50,000,000 fuel");

  await page.click('[data-attack="memory-bomb"]');
  await page.waitFor("location.hash === '#memory-bomb'");
  await page.fill("#sb-memory", 4096);
  const squeezed = await rerun();
  assert.equal(squeezed[0].trap, "OutOfMemory");
  assert.ok(squeezed[0].mem <= 4096 && squeezed[0].fuel < ATTACK_COUNTERS["memory-bomb"].main.fuel);

  await page.click('[data-attack="stack-overflow"]');
  await page.waitFor("location.hash === '#stack-overflow'");
  await page.fill("#sb-depth", 8);
  const shallow = await rerun();
  assert.equal(shallow[0].trap, "CallDepthExceeded");
  assert.match(await page.text("#sb-results .sb-facts"), /8 call frames of 8/);
  assert.equal(await page.text("#sb-depth-text"), "8 / 8 frames");
  assert.deepEqual(await page.evaluate("[...document.querySelectorAll('#sb-stage .sb-frame.on')].map((frame) => frame.textContent)"),
    ["main", "ping", "pong", "ping", "pong", "ping", "pong", "ping"]);

  // Granting the withheld capability still leaves the undeclared extern rejected.
  await page.click('[data-attack="capability-escape"]');
  await page.waitFor("location.hash === '#capability-escape'");
  await page.click('[data-grant="host.net_fetch"]');
  await rerun();
  assert.equal(await page.text("#sb-verdict"), "Rejected before load");
  assert.deepEqual(await page.evaluate("[...document.querySelectorAll('#sb-proof .cap-pill')].map((pill) => pill.textContent)"),
    ["host.log: granted", "host.net_fetch: granted", "read_file: undeclared"]);
  assert.equal((await sandboxPipeline(page)).audit[2], "read_file undeclared0 instructions executed");
  assert.deepEqual((await sandboxMarkedLines(page)).gutter, [4, 8]);
  await assertClean(page, "sandbox limits");
  await page.close();
});

test("sandbox: Visual mode replays the recorded telemetry slowly, and every number shown is real", async () => {
  // Record the same two attacks in Node, to compare the page's readouts sample for sample.
  const { call } = await loadRuntime();
  const granted = new Set(CAPABILITIES.filter((cap) => cap.granted).map((cap) => cap.name));
  const recorded = async (id) => {
    const attack = ATTACKS.find((entry) => entry.id === id);
    const vetted = await vet(call, attack.source, granted);
    return (await runVerified(call, vetted.handle, "main", { fuel: 100000, memory: 1048576, depth: 64, ...attack.limits })).telemetry;
  };
  const loop = await recorded("infinite-loop");
  const overflow = await recorded("stack-overflow");

  const page = await open("/sandbox.html#infinite-loop");
  await page.waitFor(sandboxSettled(1), 20000);
  assert.equal(await page.evaluate("document.querySelector('#sb-live').dataset.mode"), "visual");
  await page.evaluate(TAPE_PROBE);
  const start = async (selector) => {
    const runs = await sandboxRuns(page);
    await page.click(selector);
    return runs;
  };
  const finish = async (runs) => {
    await page.waitFor(sandboxSettled(runs + 1), 20000, "run to settle");
    return sandboxTape(page);
  };

  // The fuel readout steps through the 27 recorded slices and stops on the limit.
  let tape = await finish(await start("#sb-run"));
  assert.deepEqual(tape.playback, ["live", "playing", "settled"]);
  assert.ok(tape.replayMs >= 650 && tape.replayMs < 5000, `replay took ${tape.replayMs} ms`);
  // Each stage steps from pending through running to where the run really ended. The
  // first stage starts running in the same task that resets it.
  assert.deepEqual(tape.stages("compile").slice(-2), ["running", "passed"]);
  assert.deepEqual(tape.stages("audit").slice(-3), ["pending", "running", "passed"]);
  assert.deepEqual(tape.stages("vm").slice(-3), ["pending", "running", "blocked"]);
  const replayed = (numbers) => numbers.slice(numbers.lastIndexOf(0));
  assert.deepEqual(replayed(tape.numbers("fuel")), [0, ...loop.trace.map((sample) => sample.fuel), 50000]);
  assert.equal(loop.trace.length, 27);

  // The call depth readout shows the stack depth read from each real checkpoint.
  tape = await finish(await start('[data-attack="stack-overflow"]'));
  assert.deepEqual(tape.playback, ["live", "playing", "settled"]);
  const depths = overflow.trace.map((sample) => sample.depth);
  assert.ok(depths.length >= 20 && depths.at(-1) === 64);
  assert.deepEqual(replayed(tape.numbers("depth")), [0, ...depths.slice(0, -1), 64]);
  assert.deepEqual(replayed(tape.numbers("fuel")), [0, ...overflow.trace.map((sample) => sample.fuel), 381]);
  assert.match(await page.text("#sb-stage .sb-viz-foot"), /in 26 slices, recorded on the repeat run in finer slices\./);

  // Replay shows the same recording again without running the VM a second time.
  const runsBefore = await sandboxRuns(page);
  const plays = await page.evaluate("Number(document.querySelector('#sb-live').dataset.plays)");
  await page.click("#sb-replay");
  await page.waitFor("document.querySelector('#sb-live').dataset.playback === 'playing'", 5000, "replay to start");
  assert.equal(await page.text("#sb-verdict"), "Slow replay");
  assert.deepEqual((await sandboxMarkedLines(page)).gutter, [], "the marked line clears until the replay reaches the wall");
  assert.equal(await page.evaluate("document.querySelector('#sb-replay').disabled"), true);
  await page.waitFor(`Number(document.querySelector('#sb-live').dataset.plays) === ${plays + 1}`, 8000, "replay to settle");
  tape = await sandboxTape(page);
  assert.deepEqual(tape.playback, ["playing", "settled"]);
  assert.ok(tape.replayMs >= 650, `replay took ${tape.replayMs} ms`);
  assert.deepEqual(replayed(tape.numbers("depth")), [0, ...depths.slice(0, -1), 64]);
  assert.equal(await sandboxRuns(page), runsBefore, "a replay is not a new run");
  assert.equal(await page.text("#sb-verdict"), "Trapped: CallDepthExceeded");
  assert.deepEqual((await sandboxMarkedLines(page)).gutter, [3]);

  // Stop during a replay jumps to its end.
  let runs = await start("#sb-run");
  await page.waitFor("document.querySelector('#sb-live').dataset.playback === 'playing'", 5000, "replay to start");
  await page.click("#sb-stop");
  assert.equal(await page.evaluate("document.querySelector('#sb-live').dataset.playback"), "settled");
  await page.waitFor(sandboxSettled(runs + 1), 2000, "stopped replay to settle");
  assert.equal(await page.text("#sb-verdict"), "Trapped: CallDepthExceeded");
  await sandboxTape(page);

  // A click on another attack cancels the replay in flight and shows the new attack.
  runs = await start("#sb-run");
  await page.waitFor("document.querySelector('#sb-live').dataset.playback === 'playing'", 5000, "replay to start");
  await page.click('[data-attack="memory-bomb"]');
  tape = await finish(runs);
  assert.deepEqual(tape.playback, ["live", "playing", "live", "playing", "settled"]);
  assert.deepEqual((await sandboxResults(page)).map((r) => r.trap), ["OutOfMemory"]);
  assert.deepEqual((await sandboxPipeline(page)).vm.slice(0, 2), ["blocked", "Trapped: OutOfMemory"]);
  assert.equal(await page.text("#sb-fuel-text"), "24,712 / 100,000 fuel");
  assert.equal(await page.evaluate("document.querySelectorAll('#sb-stage .sb-viz-mem').length"), 1);

  // Instant shows the final state at once, with no replay.
  await page.click('.sb-speed-btn[data-mode="instant"]');
  assert.deepEqual(await page.evaluate("[...document.querySelectorAll('.sb-speed-btn')].map((b) => [b.dataset.mode, b.getAttribute('aria-pressed')])"),
    [["visual", "false"], ["instant", "true"]]);
  tape = await finish(await start("#sb-run"));
  assert.deepEqual(tape.playback, ["live", "settled"]);
  assert.equal(tape.replayMs, null);
  assert.deepEqual((await sandboxPipeline(page)).vm.slice(0, 2), ["blocked", "Trapped: OutOfMemory"]);
  assert.deepEqual((await sandboxMarkedLines(page)).gutter, [5]);

  // Switching to Instant in the middle of a replay finishes it.
  await page.click('.sb-speed-btn[data-mode="visual"]');
  runs = await start("#sb-run");
  await page.waitFor("document.querySelector('#sb-live').dataset.playback === 'playing'", 5000, "replay to start");
  await page.click('.sb-speed-btn[data-mode="instant"]');
  assert.equal(await page.evaluate("document.querySelector('#sb-live').dataset.playback"), "settled");
  await page.waitFor(sandboxSettled(runs + 1), 2000, "skipped replay to settle");

  // An edit clears the marked line, and Reset brings the attack and its mark back.
  assert.deepEqual((await sandboxMarkedLines(page)).gutter, [5]);
  await page.fill("#sb-input", "pub fn main() -> Int {\n    1\n}\n");
  assert.deepEqual(await sandboxMarkedLines(page), { gutter: [], rows: 0 });
  runs = await start("#sb-reset");
  await page.waitFor(sandboxSettled(runs + 1), 20000, "reset run to settle");
  assert.deepEqual((await sandboxMarkedLines(page)).gutter, [5]);
  // A script that finishes is not a contained attack: the last stage turns green.
  await page.fill("#sb-input", "pub fn main() -> Int {\n    40 + 2\n}\n");
  runs = await start("#sb-run");
  await page.waitFor(sandboxSettled(runs + 1), 20000, "tame run to settle");
  assert.deepEqual((await sandboxPipeline(page)).vm.slice(0, 2), ["passed", "Finished inside its limits"]);
  assert.equal(await page.evaluate("document.querySelector('#sb-what').dataset.contained"), "false");
  assert.match(await page.text("#sb-what-text"), /^main\(\) finished inside its limits and returned 42/);
  assert.deepEqual(await sandboxMarkedLines(page), { gutter: [], rows: 0 });
  // A compile error stops at the first stage, and the other two are never reached.
  await page.fill("#sb-input", "pub fn main() -> Int {\n    nope\n}\n");
  runs = await start("#sb-run");
  await page.waitFor(sandboxSettled(runs + 1), 20000, "broken run to settle");
  const broken = await sandboxPipeline(page);
  assert.deepEqual(broken.compile, ["blocked", "Rejected by the compiler", "1 error"]);
  assert.deepEqual([broken.audit[0], broken.vm[0]], ["unreached", "unreached"]);
  assert.deepEqual((await sandboxMarkedLines(page)).gutter, [2]);
  assert.equal(await page.text("#sb-fuel-text"), "0 / 100,000 fuel");
  await assertClean(page, "sandbox replay");
  await page.close();
});

test("sandbox: reduced motion starts in Instant mode and settles without a replay", async () => {
  const page = await open("/sandbox.html#stack-overflow", 1440, { "prefers-reduced-motion": "reduce" });
  await page.waitFor(sandboxSettled(1), 20000);
  assert.equal(await page.evaluate("document.querySelector('#sb-live').dataset.mode"), "instant");
  assert.equal(await page.evaluate("document.querySelector('.sb-speed-btn[data-mode=\"instant\"]').getAttribute('aria-pressed')"), "true");
  await page.evaluate(TAPE_PROBE);
  const runs = await sandboxRuns(page);
  await page.click("#sb-run");
  await page.waitFor(sandboxSettled(runs + 1), 20000);
  const tape = await sandboxTape(page);
  assert.deepEqual(tape.playback, ["live", "settled"]);
  assert.deepEqual((await sandboxPipeline(page)).vm.slice(0, 2), ["blocked", "Trapped: CallDepthExceeded"]);
  assert.equal(await page.text("#sb-depth-text"), "64 / 64 frames");
  assert.deepEqual((await sandboxMarkedLines(page)).gutter, [3]);
  // The stage and meters are in their final state, and nothing on them is animating.
  assert.equal(await page.evaluate("document.querySelectorAll('#sb-stage .sb-frame.on').length"), 64);
  assert.equal(await page.evaluate("document.querySelector('#sb-live').getAnimations({ subtree: true }).length"), 0);
  await assertClean(page, "sandbox with reduced motion");
  await page.close();
});

test("labs stay inside a 320px viewport while they are used", async () => {
  const enabled = (selector) => `!document.querySelector(${js(selector)}).disabled`;

  const handoff = await open("/playground.html#checkpoint", 320);
  await handoff.waitFor(labSettled.checkpoint);
  await handoff.click("#ck-start");
  await handoff.waitFor(enabled("#ck-step"));
  for (let i = 0; i < 6; i++) {
    await handoff.click("#ck-step");
    await handoff.waitFor(enabled("#ck-step"));
  }
  await handoff.click("#ck-freeze");
  await handoff.waitFor(enabled("#ck-thaw"));
  await assertNoOverflow(handoff, "checkpoint, frozen");
  await handoff.click("#ck-flip");
  await handoff.click("#ck-thaw");
  await handoff.waitFor("document.querySelector('#ck-reject') !== null");
  await assertNoOverflow(handoff, "checkpoint, rejected");
  await handoff.click("#ck-flip");
  await handoff.click("#ck-thaw");
  await handoff.waitFor("document.querySelector('#ck-verify').dataset.identical === 'true'");
  await assertNoOverflow(handoff, "checkpoint, verified");
  await assertClean(handoff, "checkpoint at 320px");
  await handoff.close();

  const debug = await open("/playground.html#time-travel", 320);
  await debug.waitFor(labSettled["time-travel"]);
  await debug.fill("#tt-range", 162);
  await debug.waitFor("document.querySelector('#tt-state').textContent.trim() === 'Finished'");
  await assertNoOverflow(debug, "time travel, finished");
  await debug.fill("#pg-input", "pub fn main() -> Int { nope }");
  await debug.waitFor("!document.querySelector('#tt-error').hidden", 8000, "compile error to show");
  await assertNoOverflow(debug, "time travel, compile error");
  await assertClean(debug, "time travel at 320px");
  await debug.close();

  const audit = await open("/playground.html#capabilities", 320);
  await audit.waitFor(labSettled.capabilities);
  await audit.click("#cap-toggle");
  await audit.waitFor("document.querySelector('#cap-diff-badge').dataset.widened === 'true'");
  await assertNoOverflow(audit, "capabilities, widened");
  await audit.close();

  const sandbox = await open("/sandbox.html", 320);
  await sandbox.waitFor(sandboxSettled(1), 20000);
  for (const attack of ATTACKS) {
    const runs = await sandboxRuns(sandbox);
    await sandbox.click(`[data-attack="${attack.id}"]`);
    await sandbox.waitFor("document.querySelector('#sb-live').dataset.playback === 'playing'", 20000, `${attack.id} to replay`);
    await assertNoOverflow(sandbox, `sandbox, ${attack.id}, mid-replay`);
    await sandbox.waitFor(sandboxSettled(runs + 1), 20000, `${attack.id} to finish`);
    await assertNoOverflow(sandbox, `sandbox, ${attack.id}`);
  }
  await assertClean(sandbox, "sandbox at 320px");
  await sandbox.close();
});

test("sandbox: a challenge link reopens the same script, limits, and grants", async () => {
  const source = "pub fn main() -> Int {\n    let mut n = 0\n    while n < 1000000 {\n        n += 1\n    }\n    n\n}\n";
  const page = await open("/sandbox.html#memory-bomb");
  await page.waitFor(sandboxSettled(1), 20000);
  await page.fill("#sb-input", source);
  await page.fill("#sb-fuel", 4321);
  await page.fill("#sb-depth", 12);
  await page.click('[data-grant="host.net_fetch"]');
  const runs = await sandboxRuns(page);
  await page.click("#sb-run");
  await page.waitFor(sandboxSettled(runs + 1));
  const mine = await sandboxResults(page);
  await page.click("#sb-share");
  const hash = await page.waitFor("location.hash.startsWith('#v1.') && location.hash");
  await page.close();

  assert.deepEqual(decodeShare(hash), {
    v: 1, kind: "sandbox", attack: "memory-bomb", source, fuel: 4321, memory: 1048576, depth: 12,
    grants: ["host.log", "host.net_fetch"],
  });

  const shared = await open(`/sandbox.html${hash}`);
  await shared.waitFor(sandboxSettled(1), 20000);
  assert.equal(await shared.evaluate("document.querySelector('#sb-input').value"), source);
  assert.deepEqual(await shared.evaluate("['#sb-fuel', '#sb-memory', '#sb-depth'].map((id) => document.querySelector(id).value)"), ["4321", "1048576", "12"]);
  assert.deepEqual(await shared.evaluate("[...document.querySelectorAll('[data-grant]')].map((box) => box.checked)"), [true, true]);
  assert.deepEqual(await sandboxResults(shared), mine);
  assert.deepEqual(mine.map((r) => [r.trap, r.fuel]), [["OutOfFuel", 4321]]);
  await assertClean(shared, "shared challenge");
  await shared.close();
});

test("sandbox: the watchdog replaces a worker that stops answering", async () => {
  const page = await open("/sandbox.html");
  await page.waitFor(sandboxSettled(1), 20000);
  const before = await page.evaluate("window.__workers.length");

  // Swallow every message to the current worker, as if the VM never came back.
  await page.evaluate("window.__workers.forEach((w) => { w.silent = true; })");
  const began = Date.now();
  await page.click("#sb-run");
  await page.waitFor("!document.querySelector('#sb-watchdog').hidden", 8000, "watchdog message");
  const waited = Date.now() - began;
  assert.ok(waited >= 2900 && waited < 6000, `watchdog fired after ${waited} ms`);

  assert.match(await page.text("#sb-watchdog"), /^Watchdog tripped\. The worker did not answer within 3 seconds/);
  assert.equal(await page.evaluate("document.querySelector('#sb-watchdog a').href"), "https://github.com/morrow-lang/morrow/issues");
  assert.equal(await page.text("#sb-verdict"), "Worker restarted");
  const workers = await page.evaluate("window.__workers.map((w) => w.terminated)");
  assert.equal(workers.length, before + 1, "a replacement worker was started");
  assert.equal(workers[before - 1], true, "the stuck worker was terminated");
  assert.equal(workers.at(-1), false);

  // The replacement works: the same attack runs to its trap again.
  await page.waitFor("!document.querySelector('#sb-run').disabled", 20000, "replacement worker to load");
  const runs = await sandboxRuns(page);
  await page.click("#sb-run");
  await page.waitFor(sandboxSettled(runs + 1));
  assert.deepEqual((await sandboxResults(page)).map((r) => [r.trap, r.fuel]), [["OutOfFuel", 50000]]);
  await page.close();
});
