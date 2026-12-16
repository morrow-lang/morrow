// Home page hero, "One language, three apps": the same Morrow syntax in a game, an editor
// plugin, and an AI tool. Every result comes from the real compiler and VM in WASM.
//
//   Game    The tiny world from tiny-world.js. Seed 7, six creatures, 100 ticks. The
//           "spread out" edit keeps 5 creatures alive instead of 2.
//   Editor  `complete(prefix)` filters four words with `starts_with`.
//   AI tool `draft(id)` may only call `read_ticket`. Adding `post_reply` fails with E0342.
//
// The functions above `startThreeApps` touch no DOM, so Node checks run the same code.

import { EDITOR_SOURCE } from "./complete.js";
import { $, $$, h, put, tok } from "../labs/dom.js";
import { plainToTagged } from "../labs/host-values.js";
import { highlightLine } from "../labs/syntax.js";
import {
  DEFAULT_SEED, GRID_H, GRID_W, TW_RULE, aliveCount, applyActions, compileRule, createWorld, decide, toggleCrowdEdit,
} from "./tiny-world.js";

export { EDITOR_SOURCE };

const LIMITS = { fuel: 20000, memory: 1048576, depth: 64 };

// ---------------------------------------------------------------------------------------
// Game
// ---------------------------------------------------------------------------------------

export const GAME_TICKS = 100;
export const GAME_SEED = DEFAULT_SEED;
export const GAME_EDITED = toggleCrowdEdit(TW_RULE);

// Run the rule from tick 0 and return every snapshot, tick 0 through GAME_TICKS.
export async function playGame(call, rule) {
  const built = await compileRule(call, rule);
  if (!built.ok) throw new Error(built.error || "the game rule did not compile");
  try {
    const timeline = [createWorld(GAME_SEED)];
    for (let i = 0; i < GAME_TICKS; i++) {
      const now = timeline[timeline.length - 1];
      const decided = await decide(call, built.handle, now);
      if (!decided.ok) throw new Error(decided.error);
      timeline.push(applyActions(now, decided.actions));
    }
    return timeline;
  } finally {
    await call("drop", { handle: built.handle });
  }
}

// The lines of step_creature the hero shows, with the edit's lines marked.
export function gameExcerpt(rule) {
  const lines = rule.split("\n");
  const start = lines.findIndex((l) => l.startsWith("pub fn step_creature"));
  const chase = lines.findIndex((l, i) => i > start && l.includes("abs(view.food_dx)"));
  const added = new Set();
  if (rule === GAME_EDITED) {
    const at = lines.findIndex((l) => l.includes("view.crowd >= 2"));
    [at, at + 1, at + 2].forEach((i) => added.add(i));
  }
  const out = [];
  for (let i = start; i < chase; i++) out.push({ text: lines[i], added: added.has(i) });
  out.push({ text: "    // otherwise step toward the nearest food", added: false });
  out.push({ text: "}", added: false });
  return out;
}

// ---------------------------------------------------------------------------------------
// Editor plugin
// ---------------------------------------------------------------------------------------

export async function compileCompleter(call) {
  const built = await call("compile", { root: "main", sources: { main: EDITOR_SOURCE } });
  if (!built.ok) throw new Error(built.error || "the completion plugin did not compile");
  return built.handle;
}

export async function complete(call, handle, prefix) {
  const started = await call("start", { handle, export: "complete", args_json: [prefix], ...LIMITS });
  if (!started.ok) throw new Error(started.error || "could not start complete");
  const res = await call("step", { session: started.session, slice_fuel: LIMITS.fuel });
  if (!res.ok || res.state !== "done") {
    if (res.ok && res.state !== "trap") await call("cancel", { session: started.session });
    throw new Error(res.error || `complete stopped in state ${res.state}`);
  }
  return res.value_json;
}

// ---------------------------------------------------------------------------------------
// AI tool
// ---------------------------------------------------------------------------------------

export const TOOL_SOURCE = `pub extern fn read_ticket(id: String) -> String
pub extern fn post_reply(body: String)

pub fn draft(id: String) -> String uses [read_ticket] {
    let subject = read_ticket(id)
    f"Thanks for asking about {subject}."
}
`;
const READ_LINE = "    let subject = read_ticket(id)\n";
export const POST_LINE = "    post_reply(subject)\n";
export const TOOL_TICKET = { id: "T-7", subject: "keyboard shortcuts" };

export const toggleToolPost = (source) => (source.includes(POST_LINE)
  ? source.replace(POST_LINE, "")
  : source.replace(READ_LINE, READ_LINE + POST_LINE));

// Compile the tool and, when it compiles, run draft("T-7") with the page as the host.
// Resolves { ok: false, diagnostic } or { ok: true, calls, value }.
export async function runTool(call, source) {
  const built = await call("compile", { root: "main", sources: { main: source } });
  if (!built.ok) {
    const diagnostic = (built.diagnostics || [])[0] || { code: "", message: built.error || "compile error" };
    return { ok: false, diagnostic };
  }
  try {
    const calls = [];
    const started = await call("start", {
      handle: built.handle, export: "draft", args_json: [TOOL_TICKET.id], defer_all: true, ...LIMITS,
    });
    if (!started.ok) throw new Error(started.error || "could not start draft");
    let res = await call("step", { session: started.session, slice_fuel: LIMITS.fuel });
    while (res.ok && res.state === "host_call") {
      if (res.extern_name !== "read_ticket") throw new Error(`unexpected host call ${res.extern_name}`);
      calls.push({ name: res.extern_name, args: res.args_json, reply: TOOL_TICKET.subject });
      const provided = await call("provide", {
        session: started.session, value_tagged: plainToTagged(TOOL_TICKET.subject, "String", built.schema),
      });
      if (!provided.ok || provided.state === "trap") throw new Error(provided.error || "the host reply was rejected");
      res = await call("step", { session: started.session, slice_fuel: LIMITS.fuel });
    }
    if (!res.ok || res.state !== "done") throw new Error(res.error || `draft stopped in state ${res.state}`);
    return { ok: true, calls, value: res.value_json };
  } finally {
    await call("drop", { handle: built.handle });
  }
}

// ---------------------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------------------

export const APP_KEYS = ["game", "editor", "tool"];
const STEP_MS = 120;
const HOLD_MS = 1600;

// One <span class="ln"> per line, so added and failing lines can be marked.
function codeLines(lines) {
  return lines.map(({ text, added, error }) => h("span", {
    class: ["ln", added ? "ln-add" : "", error ? "ln-bad" : ""].filter(Boolean).join(" "),
  }, ...highlightLine(text), "\n"));
}

const plainLines = (source) => source.trimEnd().split("\n").map((text) => ({ text }));

function createGame(root, setLive) {
  const panel = $("#game", root);
  const canvas = $("#game-canvas", root);
  const tickEl = $("#game-tick", root);
  const aliveEl = $("#game-alive", root);
  const change = $("#game-change", root);
  const play = $("#game-play", root);
  const note = $("#game-note", root);
  const codeEl = $("#game-code", root);
  const reduceMotion = typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;
  const timelines = {};
  let edited = false;
  let timeline = null;
  let pos = 0;
  let last = 0;
  let hold = 0;
  let frame = 0;
  let running = false;

  function showCode() {
    put(codeEl, ...codeLines(gameExcerpt(edited ? GAME_EDITED : TW_RULE)));
  }

  function lerp(a, b, t) { return a + (b - a) * t; }

  function draw() {
    if (!timeline || panel.hidden) return;
    const rect = canvas.getBoundingClientRect();
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const width = Math.max(1, Math.round(rect.width * dpr));
    const height = Math.max(1, Math.round(rect.width * (GRID_H / GRID_W) * dpr));
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
    const g = canvas.getContext("2d");
    if (!g) return;
    const cell = width / GRID_W;
    const i = Math.min(GAME_TICKS, Math.floor(pos));
    const t = i >= GAME_TICKS ? 0 : pos - i;
    const now = timeline[i];
    const next = timeline[Math.min(GAME_TICKS, i + 1)];

    // A dawn sky: deep blue above, a warm glow along the bottom edge.
    const sky = g.createLinearGradient(0, 0, 0, height);
    sky.addColorStop(0, "#0b1222");
    sky.addColorStop(0.72, "#121a2e");
    sky.addColorStop(1, "#2a1d2a");
    g.fillStyle = sky;
    g.fillRect(0, 0, width, height);
    const sun = g.createRadialGradient(width * 0.5, height * 1.08, 0, width * 0.5, height * 1.08, width * 0.55);
    sun.addColorStop(0, "rgba(255, 170, 90, 0.34)");
    sun.addColorStop(1, "rgba(255, 170, 90, 0)");
    g.fillStyle = sun;
    g.fillRect(0, 0, width, height);
    g.fillStyle = "rgba(228, 235, 243, 0.09)";
    for (let y = 0; y < GRID_H; y++) {
      for (let x = 0; x < GRID_W; x++) g.fillRect((x + 0.5) * cell - dpr / 2, (y + 0.5) * cell - dpr / 2, dpr, dpr);
    }

    // Food: small green seeds with a soft glow.
    g.save();
    g.shadowColor = "rgba(52, 211, 153, 0.8)";
    g.shadowBlur = cell * 0.5;
    g.fillStyle = "#4ee6b0";
    for (const f of now.food) {
      g.beginPath();
      g.arc((f % GRID_W + 0.5) * cell, (Math.floor(f / GRID_W) + 0.5) * cell, cell * 0.13, 0, Math.PI * 2);
      g.fill();
    }
    g.restore();

    // Trails through the last few ticks.
    g.lineCap = "round";
    g.lineJoin = "round";
    for (const cr of now.creatures) {
      if (!cr.alive) continue;
      g.beginPath();
      let started = false;
      for (let back = Math.min(8, i); back >= 0; back--) {
        const past = timeline[i - back].creatures[cr.id];
        const px = (past.x + 0.5) * cell;
        const py = (past.y + 0.5) * cell;
        if (started) g.lineTo(px, py); else g.moveTo(px, py);
        started = true;
      }
      const nx = next.creatures[cr.id];
      g.lineTo((lerp(cr.x, nx.x, t) + 0.5) * cell, (lerp(cr.y, nx.y, t) + 0.5) * cell);
      g.strokeStyle = "rgba(255, 186, 113, 0.22)";
      g.lineWidth = cell * 0.16;
      g.stroke();
    }

    for (const cr of now.creatures) {
      const nx = next.creatures[cr.id];
      const cx = (lerp(cr.x, nx.x, t) + 0.5) * cell;
      const cy = (lerp(cr.y, nx.y, t) + 0.5) * cell;
      if (!cr.alive) {
        g.strokeStyle = "rgba(152, 166, 187, 0.45)";
        g.lineWidth = Math.max(1, cell * 0.06);
        const r = cell * 0.16;
        g.beginPath();
        g.moveTo(cx - r, cy - r);
        g.lineTo(cx + r, cy + r);
        g.moveTo(cx + r, cy - r);
        g.lineTo(cx - r, cy + r);
        g.stroke();
        continue;
      }
      const fading = !nx.alive ? 1 - t : 1;
      g.save();
      g.globalAlpha = fading;
      g.shadowColor = "rgba(255, 170, 90, 0.9)";
      g.shadowBlur = cell * 0.8;
      const orb = g.createRadialGradient(cx - cell * 0.08, cy - cell * 0.1, cell * 0.02, cx, cy, cell * 0.32);
      orb.addColorStop(0, "#fff1d6");
      orb.addColorStop(0.45, "#ffbe78");
      orb.addColorStop(1, "#e8853a");
      g.fillStyle = orb;
      g.beginPath();
      g.arc(cx, cy, cell * 0.3, 0, Math.PI * 2);
      g.fill();
      g.restore();
      // Energy ring.
      g.globalAlpha = fading * 0.8;
      g.strokeStyle = "#ffd3a1";
      g.lineWidth = Math.max(1, cell * 0.05);
      g.beginPath();
      g.arc(cx, cy, cell * 0.44, -Math.PI / 2, -Math.PI / 2 + (Math.PI * 2 * Math.max(0, cr.energy)) / 24);
      g.stroke();
      g.globalAlpha = 1;
    }
  }

  function status() {
    const i = Math.min(GAME_TICKS, Math.floor(pos));
    const now = timeline[i];
    tickEl.textContent = `tick ${i}`;
    aliveEl.textContent = `${aliveCount(now)} of ${now.creatures.length} alive`;
    panel.dataset.tick = String(i);
  }

  function stop() {
    running = false;
    cancelAnimationFrame(frame);
    play.textContent = pos >= GAME_TICKS ? "↺ Replay" : "▶ Play";
    play.setAttribute("aria-label", pos >= GAME_TICKS ? "Replay from tick 0" : "Play");
  }

  function loopFrame(time) {
    if (!running) return;
    const dt = Math.min(100, time - (last || time));
    last = time;
    if (pos >= GAME_TICKS) {
      hold += dt;
      if (hold >= HOLD_MS) { stop(); return; }
    } else {
      pos = Math.min(GAME_TICKS, pos + dt / STEP_MS);
    }
    draw();
    status();
    frame = requestAnimationFrame(loopFrame);
  }

  function start() {
    if (!timeline || panel.hidden || running) return;
    if (pos >= GAME_TICKS) pos = 0;
    running = true;
    hold = 0;
    last = 0;
    play.textContent = "❚❚ Pause";
    play.setAttribute("aria-label", "Pause");
    frame = requestAnimationFrame(loopFrame);
  }

  function summary() {
    const before = timelines.false && aliveCount(timelines.false[GAME_TICKS]);
    const after = timelines.true && aliveCount(timelines.true[GAME_TICKS]);
    if (!edited) {
      put(note, "At tick 100, ", h("strong", null, `${before} creatures`), " are still alive. Add one rule and run it again.");
    } else {
      put(note, "Same seed, new rule: ", h("strong", null, `${after} alive`), ` at tick 100 instead of ${before}.`);
    }
  }

  async function use(nextEdited, autoplay) {
    stop();
    change.disabled = true;
    edited = nextEdited;
    showCode();
    change.setAttribute("aria-pressed", String(edited));
    change.textContent = edited ? "− Remove the crowd rule" : "+ Spread out when crowded";
    panel.dataset.edit = edited ? "on" : "off";
    if (!timelines[edited]) timelines[edited] = await playGame(ctx.call, edited ? GAME_EDITED : TW_RULE);
    timeline = timelines[edited];
    panel.dataset.alive = String(aliveCount(timeline[GAME_TICKS]));
    pos = autoplay && !reduceMotion ? 0 : GAME_TICKS;
    summary();
    draw();
    status();
    change.disabled = false;
    play.disabled = false;
    if (autoplay && !reduceMotion && !panel.hidden) start(); else stop();
  }

  const ctx = { call: null };
  change.addEventListener("click", () => use(!edited, true).then(() => {
    document.dispatchEvent(new Event("morrow:rule-change"));
  }).catch(fail));
  play.addEventListener("click", () => {
    if (running) return stop();
    start();
    if (running) document.dispatchEvent(new Event("morrow:game-run"));
  });
  window.addEventListener("resize", () => draw());
  showCode();

  function fail() {
    stop();
    put(note, "The game could not run here. Try the tiny world in the workbench below.");
    setLive("WASM error", "err");
  }

  return {
    async ready(call) {
      ctx.call = call;
      await use(false, true);
    },
    enter: draw,
    leave: stop,
    fail,
  };
}

function createEditor(root) {
  const input = $("#editor-prefix", root);
  const list = $("#editor-list", root);
  const note = $("#editor-note", root);
  const panel = $("#editor", root);
  put($("#editor-code", root), ...codeLines(plainLines(EDITOR_SOURCE)));
  let handle = null;
  let call = null;
  let seq = 0;

  async function update() {
    if (!handle) return;
    const mine = ++seq;
    const prefix = input.value;
    let words;
    try {
      words = await complete(call, handle, prefix);
    } catch {
      if (mine !== seq) return;
      put(list);
      delete panel.dataset.words;
      put(note, "Completion failed. Try another prefix or reload the page.");
      return;
    }
    if (mine !== seq) return;
    put(list, ...words.map((w, i) => h("li", { role: "option", "aria-selected": String(i === 0) },
      h("span", { class: "ed-kind" }, "fn"), h("span", null, h("strong", null, w.slice(0, prefix.length)), w.slice(prefix.length)))));
    if (!words.length) put(list, h("li", { class: "ed-empty" }, "No matches"));
    panel.dataset.words = words.join(",");
    put(note, h("code", null, `complete(${JSON.stringify(prefix)})`), ` returned ${words.length} word${words.length === 1 ? "" : "s"}.`);
    $$("[data-prefix]", root).forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.prefix === prefix)));
  }

  input.addEventListener("input", update);
  $$("[data-prefix]", root).forEach((button) => button.addEventListener("click", () => {
    input.value = button.dataset.prefix;
    update();
  }));

  return {
    async ready(nextCall) {
      call = nextCall;
      handle = await compileCompleter(call);
      input.disabled = false;
      await update();
    },
  };
}

function createTool(root) {
  const panel = $("#tool", root);
  const out = $("#tool-out", root);
  const codeEl = $("#tool-code", root);
  const change = $("#tool-change", root);
  const note = $("#tool-note", root);
  let source = TOOL_SOURCE;
  let call = null;

  function showCode(errorLine) {
    put(codeEl, ...codeLines(source.trimEnd().split("\n").map((text, i) => ({
      text, added: text === POST_LINE.trimEnd(), error: i + 1 === errorLine,
    }))));
  }

  async function update() {
    change.disabled = true;
    const added = source.includes(POST_LINE);
    change.setAttribute("aria-pressed", String(added));
    change.textContent = added ? "− Remove post_reply(subject)" : "+ Add post_reply(subject)";
    const result = await runTool(call, source);
    if (result.ok) {
      showCode(0);
      panel.dataset.code = "ok";
      put(out,
        h("div", { class: "tl-row" }, tok("dim", "tool calls "), h("code", null, `draft("${TOOL_TICKET.id}")`)),
        ...result.calls.map((c) => h("div", { class: "tl-row tl-call" },
          tok("ok", "✓ "), h("code", null, `${c.name}("${c.args[0]}")`), tok("dim", " → "), h("code", null, `"${c.reply}"`))),
        h("div", { class: "tl-reply" }, `“${result.value}”`));
      put(note, "The host answered ", h("code", null, "read_ticket"), ". The draft can read, but it cannot post.");
    } else {
      const d = result.diagnostic;
      const bad = (d.labels || []).find((l) => /disallowed/.test(l.message || ""));
      showCode(bad ? bad.line : 0);
      panel.dataset.code = d.code || "error";
      const chain = (d.notes || []).find((n) => n.startsWith("call chain"));
      put(out,
        h("div", { class: "tl-err" }, tok("err", `error[${d.code}]`), " ", d.message),
        chain ? h("div", { class: "tl-row" }, tok("dim", chain)) : "",
        d.hint ? h("div", { class: "tl-row" }, tok("dim", `help: ${d.hint}`)) : "",
        h("div", { class: "tl-row tl-blocked" }, "Nothing ran. No reply was posted."));
      put(note, "The compiler follows every call, through helpers too, before any code runs.");
    }
    change.disabled = false;
  }

  showCode(0);
  change.addEventListener("click", () => {
    source = toggleToolPost(source);
    update().catch(() => {
      showCode(0);
      panel.dataset.code = "error";
      put(out, "Could not run the tool. Try again or reload the page.");
      put(note);
      change.disabled = false;
    });
  });

  return {
    async ready(nextCall) {
      call = nextCall;
      await update();
    },
  };
}

// Wire the hero to a ready WASM worker. `call(op, payload)` is the worker RPC.
export function createThreeApps() {
  const root = $("#apps");
  if (!root) return null;
  const live = $("#apps-live", root);
  const setLive = (text, kind) => {
    live.textContent = text;
    live.dataset.kind = kind || "";
  };
  const game = createGame(root, setLive);
  const editor = createEditor(root);
  const tool = createTool(root);
  const tabs = $$("[role=tab]", root);
  let active = "game";

  function select(key, fromLink) {
    if (!APP_KEYS.includes(key)) return;
    if (key !== "game") game.leave();
    active = key;
    root.dataset.app = key;
    for (const tab of tabs) {
      const on = tab.dataset.app === key;
      tab.setAttribute("aria-selected", String(on));
      tab.tabIndex = on ? 0 : -1;
    }
    $$("[role=tabpanel]", root).forEach((p) => { p.hidden = p.id !== key; });
    if (key === "game") game.enter();
    // The panel is the link target, so this lands where the browser's own jump does.
    if (fromLink) $(`#${key}`, root).scrollIntoView({ block: "start" });
  }

  tabs.forEach((tab, i) => {
    tab.addEventListener("click", () => {
      select(tab.dataset.app, false);
      history.replaceState(null, "", `#${tab.dataset.app}`);
    });
    tab.addEventListener("keydown", (event) => {
      const move = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
      if (!move) return;
      event.preventDefault();
      const next = tabs[(i + move + tabs.length) % tabs.length];
      next.click();
      next.focus();
    });
  });

  const route = () => {
    const key = location.hash.slice(1);
    if (APP_KEYS.includes(key)) select(key, true);
  };
  route();
  window.addEventListener("hashchange", route);
  setLive("Loading WASM", "warn");

  return {
    async start(call) {
      try {
        await Promise.all([game.ready(call), editor.ready(call), tool.ready(call)]);
        setLive("Live in WASM", "ok");
        root.dataset.ready = "true";
      } catch {
        game.fail();
      }
    },
    unavailable() {
      setLive("WASM unavailable", "err");
      game.fail();
    },
    get active() { return active; },
  };
}
