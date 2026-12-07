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
    <span class="tok-kw">let</span> cfg: <span class="tok-ty">Config</span> = raw_json.<span class="tok-fn">parse_json</span>().<span class="tok-fn">context</span>(<span class="tok-str">"invalid config"</span>)?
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
    let cfg: Config = raw_json.parse_json().context("invalid config")?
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
        { name: "Morrow 0.2", sub: "Vm::new()", val: 0.03, p95: 0.03, cls: "bar-morrow", label: "0.03 us" },
        { name: "Lua 5.5.1", sub: "luaL_newstate + safe libs", val: 7.18, p95: 7.36, cls: "bar-lua", label: "7.18 us (240x)" },
        { name: "LuaJIT 2.1", sub: "luaL_newstate + safe + jit", val: 25.19, p95: 28.50, cls: "bar-luajit", label: "25.19 us (840x)" }
      ]
    },
    json: {
      unit: "us",
      note: "Parse JSON config, transform fields, serialize canonically, and compute a 64-hex SHA-256 digest (identical output verified across all engines). Morrow ships typed JSON and SHA-256 as zero-dep built-ins; standard Lua runs both in pure Lua.",
      rows: [
        { name: "Native Rust", sub: "reference baseline", val: 0.90, p95: 0.94, cls: "bar-rust", label: "0.90 us" },
        { name: "Morrow 0.2", sub: "parse_json + digest()", val: 2.02, p95: 2.09, cls: "bar-morrow", label: "2.02 us" },
        { name: "LuaJIT 2.1", sub: "pure Lua JSON + bit SHA-256", val: 5.48, p95: 11.53, cls: "bar-luajit", label: "5.48 us (2.7x)" },
        { name: "Lua 5.5.1", sub: "pure Lua JSON + SHA-256", val: 50.69, p95: 55.49, cls: "bar-lua", label: "50.69 us (25x)" }
      ]
    },
    footprint: {
      unit: "KiB",
      note: "Stripped binary footprint (lower is better). Morrow VM-only (--no-default-features, --profile size) includes bytecode validation, stepped execution, RC+COW arena, typed JSON, SHA-256, and non-backtracking glob matching.",
      rows: [
        { name: "Morrow VM only", sub: "delta added to Rust binary", val: 210.3, p95: null, cls: "bar-morrow", label: "210 KiB (215,304 B)" },
        { name: "liblua.so.5.5", sub: "system shared library", val: 293.9, p95: null, cls: "bar-lua", label: "294 KiB (301,000 B)" },
        { name: "libluajit-5.1.so", sub: "system shared library", val: 606.2, p95: null, cls: "bar-luajit", label: "606 KiB (620,792 B)" },
        { name: "Morrow full", sub: "VM + compiler + std delta", val: 633.8, p95: null, cls: "bar-stepped", label: "634 KiB (649,032 B)" }
      ]
    },
    completer: {
      unit: "us",
      note: "Filter 50 git branches with glob matching, rank default branch first, sort descending, and slice top 12. Morrow completes in 0.036 ms (40x under a 1.5 ms keystroke budget), and stepped slicing adds only 5.2 us for instant UI preemption.",
      rows: [
        { name: "Native Rust", sub: "reference baseline", val: 0.33, p95: 0.47, cls: "bar-rust", label: "0.33 us" },
        { name: "LuaJIT 2.1", sub: "warm JIT trace", val: 4.78, p95: 9.48, cls: "bar-luajit", label: "4.78 us" },
        { name: "Lua 5.5.1", sub: "warm interpreter", val: 8.79, p95: 12.95, cls: "bar-lua", label: "8.79 us" },
        { name: "Morrow 0.2", sub: "warm blocking call", val: 35.78, p95: 37.95, cls: "bar-morrow", label: "35.78 us" },
        { name: "Morrow stepped", sub: "slice=200 + deferred host", val: 41.03, p95: 42.37, cls: "bar-stepped", label: "41.03 us" }
      ]
    },
    compute: {
      unit: "us",
      note: "Honest trade-off: pure compute loop (Sieve of Eratosthenes to 2,000, returning 303 primes). Morrow meters exact fuel and logical memory on every instruction (~7.8 ns/op) with no JIT. Choose LuaJIT for heavy numeric kernels; choose Morrow for small, safe, auditable plugins and configs.",
      rows: [
        { name: "Native Rust", sub: "LLVM -O3", val: 1.85, p95: 1.86, cls: "bar-rust", label: "1.85 us" },
        { name: "LuaJIT 2.1", sub: "tracing JIT", val: 5.84, p95: 8.26, cls: "bar-luajit", label: "5.84 us" },
        { name: "Lua 5.5.1", sub: "register interpreter", val: 38.33, p95: 39.49, cls: "bar-lua", label: "38.33 us" },
        { name: "Morrow 0.2", sub: "fuel-metered stack VM", val: 950.42, p95: 977.96, cls: "bar-morrow", label: "950.4 us" }
      ]
    }
  };

  const EMBED_SNIPPETS = {
    rust: {
      code: `<span class="tok-kw">use</span> morrow::{<span class="tok-ty">CompileLimits</span>, <span class="tok-ty">Limits</span>, <span class="tok-ty">Linker</span>, <span class="tok-ty">SourceSet</span>, <span class="tok-ty">Step</span>, <span class="tok-ty">Vm</span>, compile, export_reaches};

<span class="tok-kw">let</span> prog = <span class="tok-fn">compile</span>(&amp;sources, <span class="tok-str">"main"</span>, &amp;<span class="tok-ty">CompileLimits</span>::default())?;
<span class="tok-cm">// Static capability check before executing a single instruction</span>
<span class="tok-kw">let</span> caps = <span class="tok-fn">export_reaches</span>(&amp;prog, <span class="tok-str">"complete"</span>)?;

<span class="tok-kw">let mut</span> linker: <span class="tok-ty">Linker</span>&lt;()&gt; = <span class="tok-ty">Linker</span>::new();
linker.<span class="tok-fn">defer</span>(<span class="tok-str">"zdeck.git_branches"</span>)?;
<span class="tok-kw">let</span> inst = linker.<span class="tok-fn">instantiate</span>(&amp;prog)?;

<span class="tok-kw">let mut</span> vm = <span class="tok-ty">Vm</span>::new();
inst.<span class="tok-fn">start</span>(&amp;<span class="tok-kw">mut</span> vm, <span class="tok-str">"complete"</span>, &amp;[ctx], <span class="tok-ty">Limits</span>::default())?;
<span class="tok-kw">loop</span> {
    <span class="tok-kw">match</span> inst.<span class="tok-fn">resume</span>(&amp;<span class="tok-kw">mut</span> vm, &amp;<span class="tok-kw">mut</span> (), <span class="tok-num">200</span>)? {
        <span class="tok-ty">Step</span>::Done(out) =&gt; <span class="tok-kw">break</span> out.value,
        <span class="tok-ty">Step</span>::Yielded { .. } <span class="tok-kw">if</span> ui_cancelled() =&gt; { inst.<span class="tok-fn">cancel</span>(&amp;<span class="tok-kw">mut</span> vm); <span class="tok-kw">return</span>; }
        <span class="tok-ty">Step</span>::Yielded { .. } =&gt; {}
        <span class="tok-ty">Step</span>::HostCall(call) =&gt; inst.<span class="tok-fn">provide</span>(&amp;<span class="tok-kw">mut</span> vm, answer(call), <span class="tok-num">0</span>)?,
    }
}`,
      raw: `use morrow::{CompileLimits, Limits, Linker, SourceSet, Step, Vm, compile, export_reaches};
let prog = compile(&sources, "main", &CompileLimits::default())?;
let caps = export_reaches(&prog, "complete")?;`
    },
    cpp: {
      code: `<span class="tok-cm">// Header-only C++20 RAII wrapper. Builds with -fno-exceptions -fno-rtti.</span>
<span class="tok-kw">#include</span> <span class="tok-str">&lt;morrow.hpp&gt;</span>

<span class="tok-kw">auto</span> prog = morrow::<span class="tok-ty">Program</span>::compile(sources, <span class="tok-str">"main"</span>);
<span class="tok-kw">auto</span> linker = morrow::<span class="tok-ty">Linker</span>::create();
linker.<span class="tok-fn">bind</span>(<span class="tok-str">"host.echo"</span>, [](std::span&lt;<span class="tok-kw">const</span> morrow::<span class="tok-ty">ValueRef</span>&gt; args) {
    <span class="tok-kw">return</span> morrow::<span class="tok-ty">Value</span>::int_val(args[<span class="tok-num">0</span>].as_int() * <span class="tok-num">2</span>);
});

<span class="tok-kw">auto</span> inst = linker.<span class="tok-fn">instantiate</span>(*prog);
<span class="tok-kw">auto</span> vm = morrow::<span class="tok-ty">Vm</span>::create();
<span class="tok-kw">auto</span> out = inst-&gt;<span class="tok-fn">call</span>(vm, <span class="tok-str">"main"</span>, {}, morrow::<span class="tok-ty">Limits</span>::defaults());`,
      raw: `#include <morrow.hpp>
auto prog = morrow::Program::compile(sources, "main");
auto linker = morrow::Linker::create();`
    },
    zig: {
      code: `<span class="tok-kw">const</span> morrow = <span class="tok-fn">@import</span>(<span class="tok-str">"morrow"</span>);

<span class="tok-kw">var</span> prog = <span class="tok-kw">try</span> morrow.<span class="tok-ty">Program</span>.compile(&amp;sources, <span class="tok-str">"main"</span>);
<span class="tok-kw">defer</span> prog.deinit();

<span class="tok-kw">var</span> linker = <span class="tok-kw">try</span> morrow.<span class="tok-ty">Linker</span>.init();
<span class="tok-kw">defer</span> linker.deinit();
<span class="tok-kw">try</span> linker.<span class="tok-fn">deferExtern</span>(<span class="tok-str">"host.lookup"</span>);

<span class="tok-kw">var</span> inst = <span class="tok-kw">try</span> linker.<span class="tok-fn">instantiate</span>(&amp;prog);
<span class="tok-kw">defer</span> inst.deinit();
<span class="tok-kw">var</span> vm = <span class="tok-kw">try</span> morrow.<span class="tok-ty">Vm</span>.init();
<span class="tok-kw">defer</span> vm.deinit();

<span class="tok-kw">try</span> vm.<span class="tok-fn">start</span>(&amp;inst, <span class="tok-str">"main"</span>, &amp;.{}, morrow.<span class="tok-ty">Limits</span>.default);`,
      raw: `const morrow = @import("morrow");
var prog = try morrow.Program.compile(&sources, "main");
defer prog.deinit();`
    },
    go: {
      code: `<span class="tok-kw">package</span> main

<span class="tok-kw">import</span> <span class="tok-str">"github.com/morrow-lang/morrow/go"</span>

prog, err := morrow.<span class="tok-fn">CompileSingle</span>(<span class="tok-str">"main"</span>, src)
<span class="tok-kw">defer</span> prog.<span class="tok-fn">Close</span>()

linker := morrow.<span class="tok-fn">NewLinker</span>()
<span class="tok-kw">defer</span> linker.<span class="tok-fn">Close</span>()
_ = linker.<span class="tok-fn">Defer</span>(<span class="tok-str">"host.fetch"</span>) <span class="tok-cm">// zero C callback trampolines!</span>

inst, _ := linker.<span class="tok-fn">Instantiate</span>(prog)
<span class="tok-kw">defer</span> inst.<span class="tok-fn">Close</span>()
vm := morrow.<span class="tok-fn">NewVM</span>()
<span class="tok-kw">defer</span> vm.<span class="tok-fn">Close</span>()

_ = vm.<span class="tok-fn">Start</span>(inst, <span class="tok-str">"main"</span>, <span class="tok-kw">nil</span>, morrow.<span class="tok-fn">DefaultLimits</span>())
<span class="tok-cm">// Resume in a plain Go loop or goroutine and answer HostCall via vm.Provide(...)</span>`,
      raw: `import "github.com/morrow-lang/morrow/go"
prog, err := morrow.CompileSingle("main", src)`
    },
    python: {
      code: `<span class="tok-kw">import</span> asyncio, morrow

<span class="tok-kw">async def</span> <span class="tok-fn">main</span>():
    <span class="tok-kw">with</span> morrow.<span class="tok-ty">Program</span>.compile_single(<span class="tok-str">"main"</span>, src) <span class="tok-kw">as</span> prog:
        <span class="tok-kw">with</span> morrow.<span class="tok-ty">Linker</span>() <span class="tok-kw">as</span> linker:
            <span class="tok-kw">async def</span> <span class="tok-fn">fetch</span>(url: <span class="tok-ty">str</span>) -&gt; <span class="tok-ty">str</span>:
                <span class="tok-kw">await</span> asyncio.sleep(<span class="tok-num">0</span>)
                <span class="tok-kw">return</span> <span class="tok-str">f"fetched:{url}"</span>

            linker.<span class="tok-fn">bind</span>(<span class="tok-str">"host.fetch"</span>, fetch)
            <span class="tok-kw">with</span> linker.<span class="tok-fn">instantiate</span>(prog) <span class="tok-kw">as</span> inst, morrow.<span class="tok-ty">Vm</span>() <span class="tok-kw">as</span> vm:
                out = <span class="tok-kw">await</span> inst.<span class="tok-fn">call_async</span>(vm, <span class="tok-str">"main"</span>, [])
                <span class="tok-fn">print</span>(out.value, out.stats)`,
      raw: `import morrow
with morrow.Program.compile_single("main", src) as prog:
    ...`
    },
    swift: {
      code: `<span class="tok-kw">import</span> Morrow

<span class="tok-kw">let</span> prog = <span class="tok-kw">try</span> <span class="tok-ty">Program</span>.compileSingle(name: <span class="tok-str">"main"</span>, source: src)
<span class="tok-kw">let</span> linker = <span class="tok-kw">try</span> <span class="tok-ty">Linker</span>()
<span class="tok-kw">try</span> linker.<span class="tok-fn">bindAsync</span>(<span class="tok-str">"host.lookup"</span>) { args <span class="tok-kw">in</span>
    <span class="tok-kw">try await</span> Task.sleep(nanoseconds: <span class="tok-num">1_000</span>)
    <span class="tok-kw">return</span> .string(<span class="tok-str">"ok"</span>)
}

<span class="tok-kw">let</span> inst = <span class="tok-kw">try</span> linker.<span class="tok-fn">instantiate</span>(prog)
<span class="tok-kw">let</span> vm = <span class="tok-kw">try</span> <span class="tok-ty">Vm</span>()
<span class="tok-kw">let</span> out = <span class="tok-kw">try await</span> inst.<span class="tok-fn">callAsync</span>(vm: vm, export: <span class="tok-str">"main"</span>, args: [])`,
      raw: `import Morrow
let prog = try Program.compileSingle(name: "main", source: src)`
    },
    c: {
      code: `<span class="tok-kw">#include</span> <span class="tok-str">"morrow.h"</span>

morrow_program *prog = NULL;
morrow_diagnostics *diags = NULL;
morrow_compile(sources, morrow_str_lit(<span class="tok-str">"main"</span>), NULL, &amp;prog, &amp;diags);

morrow_linker *linker = morrow_linker_new();
morrow_linker_defer(linker, morrow_str_lit(<span class="tok-str">"host.echo"</span>));

morrow_instance *inst = NULL;
morrow_linker_instantiate(linker, prog, &amp;inst);

morrow_vm *vm = morrow_vm_new();
morrow_vm_start(vm, inst, morrow_str_lit(<span class="tok-str">"main"</span>), NULL, <span class="tok-num">0</span>, NULL);`,
      raw: `#include "morrow.h"
morrow_vm *vm = morrow_vm_new();`
    }
  };

  const INSTALL_SNIPPETS = {
    linux_x64: `curl -fsSL https://github.com/morrow-lang/morrow/releases/download/v0.2.0/morrow-0.2.0-x86_64-unknown-linux-gnu.tar.gz | tar -xz
./morrow-0.2.0-x86_64-unknown-linux-gnu/bin/morrow --version`,
    macos_arm: `curl -fsSL https://github.com/morrow-lang/morrow/releases/download/v0.2.0/morrow-0.2.0-aarch64-apple-darwin.tar.gz | tar -xz
./morrow-0.2.0-aarch64-apple-darwin/bin/morrow --version`,
    windows: `Invoke-WebRequest -Uri https://github.com/morrow-lang/morrow/releases/download/v0.2.0/morrow-0.2.0-x86_64-pc-windows-gnu.zip -OutFile morrow.zip
Expand-Archive morrow.zip -DestinationPath .
.\\morrow-0.2.0-x86_64-pc-windows-gnu\\bin\\morrow.exe --version`,
    cargo: `git clone --branch v0.2.0 https://github.com/morrow-lang/morrow.git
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
