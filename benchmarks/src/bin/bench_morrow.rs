//! Morrow v0.2 engine: each workload script is compiled once at startup and encoded to
//! MRBC bytecode, exactly as a host would ship precompiled plugins. Compilation is never
//! timed; cold rows time `load_program` (decode + validate) onwards.

use std::sync::Arc;

use morrow::{
    CompileLimits, HostError, HostValue, Instance, Limits, Linker, Program, SourceSet, Step, Vm,
    compile, encode, load_program,
};
use morrow_benchmarks::{
    COMPLETE_PREFIX, CONFIG_JSON, DEFAULT_BRANCH, FIB_N, ITERS_FAST, ITERS_HEAVY, SIEVE_N, Sample,
    branches, fail, measure, print_report,
};

const COMPLETER_MR: &str = include_str!("../../scripts/completer.mr");
const SIEVE_MR: &str = include_str!("../../scripts/sieve.mr");
const FIB_MR: &str = include_str!("../../scripts/fib.mr");
const JSON_DIGEST_MR: &str = include_str!("../../scripts/json_digest.mr");

/// Fuel slice for the stepped completer variant.
const STEP_SLICE: u64 = 200;

/// Generous budgets so no workload trips a limit; fuel metering still runs on every op.
const LIMITS: Limits = Limits {
    fuel: 100_000_000,
    memory_bytes: 64 * 1024 * 1024,
    call_depth: 64,
};

/// Compile `source` as module `name` and return its MRBC encoding.
fn mrbc(name: &str, source: &str) -> Vec<u8> {
    let mut sources = SourceSet::new();
    if let Err(err) = sources.add(name, source) {
        fail(&format!("{name}: {err}"));
    }
    match compile(&sources, name, &CompileLimits::default()) {
        Ok(program) => encode(&program),
        Err(diags) => fail(&format!("{name}: {diags:?}")),
    }
}

fn load(bytes: &[u8]) -> Arc<Program> {
    load_program(bytes).unwrap_or_else(|err| fail(&format!("load_program: {err}")))
}

fn render(value: &HostValue) -> String {
    match value {
        HostValue::Int(n) => n.to_string(),
        HostValue::String(s) => s.clone(),
        HostValue::List(items) => items.iter().map(render).collect::<Vec<_>>().join(","),
        other => format!("{other:?}"),
    }
}

fn call(inst: &Instance<()>, vm: &mut Vm, export: &str, args: &[HostValue]) -> HostValue {
    match inst.call(vm, &mut (), export, args, LIMITS) {
        Ok(outcome) => outcome.value,
        Err(err) => fail(&format!("{export}: {err}")),
    }
}

fn branch_list() -> HostValue {
    HostValue::List(
        branches()
            .into_iter()
            .map(|b| HostValue::String(b.to_owned()))
            .collect(),
    )
}

/// Linker answering `git_branches` synchronously with a fresh copy of the 50 branches.
fn blocking_linker() -> Linker<()> {
    let list = branch_list();
    let mut linker = Linker::<()>::new();
    if let Err(err) = linker.bind("git_branches", move |_ctx, (), _args| {
        Ok::<HostValue, HostError>(list.clone())
    }) {
        fail(&err.to_string());
    }
    linker
}

fn instantiate(linker: &Linker<()>, program: &Arc<Program>) -> Instance<()> {
    linker
        .instantiate(program)
        .unwrap_or_else(|err| fail(&err.to_string()))
}

/// Stepped run: `git_branches` is deferred to the host, the VM yields every 200 fuel.
fn complete_stepped(
    inst: &Instance<()>,
    vm: &mut Vm,
    args: &[HostValue],
    list: &HostValue,
) -> HostValue {
    if let Err(err) = inst.start(vm, "complete", args, LIMITS) {
        fail(&err.to_string());
    }
    loop {
        match inst.resume(vm, &mut (), STEP_SLICE) {
            Ok(Step::Done(outcome)) => return outcome.value,
            Ok(Step::Yielded) => {}
            Ok(Step::HostCall(_pending)) => {
                if let Err(err) = inst.provide(vm, Ok(list.clone()), 0) {
                    fail(&err.to_string());
                }
            }
            Err(err) => fail(&err.to_string()),
        }
    }
}

fn main() {
    let completer = mrbc("completer", COMPLETER_MR);
    let sieve = mrbc("sieve", SIEVE_MR);
    let fib = mrbc("fib", FIB_MR);
    let json_digest = mrbc("json_digest", JSON_DIGEST_MR);

    let complete_args = [
        HostValue::String(COMPLETE_PREFIX.to_owned()),
        HostValue::String(DEFAULT_BRANCH.to_owned()),
    ];
    let linker = blocking_linker();
    let no_externs = Linker::<()>::new();
    let mut samples: Vec<Sample> = Vec::new();

    samples.push(measure(
        "cold_vm_new",
        "morrow",
        ITERS_FAST,
        Vm::new,
        |_| String::from("ok"),
    ));

    samples.push(measure(
        "cold_plugin_call",
        "morrow",
        ITERS_HEAVY,
        || {
            let program = load(&completer);
            let inst = instantiate(&linker, &program);
            let mut vm = Vm::new();
            call(&inst, &mut vm, "complete", &complete_args)
        },
        render,
    ));

    let program = load(&completer);
    let inst = instantiate(&linker, &program);
    let mut vm = Vm::new();
    samples.push(measure(
        "warm_completer_50",
        "morrow",
        ITERS_FAST,
        || call(&inst, &mut vm, "complete", &complete_args),
        render,
    ));

    let mut deferred = Linker::<()>::new();
    if let Err(err) = deferred.defer("git_branches") {
        fail(&err.to_string());
    }
    let stepped = instantiate(&deferred, &program);
    let list = branch_list();
    samples.push(measure(
        "warm_completer_50",
        "morrow_stepped",
        ITERS_FAST,
        || complete_stepped(&stepped, &mut vm, &complete_args, &list),
        render,
    ));

    let mut warm =
        |workload: &'static str, iterations: usize, bytes: &[u8], export: &str, arg: HostValue| {
            let inst = instantiate(&no_externs, &load(bytes));
            let mut vm = Vm::new();
            let args = [arg];
            samples.push(measure(
                workload,
                "morrow",
                iterations,
                || call(&inst, &mut vm, export, &args),
                render,
            ));
        };
    warm(
        "warm_json_digest",
        ITERS_HEAVY,
        &json_digest,
        "digest",
        HostValue::String(CONFIG_JSON.to_owned()),
    );
    warm(
        "warm_sieve_2000",
        ITERS_FAST,
        &sieve,
        "sieve",
        HostValue::Int(SIEVE_N),
    );
    warm(
        "warm_fib_22",
        ITERS_HEAVY,
        &fib,
        "fib",
        HostValue::Int(FIB_N),
    );

    print_report(
        "morrow",
        "Morrow 0.2.0 (path dependency, this commit)",
        &samples,
    );
}
