(() => {
  "use strict";

  const REAL_SCENARIOS = [
    {
      id: "games",
      category: "Game",
      title: "Where can creatures spawn?",
      lead: "Three tile IDs land in different zones. Give the sanctuary a spawn budget and see which tile changes.",
      runLabel: "Run simulation",
      playgroundLink: "/#game",
      playgroundLabel: "Try Tiny World",
      edit: { label: "Allow two spawns", before: "spawn_budget: 0", after: "spawn_budget: 2" },
      mode: "call",
      exportName: "simulate_zone",
      args: [],
      source: `pub record TileReport {
    zone: String,
    hazard_level: Int,
    spawn_budget: Int,
}

fn classify_tile(tile_id: Int) -> TileReport {
    match tile_id {
        0x0000..=0x0FFF => TileReport(zone: "overworld", hazard_level: 1, spawn_budget: 4),
        0x1000..=0x1FFF => TileReport(zone: "dungeon", hazard_level: 3, spawn_budget: 12),
        0x2000..=0x2FFF => TileReport(zone: "sanctuary", hazard_level: 0, spawn_budget: 0),
        _ => TileReport(zone: "void", hazard_level: 5, spawn_budget: 1),
    }
}

pub fn simulate_zone() -> List<TileReport> {
    [0x0042, 0x1A0F, 0x2001].map(|id| classify_tile(id))
}
`,
    },
    {
      id: "plugins",
      category: "Editor",
      title: "Rank Git branch suggestions",
      lead: "The editor supplies branch names. Two tests check their order and the prefix filter. Lower the rank of main to see which test catches it.",
      runLabel: "Run tests",
      playgroundLink: "/playground.html#tour",
      playgroundLabel: "Try autocomplete",
      edit: { label: "Lower the rank of main", before: "{ 1000 }", after: "{ 0 }" },
      mode: "tests_and_audit",
      libs: {
        host: `pub record Context {
    words: List<String>,
    current: String,
    cwd: String,
}

pub record Candidate {
    value: String,
    weight: Int,
}

pub extern fn git_branches(cwd: String) -> List<String>
`,
      },
      source: `import host

pub fn complete(ctx: host.Context) -> List<host.Candidate> {
    let Some("git") = ctx.words.first() else { return [] }
    let pattern = ctx.current + "**"

    host.git_branches(ctx.cwd)
        .filter(|b| b.matches_glob(pattern))
        .map(|b| host.Candidate(
            value: b,
            weight: if b == "main" { 1000 } else { 100 - b.byte_len() },
        ))
        .sort_by_key(|c| -c.weight)
        .slice(0, 5)
}

test "default branch ranks first and filters by prefix" {
    mock host.git_branches = |_| ["feat/oauth", "main", "fix/ci", "feat/login"]
    let ctx = host.Context(words: ["git", "switch"], current: "", cwd: "/repo")
    let top = complete(ctx).map(|c| c.value)
    assert_eq(top, ["main", "fix/ci", "feat/oauth", "feat/login"])
}

test "prefix glob skips unrelated branches" {
    mock host.git_branches = |_| ["feat/oauth", "main", "fix/ci"]
    let ctx = host.Context(words: ["git", "switch"], current: "feat/", cwd: "/repo")
    assert_eq(complete(ctx).map(|c| c.value), ["feat/oauth"])
}
`,
    },
    {
      id: "agents",
      category: "AI assistant",
      title: "Keep urgent replies internal",
      lead: "An assistant can read tickets and post replies. Follow the tool calls, then see replay catch a change to the reply. The tools use simulated data.",
      runLabel: "Run and replay",
      playgroundLink: "/#tool",
      playgroundLabel: "Try the permission check",
      mode: "agent_pipeline",
    },
    {
      id: "saas",
      category: "Webhooks",
      title: "Which requests should retry?",
      lead: "Classify four HTTP responses. Try a later attempt and compare the wait times for a rate limit and a server error.",
      runLabel: "Classify responses",
      playgroundLink: "/docs.html#control-flow",
      playgroundLabel: "Learn about match",
      edit: { label: "Try attempt three", before: "classify_status(code, 2)", after: "classify_status(code, 3)" },
      mode: "call",
      exportName: "classify_batch",
      args: [],
      source: `pub record Decision {
    status: Int,
    action: String,
    retry_after_ms: Int,
}

fn classify_status(code: Int, attempt: Int) -> Decision {
    let action = match code {
        200..300 => "deliver_ok",
        429 => "rate_limit_backoff",
        400..500 => "dead_letter",
        500..=599 => "retry_backoff",
        _ => "reject_invalid",
    }
    let retry_after_ms = match action {
        "rate_limit_backoff" => 5000 * attempt,
        "retry_backoff" => 1000 * attempt,
        _ => 0,
    }
    Decision(status: code, action: action, retry_after_ms: retry_after_ms)
}

pub fn classify_batch() -> List<Decision> {
    [204, 404, 429, 503].map(|code| classify_status(code, 2))
}
`,
    },
    {
      id: "config",
      category: "Config",
      title: "Can this service receive traffic?",
      lead: "The script checks whether an address belongs to the allowed network. Move it outside the range and check ingress_allowed in the generated YAML.",
      runLabel: "Generate YAML",
      playgroundLink: "/config.html",
      playgroundLabel: "Open config studio",
      edit: { label: "Move outside the network", before: "10.24.8.14", after: "10.25.8.14" },
      mode: "config_eval",
      format: "yaml",
      source: `import std.duration
import std.net
import std.size

pub record Service {
    name: String,
    replicas: Int = 2,
    timeout_ms: Int,
    memory_bytes: Int,
    ingress_allowed: Bool,
}

pub fn main() -> Result<Service, String> {
    let vpc = net.parse_cidr("10.24.0.0/16")?
    let pod = net.parse_ip("10.24.8.14")?

    let base = Service(
        name: "billing-api",
        timeout_ms: duration.parse("15s")?,
        memory_bytes: size.parse("512MiB")?,
        ingress_allowed: net.contains(vpc, pod),
    )
    Ok(Service(..base, replicas: 4))
}
`,
    },
    {
      id: "polyglot",
      category: "Shared rules",
      title: "Use one rule across apps",
      lead: "A desktop client and a server can run the same pricing function. Change the seat count and compare the total and the fingerprint of the input.",
      runLabel: "Calculate total",
      playgroundLink: "/docs.html#embedding",
      playgroundLabel: "Choose a host language",
      edit: { label: "Use 50 seats", before: "\"seats\":25", after: "\"seats\":50" },
      mode: "call",
      exportName: "quote_order",
      args: [],
      source: `pub record Order {
    sku: String,
    seats: Int,
    unit_cents: Int,
}

pub record Quote {
    sku: String,
    discount_pct: Int,
    total_cents: Int,
    fingerprint: String,
}

fn discount_for(seats: Int) -> Result<Int, String> {
    match seats {
        1..10 => Ok(0),
        10..50 => Ok(15),
        50..=10000 => Ok(25),
        _ => Err("seat count out of range"),
    }
}

pub fn quote_order() -> Result<Quote, String> {
    let raw = r#"{"sku":"team-pro","seats":25,"unit_cents":1900}"#
    let parsed: Result<Order, String> = raw.parse_json()
    let order = parsed?
    let discount_pct = discount_for(order.seats)?

    let gross = order.seats * order.unit_cents
    let total_cents = gross - (gross * discount_pct) / 100
    let fingerprint = order.digest()
    Ok(Quote(
        sku: order.sku,
        discount_pct: discount_pct,
        total_cents: total_cents,
        fingerprint: fingerprint,
    ))
}
`,
    },
  ];

  if (typeof module !== "undefined" && module.exports) {
    module.exports = { REAL_SCENARIOS };
    return;
  }

  function escHtml(s) {
    return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
  }

  function highlightMorrow(code) {
    if (typeof window !== "undefined" && window.MorrowHighlight) {
      return window.MorrowHighlight.highlight(code, "morrow");
    }
    return escHtml(code);
  }

  // Lazy shared Web Worker talking to /wasm-worker.js
  let worker = null;
  let nextId = 1;
  const pending = new Map();
  let initPromise = null;

  function getWorker() {
    if (!worker) {
      worker = new Worker("/wasm-worker.js");
      worker.onmessage = (e) => {
        const msg = e.data || {};
        const waiter = pending.get(msg.id);
        if (waiter) {
          pending.delete(msg.id);
          waiter.resolve(msg);
        }
      };
      worker.onerror = (err) => {
        for (const [, waiter] of pending) {
          waiter.reject(new Error(err.message || "WASM worker error"));
        }
        pending.clear();
      };
    }
    return worker;
  }

  function rpc(op, payload = {}) {
    return new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      getWorker().postMessage({ id, op, payload });
    });
  }

  function ensureWasm() {
    if (!initPromise) {
      initPromise = rpc("init").then((res) => {
        if (!res.ok) throw new Error(res.error || "failed to initialize WASM");
        const pill = document.getElementById("sc-wasm-status");
        if (pill) {
          pill.innerHTML = `<span class="ws-pill ok"><span class="ws-dot"></span>Morrow ${escHtml(res.version)} · Running locally</span>`;
        }
        return res;
      });
    }
    return initPromise;
  }

  // The agent scenario lives in an ES module so Node checks can run the same steps.
  let agentModule = null;
  function loadAgentModule() {
    if (!agentModule) agentModule = import("/labs/agent-scenario.js");
    return agentModule;
  }

  async function runScenarioInWasm(sc) {
    await ensureWasm();
    if (sc.mode === "agent_pipeline") {
      const agent = await loadAgentModule();
      const out = await agent.runAgentScenario(rpc);
      const f = out.facts;
      return {
        stats: `uses contract held (${f.blockedCode}) | ${f.testsPassed} test passed | replay ${f.sameStatus}, edited script ${f.revisedStatus} | fuel=${f.fuel}`,
        body: out.text,
      };
    }
    const sources = { ...(sc.libs || {}), main: sc.source };

    if (sc.mode === "config_eval") {
      const res = await rpc("config_eval", {
        root: "main",
        sources,
        export: "main",
      });
      if (!res.ok) throw new Error(res.rendered || res.error || "config_eval failed");
      const fmt = sc.format || "yaml";
      const body = res[fmt] || res.yaml || res.json_pretty || "";
      return {
        stats: `SHA-256 · ${res.sha256}\n${res.fuel_used} instructions · ${res.mem_peak} B peak memory`,
        body,
      };
    }

    if (sc.mode === "tests_and_audit") {
      const comp = await rpc("compile", { root: "main", sources });
      if (!comp.ok) throw new Error(comp.rendered || comp.error || "compile failed");
      await rpc("drop", { handle: comp.handle });
      const mayCall = (comp.schema && comp.schema.exports || []).map((ex) => {
        const list = ex.may_call && ex.may_call.length ? ex.may_call.join(", ") : "pure";
        return `  ${ex.name}: ${list}`;
      }).join("\n");
      if (comp.handle) await rpc("drop", { handle: comp.handle });

      const tests = await rpc("run_tests", { root: "main", sources });
      if (!tests.ok) throw new Error(tests.rendered || tests.error || "run_tests failed");
      const total = (tests.passed || 0) + (tests.failed || 0);
      const lines = (tests.tests || []).map((t) => {
        const badge = t.ok ? "ok" : "FAIL";
        return `  test "${t.name}" ... ${badge} (${t.fuel_used} fuel, ${t.mem_peak} B)`;
      }).join("\n");
      return {
        failed: tests.failed > 0,
        stats: `${tests.passed}/${total} tests passed · ${comp.bytecode_bytes} B bytecode`,
        body: `Static capability audit (morrow reach):\n${mayCall}\n\nEmbedded tests (morrow test):\n${lines}`,
      };
    }

    const comp = await rpc("compile", { root: "main", sources });
    if (!comp.ok) throw new Error(comp.rendered || comp.error || "compile failed");
    const handle = comp.handle;
    try {
      const start = await rpc("start", {
        handle,
        export: sc.exportName,
        args_json: sc.args || [],
      });
      if (!start.ok) throw new Error(start.rendered || start.error || "start failed");
      let step = await rpc("step", { session: start.session, slice_fuel: 100000 });
      while (step.ok && step.state === "yielded") {
        step = await rpc("step", { session: start.session, slice_fuel: 100000 });
      }
      if (!step.ok || step.state !== "done") {
        throw new Error(step.rendered || step.error || `unexpected state: ${step.state}`);
      }
      const value = step.value_json;
      const records = Array.isArray(value) ? value : value.fields;
      const type = comp.schema.types.find(t => t.name === records[0].$record);
      const rows = records.map(record => Object.fromEntries(type.fields.map((field, i) => [field.name, record.fields[i]])));
      return {
        stats: `${step.fuel_used} instructions · ${step.mem_peak} B peak memory · ${comp.bytecode_bytes} B bytecode`,
        body: JSON.stringify(rows.length === 1 ? rows[0] : rows, null, 2),
        rows,
      };
    } finally {
      await rpc("drop", { handle });
    }
  }

  const nav = document.getElementById("sc-jump-pills");
  const root = document.getElementById("sc-list");
  const runAll = document.getElementById("sc-run-all");
  const summary = document.getElementById("sc-summary");

  nav.innerHTML = REAL_SCENARIOS.map((sc, i) => `
    <a href="#${sc.id}"><span>0${i + 1}</span>${escHtml(sc.category)}</a>
  `).join("");

  root.innerHTML = REAL_SCENARIOS.map((sc) => `
    <article id="${sc.id}" hidden>
      <div class="example-intro">
        <h2>${escHtml(sc.title)}</h2>
        <p>${escHtml(sc.lead)}</p>
      </div>
      <div class="example-panes">
        <div class="code-window">
          <div class="window-bar">
            <span class="pg-file">${sc.id}.mr</span>
            ${sc.edit ? `<button class="copy-btn" type="button" data-edit aria-pressed="false">${escHtml(sc.edit.label)}</button>` : ""}
          </div>
          <pre class="code-body" id="sc-code-${sc.id}" tabindex="0">${sc.source ? highlightMorrow(sc.source.trim()) : "Loading the script…"}</pre>
          ${sc.libs ? `<details class="pg-libs"><summary>Host interface</summary><pre class="code-body">${highlightMorrow(sc.libs.host.trim())}</pre></details>` : ""}
        </div>
        <div class="code-window">
          <div class="window-bar">
            <span class="pg-file">Result</span>
            <button class="btn btn-primary btn-sm" type="button" data-run-scenario="${sc.id}">${escHtml(sc.runLabel)} →</button>
          </div>
          <div class="example-output" id="sc-out-${sc.id}" role="status">
            <div class="example-body" id="sc-body-${sc.id}">Run the example to see its output here.</div>
            <div class="example-stats" id="sc-stats-${sc.id}"></div>
          </div>
        </div>
      </div>
      <a class="card-link" href="${sc.playgroundLink}">${escHtml(sc.playgroundLabel)} →</a>
    </article>
  `).join("");

  function selectExample() {
    const active = REAL_SCENARIOS.find(sc => "#" + sc.id === location.hash) || REAL_SCENARIOS[0];
    for (const sc of REAL_SCENARIOS) {
      document.getElementById(sc.id).hidden = sc !== active;
      const link = nav.querySelector(`[href="#${sc.id}"]`);
      if (sc === active) link.setAttribute("aria-current", "location");
      else link.removeAttribute("aria-current");
    }
  }
  // Update the shareable address without scrolling the example picker off screen.
  nav.addEventListener("click", event => {
    const link = event.target.closest("a");
    if (!link || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    event.preventDefault();
    if (location.hash !== link.hash) history.pushState(null, "", link.hash);
    selectExample();
  });
  window.addEventListener("hashchange", selectExample);
  selectExample();
  if (!location.hash) runSelection([REAL_SCENARIOS[0]]);

  // The tile names and budgets come from simulate_zone, including after an edit.
  function showTiles(body, rows) {
    body.replaceChildren();
    for (const tile of rows) {
      const row = document.createElement("div");
      row.className = "tile-row";
      const zone = document.createElement("strong");
      zone.textContent = tile.zone;
      const count = document.createElement("span");
      count.textContent = `${tile.spawn_budget} spawns`;
      const meter = document.createElement("meter");
      meter.max = Math.max(12, ...rows.map(r => r.spawn_budget));
      meter.value = tile.spawn_budget;
      meter.setAttribute("aria-label", `${tile.zone} spawn budget`);
      const level = document.createElement("small");
      level.textContent = `Hazard level ${tile.hazard_level}`;
      row.append(zone, count, level, meter);
      body.append(row);
    }
  }

  async function run(sc) {
    const article = document.getElementById(sc.id);
    const stats = document.getElementById("sc-stats-" + sc.id);
    const body = document.getElementById("sc-body-" + sc.id);
    const link = nav.querySelector(`[href="#${sc.id}"]`);
    const changed = article.querySelector('[data-edit][aria-pressed="true"]');
    const source = changed ? sc.source.replace(sc.edit.before, sc.edit.after) : sc.source;
    body.textContent = "Running…";
    stats.textContent = "";
    try {
      const out = await runScenarioInWasm({ ...sc, source });
      if (sc.id === "games") showTiles(body, out.rows);
      else body.textContent = out.body;
      stats.textContent = out.stats;
      link.dataset.result = out.failed ? "failed" : "passed";
    } catch (err) {
      stats.textContent = "Error";
      body.textContent = err.message || String(err);
      link.dataset.result = "failed";
    }
    return link.dataset.result === "passed";
  }

  async function runSelection(selection) {
    const buttons = [runAll, ...root.querySelectorAll("button")];
    buttons.forEach(btn => { btn.disabled = true; });
    summary.textContent = "";
    let passed = 0;
    try {
      for (const sc of selection) {
        if (await run(sc)) passed++;
      }
      if (selection.length > 1) summary.textContent = `${passed} of ${selection.length} passed`;
    } finally {
      buttons.forEach(btn => { btn.disabled = false; });
    }
  }

  for (const sc of REAL_SCENARIOS) {
    const article = document.getElementById(sc.id);
    article.querySelector("[data-run-scenario]").addEventListener("click", () => runSelection([sc]));
    const edit = article.querySelector("[data-edit]");
    if (!edit) continue;
    edit.addEventListener("click", () => {
      const changed = edit.getAttribute("aria-pressed") !== "true";
      edit.setAttribute("aria-pressed", String(changed));
      edit.textContent = changed ? "Undo change" : sc.edit.label;
      const pre = article.querySelector(".code-body");
      const source = changed ? sc.source.replace(sc.edit.before, sc.edit.after) : sc.source;
      const needle = changed ? sc.edit.after : sc.edit.before;
      pre.innerHTML = highlightMorrow(source.trim());
      const line = source.trim().split("\n").findIndex(row => row.includes(needle));
      pre.scrollTop = (line - 3) * parseFloat(getComputedStyle(pre).lineHeight);
      runSelection([sc]);
    });
  }
  runAll.addEventListener("click", () => runSelection(REAL_SCENARIOS));
  loadAgentModule().then(agent => {
    document.getElementById("sc-code-agents").innerHTML = highlightMorrow(agent.AGENT_SOURCE.trim());
  }).catch(() => { document.getElementById("sc-code-agents").textContent = "Could not load the agent script."; });
  ensureWasm().catch(() => { document.getElementById("sc-wasm-status").textContent = "Could not load Morrow."; });
})();
