#!/usr/bin/env bash
# Build and run the Morrow vs Lua 5.5 vs LuaJIT vs Rhai vs native Rust benchmark suite.
#
#   benchmarks/run.sh            # build, run, verify, write results.json + README table
#
# Environment:
#   BENCH_CPU=<n>   pin every engine to CPU <n> with taskset (default 2; "none" disables)
#   LUA_CFLAGS / LUA_LIBS        override the Lua 5.5 build flags  (default -I/usr/include -llua)
#   LUAJIT_CFLAGS / LUAJIT_LIBS  override the LuaJIT build flags   (default -I/usr/include/luajit-2.1 -lluajit-5.1)
#   LUA_SO / LUAJIT_SO         override the shared libraries measured for footprint
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$here"

LUA_CFLAGS="${LUA_CFLAGS:--I/usr/include}"
LUA_LIBS="${LUA_LIBS:--llua}"
LUAJIT_CFLAGS="${LUAJIT_CFLAGS:--I/usr/include/luajit-2.1}"
LUAJIT_LIBS="${LUAJIT_LIBS:--lluajit-5.1}"
LUA_SO="${LUA_SO:-/usr/lib/liblua.so.5.5}"
LUAJIT_SO="${LUAJIT_SO:-/usr/lib/libluajit-5.1.so}"
BENCH_CPU="${BENCH_CPU:-2}"

for tool in cargo cc python3; do
  command -v "$tool" >/dev/null || { echo "missing required tool: $tool" >&2; exit 1; }
done

raw="$here/target/raw"
mkdir -p "$here/bin" "$raw"

echo "==> building Rust-based engines (Morrow, Rhai, native) with the release profile"
cargo build --quiet --release --bin bench_morrow --bin bench_rhai --bin bench_rust
cp target/release/bench_morrow target/release/bench_rhai target/release/bench_rust bin/

echo "==> building Lua harnesses"
cc -std=c11 -O2 -Wall -Wextra -Werror $LUA_CFLAGS -o bin/bench_lua55 c/bench_lua.c $LUA_LIBS
cc -std=c11 -O2 -Wall -Wextra -Werror $LUAJIT_CFLAGS -DBENCH_LUAJIT -o bin/bench_luajit c/bench_lua.c $LUAJIT_LIBS

echo "==> building footprint probes (size profile)"
for probe in baseline vm full; do
  CARGO_TARGET_DIR="$here/target/footprint" \
    cargo build --quiet --profile size --manifest-path "footprint/$probe/Cargo.toml"
done
CARGO_TARGET_DIR="$here/target/footprint" cargo build --quiet --profile size --bin footprint_rhai
probe_dir="$here/target/footprint/size"
"$probe_dir/footprint-full" scripts/fib.mr "$raw/fib.mrb" >"$raw/footprint-full.out"
"$probe_dir/footprint-vm" "$raw/fib.mrb" >"$raw/footprint-vm.out"
"$probe_dir/footprint_rhai" scripts/fib.rhai >"$raw/footprint-rhai.out"
grep -qx 'Int(17711)' "$raw/footprint-rhai.out" || { echo "footprint-rhai failed" >&2; exit 1; }
grep -qx 'Int(17711)' "$raw/footprint-full.out" || { echo "footprint-full failed" >&2; exit 1; }
grep -qx 'Int(17711)' "$raw/footprint-vm.out" || { echo "footprint-vm failed" >&2; exit 1; }

pin=()
if [[ "$BENCH_CPU" != "none" ]] && command -v taskset >/dev/null; then
  pin=(taskset -c "$BENCH_CPU")
fi

for engine in morrow lua55 luajit rhai rust; do
  echo "==> running $engine ${pin[*]:+(pinned: ${pin[*]})}"
  case "$engine" in
    lua55 | luajit) "${pin[@]}" "bin/bench_$engine" scripts >"$raw/$engine.json" ;;
    *) "${pin[@]}" "bin/bench_$engine" >"$raw/$engine.json" ;;
  esac
done

export RAW_DIR="$raw" PROBE_DIR="$probe_dir" LUA_SO LUAJIT_SO BENCH_PIN="${pin[*]:-}"
python3 -I - <<'PY'
import datetime, hashlib, json, os, platform, re, subprocess, tomllib

raw = os.environ["RAW_DIR"]
here = os.getcwd()

def sh(*cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "unknown"

def read(path, default="unknown"):
    try:
        with open(path) as f:
            return f.read().strip()
    except OSError:
        return default

# ---- Independent Python oracle for every expected output ----------------------------
branches = [b for b in read(os.path.join(here, "scripts/branches.txt")).splitlines() if b]
def oracle_complete(current="f", default="main"):
    rows = [(1000 if b == default else 100 - len(b.encode()), b)
            for b in branches if b == default or b.startswith(current)]
    rows.sort(key=lambda r: (-r[0], r[1].encode()))
    return ",".join(name for _, name in rows[:12])

cfg = json.loads(read(os.path.join(here, "scripts/config.json")))
features = cfg["features"] + (["static"] if cfg["musl"] else [])
canonical = json.dumps({"name": cfg["name"], "version": cfg["version"], "features": features,
                        "jobs": cfg["jobs"] * 2, "musl": cfg["musl"]},
                       separators=(",", ":"), ensure_ascii=False)
def sieve(n):
    comp = [False] * (n + 1)
    count = 0
    for i in range(2, n + 1):
        if not comp[i]:
            count += 1
            for j in range(i * i, n + 1, i):
                comp[j] = True
    return count
def fib(n):
    a, b = 0, 1
    for _ in range(n):
        a, b = b, a + b
    return a

expected = {
    "cold_vm_new": "ok",
    "cold_plugin_call": oracle_complete(),
    "warm_completer_50": oracle_complete(),
    "warm_json_digest": hashlib.sha256(canonical.encode()).hexdigest(),
    "warm_sieve_2000": str(sieve(2000)),
    "warm_fib_22": str(fib(22)),
}

# ---- Merge and verify ------------------------------------------------------------------
with open("Cargo.lock", "rb") as f:
    versions = {p["name"]: p["version"] for p in tomllib.load(f)["package"]}
engines = {}
workloads = {name: {"expected_output": out, "results": {}} for name, out in expected.items()}
failures = []
variants = {
    "morrow": {"morrow", "morrow_stepped"}, "lua55": {"lua55"}, "luajit": {"luajit"},
    "rhai": {"rhai"}, "rust": {"rust"},
}
for engine, allowed in variants.items():
    with open(os.path.join(raw, f"{engine}.json")) as f:
        report = json.load(f)
    engines[engine] = report["engine_version"]
    for s in report["samples"]:
        w = workloads[s["workload"]]
        variant = s["variant"]
        if variant not in allowed or variant in w["results"]:
            failures.append(f"{s['workload']}/{variant}: unexpected or duplicate sample from {engine}")
            continue
        if s["output"] == "n/a":
            w["results"][variant] = {"applicable": False}
            continue
        if s["output"] != w["expected_output"]:
            failures.append(f"{s['workload']}/{variant}: {s['output']!r} != {w['expected_output']!r}")
        w["results"][variant] = {k: s[k] for k in
                                 ("warmup", "iterations", "p50_us", "p95_us", "min_us", "mean_us", "output")}
        w["results"][variant]["applicable"] = True
        w["results"][variant]["verified"] = s["output"] == w["expected_output"]

for name, w in workloads.items():
    required = set(variants)
    if name == "cold_vm_new":
        required.remove("rust")
    if name == "warm_completer_50":
        required.add("morrow_stepped")
    for variant in sorted(required):
        if not w["results"].get(variant, {}).get("verified"):
            failures.append(f"{name}/{variant}: no verified sample")
engines["morrow"] = f"Morrow {versions['morrow-lang']} (path dependency)"
engines["rhai"] = f"Rhai {versions['rhai']} (default features, AST interpreter)"
if failures:
    raise SystemExit("VERIFICATION FAILED:\n  " + "\n  ".join(failures))

# ---- Footprint ---------------------------------------------------------------------------
probe = os.environ["PROBE_DIR"]
size = lambda p: os.stat(p).st_size
base = size(os.path.join(probe, "footprint-baseline"))
footprint = {
    "rust_baseline_binary": base,
    "morrow_vm_only_delta": size(os.path.join(probe, "footprint-vm")) - base,
    "morrow_full_delta": size(os.path.join(probe, "footprint-full")) - base,
    "rhai_full_delta": size(os.path.join(probe, "footprint_rhai")) - base,
    "liblua_5_5_so": size(os.environ["LUA_SO"]),
    "libluajit_5_1_so": size(os.environ["LUAJIT_SO"]),
    "notes": "Morrow and Rhai deltas: stripped `size` profile (opt-level z, fat LTO, panic=abort) "
             "binary minus the Rust host baseline. Lua sizes: `stat` of the "
             "distribution's stripped shared libraries (whole runtime incl. parser and all stdlibs).",
}

cpu = re.search(r"model name\s*:\s*(.+)", read("/proc/cpuinfo", ""))
machine = {
    "cpu": cpu.group(1) if cpu else platform.processor(),
    "logical_cpus": os.cpu_count(),
    "memory_kib": int(re.search(r"MemTotal:\s+(\d+)", read("/proc/meminfo", "MemTotal: 0")).group(1)),
    "kernel": platform.release(),
    "os": read("/etc/os-release", "").split("PRETTY_NAME=")[-1].split("\n")[0].strip('"') or platform.system(),
    "cpu_governor": read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
    "energy_performance_preference": read("/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference"),
    "pinned_with": os.environ.get("BENCH_PIN") or "none",
    "rustc": sh("rustc", "--version"),
    "cc": sh("cc", "--version").splitlines()[0] if sh("cc", "--version") != "unknown" else "unknown",
}

results = {
    "suite": "morrow-benchmarks",
    "generated_at": datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0).isoformat(),
    "machine": machine,
    "engines": engines,
    "protocol": {
        "warmup_iterations": 100,
        "timed_iterations": {"fast": 2000, "heavy": 500},
        "clock": "per-iteration CLOCK_MONOTONIC (C) / std::time::Instant (Rust)",
        "percentiles": "nearest-rank p50 and p95 of per-iteration wall time, microseconds",
        "verification": "every iteration must match the first; every engine must match an independent Python oracle",
    },
    "verified": True,
    "workloads": workloads,
    "footprint_bytes": footprint,
}
with open(os.path.join(here, "results.json"), "w") as f:
    json.dump(results, f, indent=2)
    f.write("\n")

# ---- Markdown table into README.md -------------------------------------------------------
cols = [("morrow", f"Morrow {versions['morrow-lang']}"), ("morrow_stepped", "Morrow stepped"), ("lua55", "Lua 5.5.1"),
        ("luajit", "LuaJIT 2.1"), ("rhai", f"Rhai {versions['rhai']}"), ("rust", "Native Rust")]
def cell(r):
    if r is None:
        return "–"
    if not r["applicable"]:
        return "n/a"
    return f"{r['p50_us']:.2f} / {r['p95_us']:.2f}"
lines = ["| Workload (p50 / p95 µs) | " + " | ".join(c[1] for c in cols) + " | Morrow ÷ Lua 5.5 (p50) | Morrow ÷ Rhai (p50) |",
         "| --- | " + " | ".join("---:" for _ in cols) + " | ---: | ---: |"]
for name, w in workloads.items():
    r = w["results"]
    ratios = []
    for engine in ("lua55", "rhai"):
        if name == "cold_vm_new":
            ratios.append("–")
            continue
        x = r["morrow"]["p50_us"] / r[engine]["p50_us"]
        ratios.append(f"{x:.2f}×" if x >= 0.1 else f"{x:.2g}×")
    lines.append(f"| `{name}` | " + " | ".join(cell(r.get(k)) for k, _ in cols) +
                 " | " + " | ".join(ratios) + " |")
kb = lambda n: f"{n / 1024:.0f} KiB ({n:,} B)"
lines += ["",
          "| Footprint | Bytes |", "| --- | ---: |",
          f"| Morrow VM only (`default-features = false`), binary delta | {kb(footprint['morrow_vm_only_delta'])} |",
          f"| Morrow full (compiler + std), binary delta | {kb(footprint['morrow_full_delta'])} |",
          f"| Rhai (default features), binary delta | {kb(footprint['rhai_full_delta'])} |",
          f"| `liblua.so.5.5` (stripped shared library) | {kb(footprint['liblua_5_5_so'])} |",
          f"| `libluajit-5.1.so` (stripped shared library) | {kb(footprint['libluajit_5_1_so'])} |",
          "",
          f"Measured {results['generated_at']} on {machine['cpu']}, {machine['os']}, kernel {machine['kernel']}, "
          f"governor `{machine['cpu_governor']}`, pinned with `{machine['pinned_with']}`; {machine['rustc']}; {machine['cc']}."]
table = "\n".join(lines)
print("\n" + table)

readme = os.path.join(here, "README.md")
text = read(readme, "")
start, end = "<!-- results:start -->", "<!-- results:end -->"
if start in text and end in text:
    head, rest = text.split(start, 1)
    tail = rest.split(end, 1)[1]
    with open(readme, "w") as f:
        f.write(head + start + "\n" + table + "\n" + end + tail)
print("\nverified: all engines match the oracle; wrote results.json")
PY
