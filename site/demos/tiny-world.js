// Home page demo 1, "Program a tiny world": a deterministic grid of foraging creatures.
//
// The page is the host. It owns the world (a seeded grid, food that regrows, creature
// energy) and asks one Morrow rule, `step_creature(view) -> Action`, what each creature
// does. One VM call per tick answers every creature at once. The host keeps a snapshot of
// the world at every tick boundary, so the scrubber can rewind to any earlier tick. Edit
// the rule there and the world forks: the old future stays as a ghost while the new one
// is computed, and the first tick where they differ is marked.
//
// The simulation is pure data with no DOM access, so Node checks run the same code.

import { $, put, tok } from "../labs/dom.js";
import { fmtInt } from "../labs/format.js";
import { renderedNodes } from "../labs/syntax.js";

export const TW_WORLD = `/// What one creature can see this tick. The host builds it from the world.
pub record View {
    id: Int,
    tick: Int,
    energy: Int,
    food_seen: Bool,
    food_dx: Int,
    food_dy: Int,
    crowd: Int,
}

/// One move per tick. Every tick costs one energy; food gives eight back.
pub enum Action {
    Stay,
    North,
    South,
    East,
    West,
}
`;

export const TW_RULE = `import world

/// Decide one creature's move. Pure: the same view always gives the same move.
pub fn step_creature(view: world.View) -> world.Action {
    if !view.food_seen {
        return wander(view)
    }
    if abs(view.food_dx) >= abs(view.food_dy) {
        if view.food_dx > 0 { world.Action::East } else { world.Action::West }
    } else {
        if view.food_dy > 0 { world.Action::South } else { world.Action::North }
    }
}

/// Nothing in sight: sweep a pattern that depends only on id and tick.
fn wander(view: world.View) -> world.Action {
    match (view.id + view.tick / 5) % 4 {
        0 => world.Action::North,
        1 => world.Action::East,
        2 => world.Action::South,
        _ => world.Action::West,
    }
}

fn abs(n: Int) -> Int {
    if n < 0 { -n } else { n }
}
`;

// The host's glue module: one call per tick for every living creature.
export const TW_SIM = `import rule
import world

pub fn tick(views: List<world.View>) -> List<world.Action> {
    views.map(|v| rule.step_creature(v))
}
`;

// "Try an edit": crowded creatures spread out instead of chasing the same food.
const EDIT_AT = `    if !view.food_seen {
        return wander(view)
    }
`;
const EDIT_LINES = `    if view.crowd >= 2 {
        return wander(view)
    }
`;

export function toggleCrowdEdit(source) {
  if (source.includes(EDIT_LINES)) return source.replace(EDIT_LINES, "");
  if (!source.includes(EDIT_AT)) return null;
  return source.replace(EDIT_AT, EDIT_AT + EDIT_LINES);
}

export const hasCrowdEdit = (source) => source.includes(EDIT_LINES);

export const tinySources = (rule) => ({ world: TW_WORLD, rule, sim: TW_SIM });
export const TW_ROOT = "sim";
export const TW_MODULE = "rule";

export const GRID_W = 24;
export const GRID_H = 14;
export const MAX_TICKS = 240;
export const DEFAULT_SEED = 7;
export const DEFAULT_CREATURES = 6;
const START_ENERGY = 16;
const MAX_ENERGY = 24;
const FOOD_ENERGY = 8;
const START_FOOD = 22;
const MAX_FOOD = 30;
const SIGHT = 6;
const LIMITS = { fuel: 200000, memory: 1048576, depth: 64 };
const MOVES = { Stay: [0, 0], North: [0, -1], South: [0, 1], East: [1, 0], West: [-1, 0] };

// xorshift32: the world's only source of randomness, seeded from the share link.
function nextRandom(world) {
  let x = world.rng >>> 0;
  x ^= x << 13;
  x >>>= 0;
  x ^= x >>> 17;
  x ^= x << 5;
  world.rng = x >>> 0;
  return world.rng;
}

const cellOf = (x, y) => y * GRID_W + x;

export function createWorld(seed = DEFAULT_SEED, count = DEFAULT_CREATURES) {
  const world = { tick: 0, rng: ((seed >>> 0) ^ 0x9e3779b9) >>> 0 || 1, creatures: [], food: [] };
  const taken = new Set();
  const freeCell = () => {
    for (;;) {
      const cell = nextRandom(world) % (GRID_W * GRID_H);
      if (!taken.has(cell)) {
        taken.add(cell);
        return cell;
      }
    }
  };
  for (let id = 0; id < count; id++) {
    const cell = freeCell();
    world.creatures.push({ id, x: cell % GRID_W, y: Math.floor(cell / GRID_W), energy: START_ENERGY, alive: true, eaten: 0 });
  }
  for (let i = 0; i < START_FOOD; i++) world.food.push(freeCell());
  world.food.sort((a, b) => a - b);
  return world;
}

export function cloneWorld(world) {
  return { tick: world.tick, rng: world.rng, creatures: world.creatures.map((c) => ({ ...c })), food: [...world.food] };
}

// The view each living creature gets, in id order.
export function viewsFor(world) {
  const alive = world.creatures.filter((c) => c.alive);
  return alive.map((c) => {
    let best = null;
    for (const cell of world.food) {
      const dx = (cell % GRID_W) - c.x;
      const dy = Math.floor(cell / GRID_W) - c.y;
      const d = Math.abs(dx) + Math.abs(dy);
      if (d <= SIGHT && (!best || d < best.d)) best = { d, dx, dy };
    }
    const crowd = alive.filter((o) => o !== c && Math.abs(o.x - c.x) + Math.abs(o.y - c.y) <= 2).length;
    return {
      id: c.id,
      tick: world.tick,
      energy: c.energy,
      food_seen: Boolean(best),
      food_dx: best ? best.dx : 0,
      food_dy: best ? best.dy : 0,
      crowd,
    };
  });
}

// Apply one action per living creature (in id order) and return the next world.
export function applyActions(world, actions) {
  const next = cloneWorld(world);
  const alive = next.creatures.filter((c) => c.alive);
  if (actions.length !== alive.length) throw new Error(`expected ${alive.length} actions, got ${actions.length}`);
  alive.forEach((c, i) => {
    const move = MOVES[actions[i]];
    if (!move) throw new Error(`unknown action ${actions[i]}`);
    c.x = Math.min(GRID_W - 1, Math.max(0, c.x + move[0]));
    c.y = Math.min(GRID_H - 1, Math.max(0, c.y + move[1]));
    c.energy -= 1;
    const at = next.food.indexOf(cellOf(c.x, c.y));
    if (at >= 0) {
      next.food.splice(at, 1);
      c.energy = Math.min(MAX_ENERGY, c.energy + FOOD_ENERGY);
      c.eaten += 1;
    }
    if (c.energy <= 0) c.alive = false;
  });
  // Food regrows on an empty cell, three tries per tick.
  for (let i = 0; i < 3 && next.food.length < MAX_FOOD; i++) {
    const cell = nextRandom(next) % (GRID_W * GRID_H);
    const occupied = next.food.includes(cell) || next.creatures.some((c) => c.alive && cellOf(c.x, c.y) === cell);
    if (!occupied) next.food.push(cell);
  }
  next.food.sort((a, b) => a - b);
  next.tick += 1;
  return next;
}

// FNV-1a over everything that matters, as 8 hex digits.
export function worldHash(world) {
  let h = 0x811c9dc5;
  const mix = (n) => {
    h ^= n & 0xffff;
    h = Math.imul(h, 0x01000193) >>> 0;
  };
  mix(world.tick);
  for (const c of world.creatures) [c.id, c.x, c.y, c.energy, c.alive ? 1 : 0, c.eaten].forEach(mix);
  for (const cell of world.food) mix(cell);
  return h.toString(16).padStart(8, "0");
}

export const totalEaten = (world) => world.creatures.reduce((n, c) => n + c.eaten, 0);
export const aliveCount = (world) => world.creatures.filter((c) => c.alive).length;

export async function compileRule(call, rule) {
  return call("compile", { root: TW_ROOT, sources: tinySources(rule) });
}

// Ask the compiled rule for every living creature's move this tick.
export async function decide(call, handle, world) {
  const views = viewsFor(world);
  if (!views.length) return { ok: true, actions: [], fuel: 0 };
  const started = await call("start", { handle, export: "tick", args_json: [views], ...LIMITS });
  if (!started.ok) return { ok: false, error: started.error || "could not start the rule" };
  const res = await call("step", { session: started.session, slice_fuel: LIMITS.fuel });
  if (!res.ok) return { ok: false, error: res.error || "the rule failed" };
  if (res.state !== "done") {
    if (res.state !== "trap") await call("cancel", { session: started.session });
    return { ok: false, error: res.state === "trap" ? `trap ${res.trap.trap}: ${res.trap.message}` : `the rule stopped in state ${res.state}` };
  }
  return { ok: true, actions: (res.value_json || []).map((v) => v.$variant), fuel: res.fuel_used };
}

// Run `ticks` more ticks from `world`. Returns every snapshot after the first.
export async function simulate(call, handle, world, ticks) {
  const snaps = [];
  let current = world;
  for (let i = 0; i < ticks; i++) {
    const decided = await decide(call, handle, current);
    if (!decided.ok) throw new Error(decided.error);
    current = applyActions(current, decided.actions);
    snaps.push(current);
  }
  return snaps;
}

// ---------------------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------------------

const STEP_MS = 140;

export function createTinyWorld(ctx) {
  const stage = $("#tw-stage");
  const canvas = $("#tw-canvas");
  const range = $("#tw-range");
  const tickText = $("#tw-tick");
  const statsEl = $("#tw-stats");
  const divergeEl = $("#tw-diverge");
  const playBtn = $("#tw-play");
  const stepBtn = $("#tw-step");
  const backBtn = $("#tw-back");
  const editBtn = $("#tw-edit");
  const reduceMotion = typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;

  let seed = DEFAULT_SEED;
  let creatures = DEFAULT_CREATURES;
  let handle = null;
  let timeline = [createWorld(seed, creatures)];
  let cursor = 0;
  let ghost = null; // { from, snaps }: the future the previous rule computed
  let playing = false;
  let timer = 0;
  let busy = false;
  let ruleError = null;
  let seq = 0;
  let moves = 0; // bumped by pause, so a tick computed before a pause never moves the cursor
  let autoplayed = false;

  const world = () => timeline[cursor];

  function colors() {
    const css = getComputedStyle(document.documentElement);
    const read = (name, fallback) => (css.getPropertyValue(name) || "").trim() || fallback;
    return {
      bg: read("--bg-code", "#0b101b"),
      grid: "rgba(228, 235, 243, 0.05)",
      food: read("--green", "#34d399"),
      creature: read("--amber", "#f2a046"),
      ghost: read("--rose", "#fb7185"),
      dead: read("--text-dim", "#66758c"),
      text: "#0b101b",
    };
  }

  function draw() {
    const rect = canvas.getBoundingClientRect();
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const width = Math.max(1, Math.round(rect.width * dpr));
    const height = Math.max(1, Math.round((rect.width * GRID_H / GRID_W) * dpr));
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
    const g = canvas.getContext("2d");
    if (!g) return;
    const c = colors();
    const cell = width / GRID_W;
    g.fillStyle = c.bg;
    g.fillRect(0, 0, width, height);
    g.strokeStyle = c.grid;
    g.lineWidth = 1;
    for (let x = 1; x < GRID_W; x++) {
      g.beginPath();
      g.moveTo(Math.round(x * cell) + 0.5, 0);
      g.lineTo(Math.round(x * cell) + 0.5, height);
      g.stroke();
    }
    for (let y = 1; y < GRID_H; y++) {
      g.beginPath();
      g.moveTo(0, Math.round(y * cell) + 0.5);
      g.lineTo(width, Math.round(y * cell) + 0.5);
      g.stroke();
    }
    const now = world();
    g.fillStyle = c.food;
    for (const f of now.food) {
      const fx = (f % GRID_W) * cell;
      const fy = Math.floor(f / GRID_W) * cell;
      const s = cell * 0.32;
      g.globalAlpha = 0.85;
      g.fillRect(fx + (cell - s) / 2, fy + (cell - s) / 2, s, s);
    }
    g.globalAlpha = 1;
    // Trails from the last few snapshots.
    for (let back = Math.min(6, cursor); back >= 1; back--) {
      const past = timeline[cursor - back];
      g.globalAlpha = 0.07 * (7 - back);
      g.fillStyle = c.creature;
      for (const cr of past.creatures) {
        if (!cr.alive) continue;
        g.beginPath();
        g.arc((cr.x + 0.5) * cell, (cr.y + 0.5) * cell, cell * 0.14, 0, Math.PI * 2);
        g.fill();
      }
    }
    g.globalAlpha = 1;
    // The previous rule's creatures at this tick, if the world forked before it.
    const shadow = ghost && cursor > ghost.from ? ghost.snaps[cursor - ghost.from] : null;
    if (shadow) {
      g.strokeStyle = c.ghost;
      g.setLineDash([cell * 0.12, cell * 0.1]);
      g.lineWidth = Math.max(1, cell * 0.06);
      for (const cr of shadow.creatures) {
        if (!cr.alive) continue;
        g.beginPath();
        g.arc((cr.x + 0.5) * cell, (cr.y + 0.5) * cell, cell * 0.36, 0, Math.PI * 2);
        g.stroke();
      }
      g.setLineDash([]);
    }
    for (const cr of now.creatures) {
      const cx = (cr.x + 0.5) * cell;
      const cy = (cr.y + 0.5) * cell;
      if (!cr.alive) {
        g.strokeStyle = c.dead;
        g.lineWidth = Math.max(1, cell * 0.07);
        const r = cell * 0.2;
        g.beginPath();
        g.moveTo(cx - r, cy - r);
        g.lineTo(cx + r, cy + r);
        g.moveTo(cx + r, cy - r);
        g.lineTo(cx - r, cy + r);
        g.stroke();
        continue;
      }
      g.fillStyle = c.creature;
      g.beginPath();
      g.arc(cx, cy, cell * 0.3, 0, Math.PI * 2);
      g.fill();
      g.strokeStyle = c.creature;
      g.lineWidth = Math.max(1, cell * 0.07);
      g.beginPath();
      g.arc(cx, cy, cell * 0.42, -Math.PI / 2, -Math.PI / 2 + (Math.PI * 2 * cr.energy) / MAX_ENERGY);
      g.stroke();
      if (cell >= 14) {
        g.fillStyle = c.text;
        g.font = `700 ${Math.round(cell * 0.34)}px ui-monospace, monospace`;
        g.textAlign = "center";
        g.textBaseline = "middle";
        g.fillText(String(cr.id), cx, cy + cell * 0.02);
      }
    }
  }

  // The first tick where the new future differs from the ghost, or null.
  function divergence() {
    if (!ghost) return null;
    const last = Math.min(timeline.length - 1, ghost.from + ghost.snaps.length - 1);
    for (let t = ghost.from + 1; t <= last; t++) {
      if (worldHash(timeline[t]) !== worldHash(ghost.snaps[t - ghost.from])) return t;
    }
    return null;
  }

  function render() {
    const now = world();
    range.max = String(timeline.length - 1);
    range.value = String(cursor);
    range.setAttribute("aria-valuetext", `tick ${cursor} of ${timeline.length - 1}`);
    tickText.textContent = `tick ${fmtInt(cursor)} / ${fmtInt(timeline.length - 1)}`;
    const hash = worldHash(now);
    stage.dataset.tick = String(cursor);
    stage.dataset.ticks = String(timeline.length - 1);
    stage.dataset.hash = hash;
    stage.dataset.seed = String(seed);
    put(statsEl,
      tok("dim", "alive "), String(aliveCount(now)), tok("dim", ` / ${now.creatures.length}`),
      tok("dim", "  ·  food eaten "), String(totalEaten(now)),
      tok("dim", "  ·  world "), tok("kw", hash));
    const at = divergence();
    if (ghost) {
      stage.dataset.forkTick = String(ghost.from);
      stage.dataset.divergedAt = at === null ? "" : String(at);
      const ghostNow = ghost.snaps[Math.min(cursor, ghost.from + ghost.snaps.length - 1) - ghost.from];
      put(divergeEl,
        tok("warn", `Forked at tick ${ghost.from}. `),
        at === null
          ? (timeline.length - 1 > ghost.from ? "Same future so far: the edit has not changed a single move yet." : "Press Play to compute the alternative future.")
          : ["The new future diverges at ", tok("kw", `tick ${at}`), ". Dashed rings show where the old rule had each creature."],
        ghostNow ? ["  ", tok("dim", `Old rule at this tick: ${aliveCount(ghostNow)} alive, ${totalEaten(ghostNow)} eaten.`)] : "");
      divergeEl.hidden = false;
    } else {
      delete stage.dataset.forkTick;
      delete stage.dataset.divergedAt;
      divergeEl.hidden = true;
    }
    playBtn.textContent = playing ? "Pause" : "Play";
    playBtn.setAttribute("aria-pressed", String(playing));
    backBtn.disabled = cursor === 0;
    stepBtn.disabled = !handle || ruleError !== null || cursor >= MAX_TICKS;
    playBtn.disabled = !handle || ruleError !== null;
    editBtn.textContent = hasCrowdEdit(ctx.source()) ? "Undo the edit" : "Try an edit: spread out when crowded";
    draw();
  }

  // Move one tick forward: through stored snapshots, or compute a new tick.
  async function advance() {
    if (busy || !handle || ruleError) return false;
    if (cursor < timeline.length - 1) {
      cursor++;
      render();
      return true;
    }
    if (cursor >= MAX_TICKS) return false;
    busy = true;
    const mine = seq;
    const move = moves;
    const decided = await decide(ctx.call, handle, world());
    busy = false;
    if (mine !== seq || move !== moves) return false;
    if (!decided.ok) {
      pause();
      ctx.report("Run in VM", "trap", tok("err", decided.error));
      return false;
    }
    timeline.push(applyActions(world(), decided.actions));
    cursor = timeline.length - 1;
    render();
    return true;
  }

  function pause() {
    playing = false;
    moves++;
    clearTimeout(timer);
    render();
  }

  function loop() {
    if (!playing) return;
    advance().then((moved) => {
      if (!playing) return;
      if (!moved && !busy) {
        pause();
        return;
      }
      timer = setTimeout(loop, STEP_MS);
    });
  }

  function play() {
    if (playing || !handle || ruleError) return;
    if (cursor >= MAX_TICKS) cursor = 0;
    playing = true;
    render();
    loop();
  }

  async function applyEdit() {
    const ok = await compile();
    if (ok) document.dispatchEvent(new Event("morrow:rule-change"));
    return ok;
  }

  // Compile the rule. On success, fork the world at the current tick.
  async function compile() {
    const mine = ++seq;
    const source = ctx.source();
    const built = await compileRule(ctx.call, source);
    if (mine !== seq) {
      if (built.ok) ctx.call("drop", { handle: built.handle });
      return false;
    }
    if (!built.ok) {
      ruleError = built;
      pause();
      ctx.markErrors((built.diagnostics || []).filter((d) => d.module === TW_MODULE).map((d) => d.line));
      ctx.report("morrow check rule.mr · rejected", "rejected",
        ...renderedNodes(built.rendered || built.error || "compile failed"),
        "\n", tok("dim", "The world keeps the last rule that compiled. Fix the rule to continue."));
      ctx.setStatus((built.diagnostics || [])[0] ? `${built.diagnostics[0].code}: rejected` : "Rejected", "err");
      render();
      return false;
    }
    ctx.markErrors([]);
    const first = handle === null;
    if (handle !== null) ctx.call("drop", { handle });
    handle = built.handle;
    ruleError = null;
    if (!first && cursor < timeline.length - 1) {
      ghost = { from: cursor, snaps: timeline.slice(cursor) };
      timeline = timeline.slice(0, cursor + 1);
    } else if (!first && ghost && cursor < ghost.from) {
      ghost = null;
    }
    ctx.setStatus("Rule compiled", "ok");
    ctx.report("morrow check rule.mr", "ok", tok("ok", "ok"),
      ": step_creature is pure. The page calls it once per tick for every creature.",
      "\n", tok("dim", first ? "Press Play, drag the tick scrubber back, then edit the rule." : `Forked at tick ${cursor}: the next ticks use the new rule.`));
    render();
    return true;
  }

  function resetWorld() {
    seq++;
    pause();
    busy = false;
    timeline = [createWorld(seed, creatures)];
    cursor = 0;
    ghost = null;
    render();
  }

  // Compute ticks up to `tick` (used by share links and tests).
  async function runTo(tick) {
    const target = Math.min(MAX_TICKS, Math.max(0, tick));
    while (timeline.length - 1 < target) {
      if (!(await advance())) break;
    }
    cursor = Math.min(target, timeline.length - 1);
    render();
  }

  range.addEventListener("input", () => {
    const want = Number(range.value); // read before pause() re-renders the scrubber
    pause();
    cursor = Math.min(timeline.length - 1, Math.max(0, want));
    render();
  });
  playBtn.addEventListener("click", () => {
    if (playing) return pause();
    play();
    if (playing) document.dispatchEvent(new Event("morrow:game-run"));
  });
  stepBtn.addEventListener("click", () => {
    pause();
    advance();
  });
  backBtn.addEventListener("click", () => {
    pause();
    cursor = Math.max(0, cursor - 1);
    render();
  });
  $("#tw-reset").addEventListener("click", () => {
    resetWorld();
  });
  $("#tw-seed").addEventListener("click", () => {
    seed = (Math.imul(seed, 1103515245) + 12345) >>> 0;
    resetWorld();
  });
  editBtn.addEventListener("click", () => {
    const next = toggleCrowdEdit(ctx.source());
    if (next === null) {
      ctx.flash("The rule no longer has the lines this edit hangs on. Reset it first.", "err");
      return;
    }
    pause();
    ctx.setSource(next);
    applyEdit().then((ok) => {
      if (ok && ghost) play();
    });
  });
  if (typeof ResizeObserver === "function") new ResizeObserver(() => draw()).observe(canvas);

  render();

  return {
    async ready(options = {}) {
      await compile();
      if (options.autoplay !== false && !autoplayed && !reduceMotion && ctx.isActive()) {
        autoplayed = true;
        play();
      }
    },
    enter() {
      render();
    },
    leave() {
      pause();
    },
    onSourceChange() {
      pause();
      applyEdit();
    },
    reset() {
      seed = DEFAULT_SEED;
      creatures = DEFAULT_CREATURES;
      resetWorld();
      compile();
    },
    shareState() {
      return { inputs: { creatures }, seed, tick: cursor };
    },
    async restore(link) {
      seed = link.seed || DEFAULT_SEED;
      const count = Number(link.inputs.creatures);
      creatures = Number.isSafeInteger(count) && count >= 1 && count <= 12 ? count : DEFAULT_CREATURES;
      autoplayed = true;
      resetWorld();
      if (await compile()) await runTo(link.tick);
    },
    runTo,
    pause,
  };
}
