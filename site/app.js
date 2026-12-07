(() => {
  const HERO_SNIPPETS = {
    completer: {
      code: `<span class="tok-kw">import</span> zdeck
<span class="tok-kw">import</span> std.path

<span class="tok-cm">/// Rank git branches for a shell completer plugin.</span>
<span class="tok-kw">pub fn</span> <span class="tok-fn">complete</span>(ctx: zdeck.<span class="tok-ty">Context</span>) -&gt; <span class="tok-ty">List</span>&lt;zdeck.<span class="tok-ty">Candidate</span>&gt; {
    <span class="tok-kw">let</span> <span class="tok-ty">Some</span>(<span class="tok-str">"git"</span>) = ctx.words.<span class="tok-fn">first</span>() <span class="tok-kw">else</span> { <span class="tok-kw">return</span> [] }
    <span class="tok-kw">let</span> default_branch = zdeck.<span class="tok-fn">env</span>(<span class="tok-str">"GIT_DEFAULT_BRANCH"</span>).<span class="tok-fn">unwrap_or</span>(<span class="tok-str">"main"</span>)
    <span class="tok-kw">let</span> pattern = ctx.current + <span class="tok-str">"**"</span>

    zdeck.<span class="tok-fn">git_branches</span>(ctx.cwd)
        .<span class="tok-fn">filter</span>(|b| b.<span class="tok-fn">matches_glob</span>(pattern))
        .<span class="tok-fn">map</span>(|b| branch_row(b, default_branch))
        .<span class="tok-fn">sort_by_key</span>(|c| -c.weight)
        .<span class="tok-fn">slice</span>(<span class="tok-num">0</span>, <span class="tok-num">12</span>)
}

<span class="tok-kw">test</span> <span class="tok-str">"default branch ranks first"</span> {
    <span class="tok-kw">mock</span> zdeck.git_branches = |_| [<span class="tok-str">"feat/login"</span>, <span class="tok-str">"trunk"</span>, <span class="tok-str">"fix-typo"</span>]
    <span class="tok-kw">mock</span> zdeck.env = |_| <span class="tok-ty">Some</span>(<span class="tok-str">"trunk"</span>)
    <span class="tok-kw">let</span> rows = <span class="tok-fn">complete</span>(zdeck.<span class="tok-ty">Context</span>(words: [<span class="tok-str">"git"</span>, <span class="tok-str">"switch"</span>], current: <span class="tok-str">""</span>, cwd: <span class="tok-str">"/repo"</span>))
    <span class="tok-fn">assert_eq</span>(rows.<span class="tok-fn">map</span>(|r| r.value), [<span class="tok-str">"trunk"</span>, <span class="tok-str">"fix-typo"</span>, <span class="tok-str">"feat/login"</span>])
}`,
      raw: `import zdeck
import std.path

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some("git") = ctx.words.first() else { return [] }
    let default_branch = zdeck.env("GIT_DEFAULT_BRANCH").unwrap_or("main")
    let pattern = ctx.current + "**"

    zdeck.git_branches(ctx.cwd)
        .filter(|b| b.matches_glob(pattern))
        .map(|b| branch_row(b, default_branch))
        .sort_by_key(|c| -c.weight)
        .slice(0, 12)
}`,
      outputLabel: "$ morrow test --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr",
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

<span class="tok-kw">pub fn</span> <span class="tok-fn">fingerprint</span>(raw_json: <span class="tok-ty">String</span>) -&gt; <span class="tok-ty">Result</span>&lt;<span class="tok-ty">String</span>, <span class="tok-ty">String</span>&gt; {
    <span class="tok-kw">let</span> parsed: <span class="tok-ty">Result</span>&lt;<span class="tok-ty">Config</span>, <span class="tok-ty">String</span>&gt; = raw_json.<span class="tok-fn">parse_json</span>()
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

pub fn fingerprint(raw_json: String) -> Result<String, String> {
    let parsed: Result<Config, String> = raw_json.parse_json()
    let cfg = parsed.context("invalid config")?
    let ver = semver.parse(cfg.version)?
    if !semver.satisfies(ver, "^14.0")? {
        return Err("unsupported major version")
    }
    let plan = Config(..cfg, jobs: cfg.jobs * 2)
    Ok(plan.digest())
}`,
      outputLabel: "Built-in typed parse_json() + canonical SHA-256 digest()",
      output: `<span class="tok-ok">Ok</span>(<span class="tok-str">"ef36afaa2837a904fe9d709ecb95b68081c32bdd9d45a7d5bd11ccfc6bf82abe"</span>)
<span class="tok-dim">2.02 us p50 (25x faster than Lua 5.5, 2.7x faster than LuaJIT)</span>`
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
   = <span class="tok-ok">fix</span> (machine_applicable): make \`total\` mutable (\`let mut total\`)`
    },
    audit: {
      code: `<span class="tok-cm"># 1. Inspect every host capability before running a single instruction</span>
$ morrow reach --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr

<span class="tok-cm"># 2. Export machine-readable schema + bytecode SHA-256</span>
$ morrow schema --json --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr

<span class="tok-cm"># 3. Record any production run and verify exact offline replay</span>
$ morrow run --record trace.json examples/hello.mr
$ morrow replay examples/hello.mr trace.json`,
      raw: `morrow reach --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
morrow run --record trace.json examples/hello.mr
morrow replay examples/hello.mr trace.json`,
      outputLabel: "Static capability audit + bit-for-bit flight-recorder replay",
      output: `complete: <span class="tok-ty">zdeck.env</span>, <span class="tok-ty">zdeck.git_branches</span>, <span class="tok-ty">zdeck.git_remotes</span>
<span class="tok-ok">replay ok</span>: \`main\` reproduced exact value with 0 host calls, <span class="tok-kw">fuel_used=504 mem_peak=1194</span>`
    }
  };

  const BENCHMARKS = {
    startup: {
      unit: "us",
      note: "Fresh sandbox creation (lower is better). Morrow Vm::new() allocates zero heap memory until first call, making per-request isolated sandboxes effectively free. Measured on AMD Ryzen 7 PRO 7840U, pinned core.",
      rows: [
        { name: "Morrow 0.3", sub: "Vm::new()", val: 0.02, p95: 0.02, cls: "bar-morrow", label: "0.02 us" },
        { name: "Lua 5.5.1", sub: "luaL_newstate + safe libs", val: 7.15, p95: 7.33, cls: "bar-lua", label: "7.15 us (357x)" },
        { name: "LuaJIT 2.1", sub: "luaL_newstate + safe + jit", val: 26.50, p95: 31.00, cls: "bar-luajit", label: "26.50 us (1,325x)" }
      ]
    },
    json: {
      unit: "us",
      note: "Parse JSON config, transform fields, serialize canonically, and compute a 64-hex SHA-256 digest (identical output verified across all engines). Morrow ships typed JSON and SHA-256 as zero-dep built-ins; standard Lua runs both in pure Lua.",
      rows: [
        { name: "Native Rust", sub: "reference baseline", val: 0.88, p95: 0.93, cls: "bar-rust", label: "0.88 us" },
        { name: "Morrow 0.3", sub: "parse_json + digest()", val: 1.86, p95: 1.90, cls: "bar-morrow", label: "1.86 us" },
        { name: "LuaJIT 2.1", sub: "pure Lua JSON + bit SHA-256", val: 5.57, p95: 11.73, cls: "bar-luajit", label: "5.57 us (3.0x)" },
        { name: "Lua 5.5.1", sub: "pure Lua JSON + SHA-256", val: 49.42, p95: 54.51, cls: "bar-lua", label: "49.42 us (26.6x)" }
      ]
    },
    footprint: {
      unit: "KiB",
      note: "Stripped binary footprint (lower is better). Morrow VM-only (--no-default-features, --profile size) includes bytecode validation, register-cached stepped VM, RC+COW arena, typed JSON, SHA-256, and non-backtracking glob matching.",
      rows: [
        { name: "Morrow VM only", sub: "delta added to Rust binary", val: 221.0, p95: null, cls: "bar-morrow", label: "221 KiB (226,264 B)" },
        { name: "liblua.so.5.5", sub: "system shared library", val: 293.9, p95: null, cls: "bar-lua", label: "294 KiB (301,000 B)" },
        { name: "libluajit-5.1.so", sub: "system shared library", val: 606.2, p95: null, cls: "bar-luajit", label: "606 KiB (620,792 B)" },
        { name: "Morrow full", sub: "VM + compiler + std delta", val: 668.7, p95: null, cls: "bar-stepped", label: "669 KiB (684,728 B)" }
      ]
    },
    completer: {
      unit: "us",
      note: "Filter 50 git branches with glob matching, rank default branch first, sort descending, and slice top 12. Cold load + link + call takes 25.4 us (matching Lua 5.5 at 23.8 us and 1.5x faster than LuaJIT at 37.8 us). Warm stepped slicing adds only 0.56 us (2.7%) for instant UI preemption.",
      rows: [
        { name: "Native Rust", sub: "reference baseline", val: 0.31, p95: 0.45, cls: "bar-rust", label: "0.31 us" },
        { name: "LuaJIT 2.1", sub: "warm JIT trace", val: 4.90, p95: 10.36, cls: "bar-luajit", label: "4.90 us" },
        { name: "Lua 5.5.1", sub: "warm interpreter", val: 8.62, p95: 12.89, cls: "bar-lua", label: "8.62 us" },
        { name: "Morrow 0.3", sub: "warm blocking call", val: 20.43, p95: 21.22, cls: "bar-morrow", label: "20.43 us" },
        { name: "Morrow stepped", sub: "slice=200 + deferred host", val: 20.99, p95: 21.61, cls: "bar-stepped", label: "20.99 us" }
      ]
    },
    compute: {
      unit: "us",
      note: "Pure compute loop (Sieve of Eratosthenes to 2,000, returning 303 primes). Morrow v0.3 cut pure-compute runtime by 3.2x (down from 950 us) with a register-cached safe Rust interpreter while keeping exact per-instruction fuel and memory metering. Choose LuaJIT for heavy numeric kernels; choose Morrow for safe, auditable plugins and configs.",
      rows: [
        { name: "Native Rust", sub: "LLVM -O3", val: 1.80, p95: 1.80, cls: "bar-rust", label: "1.80 us" },
        { name: "LuaJIT 2.1", sub: "tracing JIT", val: 6.09, p95: 8.69, cls: "bar-luajit", label: "6.09 us" },
        { name: "Lua 5.5.1", sub: "register interpreter", val: 38.08, p95: 40.60, cls: "bar-lua", label: "38.08 us" },
        { name: "Morrow 0.3", sub: "fuel-metered stack VM", val: 295.97, p95: 317.78, cls: "bar-morrow", label: "296.0 us" }
      ]
    }
  };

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
    c: {
      code: `<span class="tok-kw">#include</span> <span class="tok-str">"morrow.h"</span>

morrow_sources *sources = <span class="tok-fn">morrow_sources_new</span>();
<span class="tok-fn">morrow_sources_add</span>(sources, <span class="tok-fn">str_of</span>(<span class="tok-str">"main"</span>), <span class="tok-fn">str_of</span>(main_source));

morrow_program *program = <span class="tok-kw">NULL</span>;
morrow_diagnostics *diags = <span class="tok-kw">NULL</span>;
<span class="tok-fn">morrow_compile</span>(sources, <span class="tok-fn">str_of</span>(<span class="tok-str">"main"</span>), &amp;program, &amp;diags);

morrow_linker *linker = <span class="tok-fn">morrow_linker_new</span>();
<span class="tok-fn">morrow_linker_defer</span>(linker, <span class="tok-fn">str_of</span>(<span class="tok-str">"host.echo"</span>));
morrow_instance *instance = <span class="tok-kw">NULL</span>;
<span class="tok-fn">morrow_linker_instantiate</span>(linker, program, &amp;instance);

<span class="tok-cm">/* NULL limits = defaults; then morrow_vm_resume / morrow_vm_provide in a loop */</span>
morrow_vm *vm = <span class="tok-fn">morrow_vm_new</span>();
morrow_trap *trap = <span class="tok-kw">NULL</span>;
<span class="tok-fn">morrow_vm_start</span>(vm, instance, <span class="tok-fn">str_of</span>(<span class="tok-str">"main"</span>), <span class="tok-kw">NULL</span>, <span class="tok-num">0</span>, <span class="tok-kw">NULL</span>, &amp;trap);`,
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

morrow_vm *vm = morrow_vm_new();
morrow_trap *trap = NULL;
morrow_vm_start(vm, instance, str_of("main"), NULL, 0, NULL, &trap);`
    }
  };

  const INSTALL_SNIPPETS = {
    linux_x64: `curl -fsSL https://github.com/morrow-lang/morrow/releases/download/v0.3.0/morrow-0.3.0-x86_64-unknown-linux-gnu.tar.gz | tar -xz
./morrow-0.3.0-x86_64-unknown-linux-gnu/bin/morrow --version`,
    macos_arm: `curl -fsSL https://github.com/morrow-lang/morrow/releases/download/v0.3.0/morrow-0.3.0-aarch64-apple-darwin.tar.gz | tar -xz
./morrow-0.3.0-aarch64-apple-darwin/bin/morrow --version`,
    windows: `Invoke-WebRequest -Uri https://github.com/morrow-lang/morrow/releases/download/v0.3.0/morrow-0.3.0-x86_64-pc-windows-gnu.zip -OutFile morrow.zip
Expand-Archive morrow.zip -DestinationPath .
.\\morrow-0.3.0-x86_64-pc-windows-gnu\\bin\\morrow.exe --version`,
    cargo: `git clone --branch v0.3.0 https://github.com/morrow-lang/morrow.git
cd morrow && cargo build --release -p morrow-cli
./target/release/morrow run examples/hello.mr`
  };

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

  // Benchmark explorer
  const benchBars = document.getElementById("bench-bars");
  const benchNote = document.getElementById("bench-note");
  function renderBench(key) {
    const data = BENCHMARKS[key];
    if (!data) return;
    const maxVal = Math.max(...data.rows.map((r) => r.val));
    benchBars.innerHTML = data.rows.map((row) => {
      const pct = Math.max(1.2, (row.val / maxVal) * 100);
      const p95Text = row.p95 !== null ? `p95 ${row.p95} ${data.unit}` : "stripped size";
      return `
        <div class="bar-row">
          <div class="bar-name">${row.name}<small>${row.sub}</small></div>
          <div class="bar-track"><div class="bar-fill ${row.cls}" style="width: ${pct.toFixed(2)}%"></div></div>
          <div class="bar-val">${row.label}<small>${p95Text}</small></div>
        </div>
      `;
    }).join("");
    benchNote.innerHTML = `${data.note} <a href="https://github.com/morrow-lang/morrow/tree/main/benchmarks" target="_blank" rel="noopener">Inspect benchmarks/ &rarr;</a>`;
    document.querySelectorAll("[data-bench-tab]").forEach((b) => {
      b.classList.toggle("active", b.dataset.benchTab === key);
    });
  }
  document.querySelectorAll("[data-bench-tab]").forEach((btn) => {
    btn.addEventListener("click", () => renderBench(btn.dataset.benchTab));
  });
  renderBench("startup");

  // Embedding tabs
  let activeEmbed = "rust";
  const embedCode = document.getElementById("embed-code");
  function renderEmbed(key) {
    activeEmbed = key;
    const item = EMBED_SNIPPETS[key];
    if (!item) return;
    embedCode.innerHTML = item.code;
    document.querySelectorAll("[data-embed-tab]").forEach((b) => {
      b.classList.toggle("active", b.dataset.embedTab === key);
    });
  }
  document.querySelectorAll("[data-embed-tab]").forEach((btn) => {
    btn.addEventListener("click", () => renderEmbed(btn.dataset.embedTab));
  });
  wireCopy(document.getElementById("copy-embed"), () => EMBED_SNIPPETS[activeEmbed].raw);
  renderEmbed("rust");

  // Install tabs
  let activeInstall = "linux_x64";
  const installCode = document.getElementById("install-code");
  function renderInstall(key) {
    activeInstall = key;
    installCode.textContent = INSTALL_SNIPPETS[key] || "";
    document.querySelectorAll("[data-install-tab]").forEach((b) => {
      b.classList.toggle("active", b.dataset.installTab === key);
    });
  }
  document.querySelectorAll("[data-install-tab]").forEach((btn) => {
    btn.addEventListener("click", () => renderInstall(btn.dataset.installTab));
  });
  wireCopy(document.getElementById("copy-install"), () => INSTALL_SNIPPETS[activeInstall]);
  renderInstall("linux_x64");
})();
