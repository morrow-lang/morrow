# Embedding Morrow in Rust

## Minimal vs full Cargo features

The crate is published on crates.io as `morrow-lang` and imported as `morrow`: `morrow-lang = "1.5"`.

- Precompiled `.mrb` VM only (smallest binary, `#![no_std]` core): `morrow-lang = { version = "1.5", default-features = false }`
- Compiler + granular stdlib: `features = ["compiler", "std-core", "std-json"]` (pick from `std-core`, `std-semver`, `std-ini`, `std-json`, `std-toml`, `std-yaml`, `std-kdl`, `std-units`, `std-net`, `std-url`, `std-time`, `std-cron`, `std-csv`, `std-rand`, `std-crypto`, `std-bits`, `std-args`, `std-template`, `std-glob`, `std-diff`, `regex`, `fmt`, `analysis`).

## Generate typed Rust bindings

```sh
morrow bindgen --interface host.mr --mode stepped --out src/host_bindings.rs
```

`morrow bindgen` generates Rust structs/enums (`IntoValue`/`FromValue`), a typed linker helper, and a contract verifier so signature drift fails at load time.

## Repeated plugin calls

Keep `Session::new(program.clone())` per worker. Use `session.call(&mut host, export, args, limits)?` or `session.invoke(export, args, limits)?.capture(TranscriptCapture::OnFailure)`. Pass the current host to `resume`, check permissions for each deferred call and take the transcript before propagating a trap. Cancelling discards the unfinished trace. A session binds one program. On reload, create another session or transfer capacity with `Session::with_vm(new_program, old.into_vm())`. See [the stepped Rust example](https://github.com/morrow-lang/morrow/blob/v1.5.0/crates/morrow/examples/session.rs).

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

## Record, replay, sealed checkpoints, interfaces, and debugging

- **Strict and regression replay:** use `morrow::record_run` / `morrow::record_run_on` to capture a JSON transcript, `morrow::replay_transcript` for strict exact reproduction offline, and `morrow::replay_regression` / `morrow::diff_transcripts` to test modified programs against recorded production traces and gate fuel/memory regressions.
- **Execution checkpoints (`MRCK` v1) and sealed envelopes (`MRSE` v1):** enable `snapshot` (included in default `morrow` features) and call `inst.snapshot(&vm, pending)` / `inst.restore(&mut vm, &bytes, max_limits)` at any `Step::Yielded` or `Step::HostCall` boundary. When persisting checkpoints across untrusted storage, wrap them in HMAC-SHA256 `MRSE` v1 envelopes via `inst.snapshot_sealed(&vm, pending, &key, &meta)` / `morrow::sealed::inspect_sealed_checkpoint` / `inst.restore_sealed(&mut vm, &bytes, &key, expected_workflow, max_limits)`.
- **Capability contracts and static diffs:** `expect pub [pure] fn ... [uses [...]]` ceilings are embedded in `morrow::contract::Contract` manifests and verified on loaded `.mrb` bytecode by `verify_contract_json` and `morrow bindgen`. Call `morrow::reach_diff(&old_program, &new_program)` to detect added or removed extern capabilities before deploying an update.
- **Offline interface generation:** use `morrow::interface_gen` (or `morrow interface from-mcp` / `from-json-schema`) to generate deterministic `.mr` host interfaces from captured MCP `tools/list` or JSON Schema documents.
- **Time-travel debugging and profiling:** use `morrow::debug::DebugSession::open` to scrub forward and backward across recorded instruction steps with zero side effects, and `morrow profile` to inspect deterministic per-function fuel and allocation costs.
