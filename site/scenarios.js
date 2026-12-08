(() => {
  "use strict";

  const REAL_SCENARIOS = [
    {
      id: "plugins",
      category: "CLI & Editor Plugins",
      tagClass: "tag-amber",
      title: "Keystroke-speed plugins you can cancel mid-frame",
      lead: "Interactive tools like shells, editors, and IDEs need user scripts that start instantly, stay within a microsecond budget, and stop the instant the user types another character.",
      metrics: [
        { val: "17.77 us", label: "cold plugin call (beats Lua 5.5)" },
        { val: "12.15 us", label: "p95 latency (zero GC pauses)" },
        { val: "255 KiB", label: "stripped VM-only binary delta" },
      ],
      alternatives: {
        title: "Where Lua, Rhai, and Wasmtime break down",
        points: [
          "Lua needs manual C count hooks and custom allocators to enforce limits, and tracing GC cycles push p95 tail latency above Morrow (12.69 us vs 12.15 us).",
          "Rhai takes 186 us on a cold call (10.5x slower) and adds 1,585 KiB to the binary, with abort-only cancellation.",
          "Wasmtime adds megabytes of runtime overhead and forces plugin authors to install a full guest compiler toolchain.",
        ],
      },
      morrowWins: {
        title: "What Morrow guarantees",
        points: [
          "Vm::new() starts in 0.02 us and a cold load + link + call finishes in 17.77 us, beating Lua 5.5 (21.38 us) and LuaJIT (37.68 us).",
          "200-fuel resumable slices let every keystroke pause or cancel a run mid-flight for just 0.53 us of overhead.",
          "Embedded test blocks with host mocks let plugin authors test completions without compiling or running the host binary.",
        ],
      },
      playgroundLink: "/playground.html#stepper",
      runLabel: "Run plugin tests + capability audit in WASM",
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
      id: "saas",
      category: "Multi-Tenant SaaS & Webhooks",
      tagClass: "tag-cyan",
      title: "Per-request customer rules without containers or V8 bloat",
      lead: "Webhook routers, fraud filters, and billing workflows execute untrusted tenant logic thousands of times per second. You need isolation without container cold starts or gigabytes of RAM.",
      metrics: [
        { val: "0.02 us", label: "fresh sandbox per HTTP request" },
        { val: "100%", label: "hard fuel and memory caps always on" },
        { val: "1 JSON", label: "replay trace per support ticket" },
      ],
      alternatives: {
        title: "Where containers, V8 isolates, and Python break down",
        points: [
          "MicroVMs and containers cost tens of milliseconds per cold start and add heavy orchestration to every webhook hop.",
          "V8 isolates consume megabytes per tenant and require careful cleanup to prevent clock, Intl, or heap side channels.",
          "Python and Ruby eval sandboxes cannot bound CPU instructions or logical memory reliably inside a host process.",
        ],
      },
      morrowWins: {
        title: "What Morrow guarantees",
        points: [
          "Every request gets a fresh sandbox in 0.02 us with unconditional fuel and memory ceilings enforced by the VM.",
          "Exhaustive match expressions with integer range patterns (200..300, 400..500, 500..=599) catch unhandled HTTP or billing cases at compile time.",
          "Record any production run into JSON via the C ABI or Rust API and replay the exact value, trap, and fuel count offline.",
        ],
      },
      playgroundLink: "/playground.html#break-it",
      runLabel: "Run webhook classifier in WASM",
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
      category: "Typed Config & Infrastructure",
      tagClass: "tag-green",
      title: "Programmable configs that typecheck, test, and hash",
      lead: "Production deployments outgrow flat YAML fast. Instead of untyped templates that fail only during rollout, compile config logic into verified YAML, TOML, KDL, or JSON with a canonical digest.",
      metrics: [
        { val: "1.86 us", label: "JSON parse + canonical SHA-256" },
        { val: "4 formats", label: "JSON, YAML, TOML, KDL from one source" },
        { val: "0 externs", label: "proven pure before evaluation" },
      ],
      alternatives: {
        title: "Where YAML, Helm, and Lua configs break down",
        points: [
          "Helm and Jinja splice text with no knowledge of types, producing invalid YAML or silent string-vs-int bugs on deploy.",
          "Lua tables accept typos, missing fields, and ambiguous units like timeout = 30 without telling you seconds or milliseconds.",
          "Custom ad-hoc generators lack semantic diffs, JSON Schema export, and format-independent drift hashes.",
        ],
      },
      morrowWins: {
        title: "What Morrow guarantees",
        points: [
          "Typed records with defaults and ..base overrides keep environment configs DRY while rejecting typos before CI runs.",
          "std.duration, std.size, and std.net parse units and verify CIDR membership purely with zero host I/O.",
          "morrow config eval --stamp stamps a canonical SHA-256 that stays identical whether you emit YAML, TOML, KDL, or JSON.",
        ],
      },
      playgroundLink: "/config.html#config-studio",
      runLabel: "Materialize YAML + SHA-256 in WASM",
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
      id: "games",
      category: "Game Modding & Deterministic Sim",
      tagClass: "tag-amber",
      title: "Zero-GC mod scripting with frame budgets and replay",
      lead: "Game engines and lockstep simulations cannot afford random GC pauses, NaN propagation, or hash-order desyncs across platforms. Mods should run on a strict per-frame budget and replay identically.",
      metrics: [
        { val: "0 pauses", label: "RC + copy-on-write, no tracing GC" },
        { val: "Finite", label: "no NaN, -0.0 normalized to 0.0" },
        { val: "C++/C#/Zig", label: "native bindings + Unity NativeAOT" },
      ],
      alternatives: {
        title: "Where Lua and dynamic C# modding break down",
        points: [
          "Tracing GC cycles cause unpredictable frame drops unless every mod carefully avoids allocations.",
          "Dynamic C# mod loaders struggle under Unity IL2CPP / NativeAOT and cannot safely isolate untrusted user mods.",
          "Unordered hash tables and platform float edge cases quietly desync multiplayer replays and deterministic killcams.",
        ],
      },
      morrowWins: {
        title: "What Morrow guarantees",
        points: [
          "Reference counting with copy-on-write eliminates stop-the-world GC spikes, while stepped slices cap each mod's per-frame fuel.",
          "Sorted maps, checked integer overflow, finite normalized floats, and hex literals (0x1000..=0x1FFF) keep simulation ticks bit-identical across x86_64, ARM64, and WASM.",
          "Ship one C99 ABI across C++20 (-fno-exceptions -fno-rtti), C# (net8.0 + netstandard2.1 + NativeAOT), and Zig with flight-recorder replay built in.",
        ],
      },
      playgroundLink: "/playground.html#stepper",
      runLabel: "Run deterministic tile simulation in WASM",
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
      id: "agents",
      category: "AI Agents & Tool Sandboxing",
      tagClass: "tag-cyan",
      title: "Prove what agent-written code can touch before running it",
      lead: "Letting an AI agent run raw bash or Python gives it ambient access to files, secrets, and networks. Morrow lets your orchestrator inspect the exact capability set statically and hand back structured fixes.",
      metrics: [
        { val: "--plan", label: "static capability proof before run" },
        { val: "morrow fix", label: "machine-applicable AST edits" },
        { val: "Linear", label: "Thompson NFA regex (zero ReDoS)" },
      ],
      alternatives: {
        title: "Where shell, Python exec, and containers break down",
        points: [
          "Shell and Python start with full OS access; auditing what an LLM script might touch requires fragile regexes over source text.",
          "Even inside a container, you only discover which tools a script tries to invoke after executing it.",
          "Backtracking regexes let generated filters hang worker threads with catastrophic ReDoS on adversarial input.",
        ],
      },
      morrowWins: {
        title: "What Morrow guarantees",
        points: [
          "Static call-graph analysis (morrow reach / morrow run --plan) lists every extern fn an export can reach before executing instruction zero.",
          "Structured JSON diagnostics include machine-applicable fixes so agents can repair type or mutability errors in one pass.",
          "std.regex runs a linear-time Thompson NFA with upfront fuel charging, eliminating ReDoS hangs.",
        ],
      },
      playgroundLink: "/playground.html#capabilities",
      runLabel: "Audit capabilities + run regex filter in WASM",
      mode: "audit_and_call",
      exportName: "screen_prompt",
      args: [],
      libs: {
        tools: `pub extern fn read_ticket(id: String) -> String
pub extern fn delete_database(name: String) -> Bool
`,
      },
      source: `import tools
import std.regex

/// Only touches tools.read_ticket; statically proven never to call delete_database.
pub fn summarize_ticket(id: String) -> String {
    let body = tools.read_ticket(id)
    f"ticket {id}: {body.char_len()} chars"
}

/// Pure function: zero host capabilities required, linear-time regex check.
pub fn screen_prompt() -> Map<String, Bool> {
    let safe_match = regex.is_match("^ticket-[0-9]+$", "ticket-4092").unwrap_or(false)
    let redos_check = regex.is_match("(a+)+$", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa!").unwrap_or(false)
    ["valid_ticket_id": safe_match, "redos_trapped_linear": !redos_check]
}
`,
    },
    {
      id: "polyglot",
      category: "Polyglot Rules (Backend + Mobile + Web)",
      tagClass: "tag-green",
      title: "Compile once to .mrb, run identically in 10 languages",
      lead: "Most teams rewrite pricing, eligibility, and validation logic across Go or Java servers, Swift iOS apps, Kotlin Android clients, and TypeScript frontends. Drift and double-debugging follow immediately.",
      metrics: [
        { val: "10 hosts", label: "Rust, C, C++, Zig, Go, Py, Swift, C#, JVM, JS" },
        { val: "0 imports", label: "same VM runs in the browser via WASM" },
        { val: "Universal", label: "record & replay across every native binding" },
      ],
      alternatives: {
        title: "Where per-platform rewrites break down",
        points: [
          "Maintaining four copies of business logic guarantees edge-case drift between server validation and client previews.",
          "Embedding a C runtime with callback pointers breaks Go's cgo rules, Python's GIL, Swift's strict concurrency, and JVM virtual threads.",
          "Reproducing a mobile bug on a Linux backend is nearly impossible without a shared deterministic transcript format.",
        ],
      },
      morrowWins: {
        title: "What Morrow guarantees",
        points: [
          "Compile one typed .mr rule set into compact 32-bit .mrb bytecode and run it across all 10 supported host ecosystems with identical outputs and SHA-256 digests.",
          "Deferred host calls avoid re-entrant C callback trampolines, so Go goroutines, Python asyncio, Swift actors, C# async, and Java 22+ virtual threads all work natively.",
          "Every native binding exposes the C ABI v1 flight recorder so a trace recorded on one machine replays bit-for-bit on another.",
        ],
      },
      playgroundLink: "/playground.html#config",
      runLabel: "Run portable pricing rule + digest in WASM",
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
    return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }

  function highlightMorrow(code) {
    const kw = /\b(import|pub|fn|extern|record|enum|type|const|let|mut|if|else|match|for|in|while|break|continue|return|true|false|test|mock|as)\b/g;
    const ty = /\b(Int|Float|Bool|String|Unit|List|Map|Option|Result|Some|None|Ok|Err)\b/g;
    return code.split("\n").map((line) => {
      const commentIdx = line.indexOf("//");
      let head = line;
      let tail = "";
      if (commentIdx >= 0 && (line.slice(0, commentIdx).split('"').length - 1) % 2 === 0) {
        head = line.slice(0, commentIdx);
        tail = `<span class="tok-cm">${escHtml(line.slice(commentIdx))}</span>`;
      }
      const tokens = [];
      let rest = head;
      const strRe = /r#"[^"]*"#|r"[^"]*"|f?"(?:\\.|[^"\\])*"/;
      while (rest.length > 0) {
        const m = strRe.exec(rest);
        if (!m) {
          tokens.push({ kind: "code", text: rest });
          break;
        }
        if (m.index > 0) tokens.push({ kind: "code", text: rest.slice(0, m.index) });
        tokens.push({ kind: "str", text: m[0] });
        rest = rest.slice(m.index + m[0].length);
      }
      const rendered = tokens.map((tok) => {
        if (tok.kind === "str") return `<span class="tok-str">${escHtml(tok.text)}</span>`;
        return escHtml(tok.text)
          .replace(/\b(0x[0-9a-fA-F_]+|0b[01_]+|0o[0-7_]+|\d[\d_]*(?:\.\d[\d_]*)?)\b/g, '<span class="tok-num">$1</span>')
          .replace(kw, '<span class="tok-kw">$1</span>')
          .replace(ty, '<span class="tok-ty">$1</span>');
      }).join("");
      return rendered + tail;
    }).join("\n");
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
          pill.innerHTML = `<span class="ws-pill ok"><span class="ws-dot"></span>Morrow ${escHtml(res.version)} WASM ready (${Math.round(res.wasmBytes / 1024)} KiB, ${res.importsCount} imports)</span>`;
        }
        return res;
      });
    }
    return initPromise;
  }

  async function runScenarioInWasm(sc) {
    await ensureWasm();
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
        stats: `pure export | format=${fmt} | sha256=${(res.sha256 || "").slice(0, 16)}... | fuel=${res.fuel_used} | mem=${res.mem_peak} B`,
        body,
      };
    }

    if (sc.mode === "tests_and_audit") {
      const comp = await rpc("compile", { root: "main", sources });
      if (!comp.ok) throw new Error(comp.rendered || comp.error || "compile failed");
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
        stats: `bytecode=${comp.bytecode_bytes} B | ${tests.passed}/${total} tests passed | sha256=${(comp.sha256 || "").slice(0, 16)}...`,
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
      const auditBlock = sc.mode === "audit_and_call"
        ? "Static capability audit (morrow reach):\n" +
          (comp.schema && comp.schema.exports || []).map((ex) => {
            const list = ex.may_call && ex.may_call.length ? ex.may_call.join(", ") : "pure";
            return `  ${ex.name}: ${list}`;
          }).join("\n") + "\n\nLive result (" + sc.exportName + "):\n"
        : "";
      return {
        stats: `bytecode=${comp.bytecode_bytes} B | fuel_used=${step.fuel_used} | mem_peak=${step.mem_peak} B | sha256=${(comp.sha256 || "").slice(0, 16)}...`,
        body: auditBlock + (step.value_canonical || JSON.stringify(step.value_json, null, 2)),
      };
    } finally {
      await rpc("drop", { handle });
    }
  }

  function renderAll() {
    const nav = document.getElementById("sc-jump-pills");
    const root = document.getElementById("sc-list");
    if (!root) return;

    if (nav) {
      nav.innerHTML = REAL_SCENARIOS.map((sc, i) => `
        <a class="vs-pill" href="#${sc.id}"><span>${i + 1}</span>${escHtml(sc.category)}</a>
      `).join("");
    }

    root.innerHTML = REAL_SCENARIOS.map((sc, i) => `
      <article class="scenario-card" id="${sc.id}">
        <div class="scenario-head">
          <div>
            <span class="card-tag ${sc.tagClass}">0${i + 1} / ${escHtml(sc.category)}</span>
            <h2>${escHtml(sc.title)}</h2>
            <p class="scenario-lead">${escHtml(sc.lead)}</p>
          </div>
          <div class="scenario-metrics">
            ${sc.metrics.map((m) => `
              <div class="metric-box">
                <div class="metric-val"><span>${escHtml(m.val)}</span></div>
                <div class="metric-label">${escHtml(m.label)}</div>
              </div>
            `).join("")}
          </div>
        </div>

        <div class="scenario-compare">
          <div class="sc-col sc-col-alt">
            <h3>${escHtml(sc.alternatives.title)}</h3>
            <ul>
              ${sc.alternatives.points.map((p) => `<li>${escHtml(p)}</li>`).join("")}
            </ul>
          </div>
          <div class="sc-col sc-col-win">
            <h3>${escHtml(sc.morrowWins.title)}</h3>
            <ul>
              ${sc.morrowWins.points.map((p) => `<li>${escHtml(p)}</li>`).join("")}
            </ul>
          </div>
        </div>

        <div class="code-window scenario-code">
          <div class="window-bar">
            <div class="tabs">
              <span class="tab-btn active">${escHtml(sc.id)}.mr</span>
              ${sc.libs ? `<span class="tab-btn">+ host interface</span>` : ""}
            </div>
            <div class="scenario-code-actions">
              <button class="btn btn-primary btn-sm" type="button" data-run-scenario="${sc.id}">${escHtml(sc.runLabel)} &rarr;</button>
              <a class="copy-btn" href="${sc.playgroundLink}">Open Playground</a>
            </div>
          </div>
          <pre class="code-body">${highlightMorrow(sc.source.trim())}</pre>
          <div class="terminal-out" id="sc-out-${sc.id}">
            <span class="terminal-label" id="sc-stats-${sc.id}">Ready to execute locally in zero-import WASM</span>
            <pre style="margin:0;font:inherit;white-space:pre-wrap" id="sc-body-${sc.id}">Click "${escHtml(sc.runLabel)}" to compile and run this exact snippet in your browser.</pre>
          </div>
        </div>
      </article>
    `).join("");

    root.querySelectorAll("[data-run-scenario]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const id = btn.dataset.runScenario;
        const sc = REAL_SCENARIOS.find((x) => x.id === id);
        if (!sc) return;
        const statsEl = document.getElementById(`sc-stats-${id}`);
        const bodyEl = document.getElementById(`sc-body-${id}`);
        btn.disabled = true;
        const oldText = btn.textContent;
        btn.textContent = "Running in WASM...";
        statsEl.textContent = "Compiling and executing in WebAssembly worker...";
        try {
          const out = await runScenarioInWasm(sc);
          statsEl.textContent = out.stats;
          bodyEl.textContent = out.body;
        } catch (err) {
          statsEl.textContent = "Error";
          bodyEl.textContent = String(err && err.message ? err.message : err);
        } finally {
          btn.disabled = false;
          btn.textContent = oldText;
        }
      });
    });

    const runAllBtn = document.getElementById("sc-run-all");
    if (runAllBtn) {
      runAllBtn.addEventListener("click", async () => {
        runAllBtn.disabled = true;
        runAllBtn.textContent = "Running all 6 scenarios...";
        for (const sc of REAL_SCENARIOS) {
          const statsEl = document.getElementById(`sc-stats-${sc.id}`);
          const bodyEl = document.getElementById(`sc-body-${sc.id}`);
          try {
            const out = await runScenarioInWasm(sc);
            statsEl.textContent = out.stats;
            bodyEl.textContent = out.body;
          } catch (err) {
            statsEl.textContent = "Error";
            bodyEl.textContent = String(err && err.message ? err.message : err);
          }
        }
        runAllBtn.disabled = false;
        runAllBtn.textContent = "Run All 6 Live in WASM";
      });
    }

    // Warm up the WASM worker in the background on page load.
    ensureWasm().catch(() => {});
  }

  renderAll();
})();
