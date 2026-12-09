# Embedding Morrow in Rust

## Minimal vs full Cargo features

- Precompiled `.mrb` VM only (smallest binary, `#![no_std]` core): `morrow = { ..., default-features = false }`
- Compiler + granular stdlib: `features = ["compiler", "std-core", "std-json"]` (pick from `std-core`, `std-semver`, `std-ini`, `std-json`, `std-toml`, `std-yaml`, `std-kdl`, `std-units`, `std-net`, `std-url`, `std-time`, `std-cron`, `std-csv`, `std-rand`, `std-crypto`, `std-bits`, `std-args`, `std-template`, `std-glob`, `std-diff`, `regex`, `fmt`, `analysis`).

## Generate typed Rust bindings

```sh
morrow bindgen --interface host.mr --mode stepped --out src/host_bindings.rs
```

`morrow bindgen` generates Rust structs/enums (`IntoValue`/`FromValue`), a typed linker helper, and a contract verifier so signature drift fails at load time.

## Direct stepped execution pattern

```rust
use morrow::{
    CompileOptions, HostError, Limits, Linker, SourceSet, Step, Vm,
    compile_with_sources, export_reaches,
};

let mut sources = SourceSet::new();
sources.add("host", include_str!("host.mr"))?;
sources.add("main", plugin_source)?;
let (program, full_sources) = compile_with_sources(&sources, "main", &CompileOptions::default())?;

// Static capability audit before running
let may_call = export_reaches(&program, "decide").unwrap_or_default();
// Reject if `may_call` contains forbidden externs.

let mut linker: Linker<()> = Linker::new();
linker.defer("host.lookup_flag")?;
let inst = linker.instantiate(&program)?;

let mut vm = Vm::new();
inst.start(&mut vm, "decide", &[req_value], Limits::default())?;
let out = loop {
    match inst.resume(&mut vm, &mut (), 500)? {
        Step::Done(done) => break done,
        Step::Yielded => {
            if cancelled() {
                inst.cancel(&mut vm);
                return Ok(None);
            }
        }
        Step::HostCall(call) => {
            let reply = handle_host(inst.extern_name(call.extern_idx), &call.args);
            inst.provide(&mut vm, reply, 0)?;
        }
    }
};
```

## Record, replay, checkpoints, and time-travel debugging

- **Record and replay:** use `morrow::record_run` / `morrow::record_run_on` to capture a JSON transcript and `morrow::replay_transcript` to verify exact reproduction offline.
- **Execution checkpoints (`MRCK` v1):** enable `snapshot` (included in default `morrow` features) and call `inst.snapshot(&vm)` at any `Step::Yielded` or `Step::HostCall` boundary. Restore later or in another process with `inst.restore(&mut vm, &bytes, max_limits)`.
- **Static capability diff:** call `morrow::reach_diff(&old_program, &new_program)` to detect added/removed extern capabilities before deploying a plugin update.
- **Time-travel debugging:** use `morrow::debug::DebugSession::open` to scrub forward and backward across recorded instruction steps with zero side effects.
