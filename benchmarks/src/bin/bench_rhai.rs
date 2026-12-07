//! Rhai with its default AST interpreter. Scripts compile once before timing.
use std::rc::Rc;

use morrow_benchmarks::{
    COMPLETE_PREFIX, CONFIG_JSON, DEFAULT_BRANCH, FIB_N, ITERS_FAST, ITERS_HEAVY, SIEVE_N,
    branches, fail, measure, print_report,
};
use morrow_core::{json::JsonWriter, sha256::sha256_hex};
use rhai::{
    AST, Array, Dynamic, Engine, FuncArgs, ImmutableString, Scope,
    module_resolvers::DummyModuleResolver,
};

fn sandbox() -> Engine {
    let mut engine = Engine::new();
    engine.set_module_resolver(DummyModuleResolver::new());
    engine
}

fn completer(branches: &Rc<Array>) -> Engine {
    let mut engine = sandbox();
    let branches = Rc::clone(branches);
    engine.register_fn("git_branches", move || branches.as_ref().clone());
    engine
}

fn compile(engine: &Engine, source: &str) -> AST {
    engine
        .compile(source)
        .unwrap_or_else(|err| fail(&err.to_string()))
}

fn call(engine: &Engine, ast: &AST, name: &str, args: impl FuncArgs) -> Dynamic {
    engine
        .call_fn(&mut Scope::new(), ast, name, args)
        .unwrap_or_else(|err| fail(&format!("{name}: {err}")))
}

fn complete(engine: &Engine, ast: &AST) -> Vec<ImmutableString> {
    let result = call(engine, ast, "complete", (COMPLETE_PREFIX, DEFAULT_BRANCH))
        .try_cast::<Array>()
        .unwrap_or_else(|| fail("complete returned a non-array value"));
    result
        .into_iter()
        .map(|value| {
            value
                .try_cast::<ImmutableString>()
                .unwrap_or_else(|| fail("complete returned a non-string item"))
        })
        .collect()
}

fn render_branches(branches: &[ImmutableString]) -> String {
    branches
        .iter()
        .map(ImmutableString::as_str)
        .collect::<Vec<_>>()
        .join(",")
}

// Emit fields in the same order as the Morrow record. Rhai's map serializer
// orders keys alphabetically, and its default packages do not provide SHA-256.
fn config_digest(name: &str, version: &str, features: Array, jobs: i64, musl: bool) -> String {
    let mut w = JsonWriter::new();
    w.push_raw("{\"name\":");
    w.push_str(name);
    w.push_raw(",\"version\":");
    w.push_str(version);
    w.push_raw(",\"features\":[");
    for (index, feature) in features.into_iter().enumerate() {
        if index != 0 {
            w.push_char(',');
        }
        let feature = feature
            .try_cast::<ImmutableString>()
            .unwrap_or_else(|| fail("config has a non-string feature"));
        w.push_str(feature.as_str());
    }
    w.push_raw("],\"jobs\":");
    w.push_i64(jobs);
    w.push_raw(",\"musl\":");
    w.push_bool(musl);
    w.push_char('}');
    sha256_hex(w.as_str().as_bytes())
}

fn main() {
    let branches = Rc::new(branches().into_iter().map(Dynamic::from).collect::<Array>());
    let complete_engine = completer(&branches);
    let complete_ast = compile(
        &complete_engine,
        include_str!("../../scripts/completer.rhai"),
    );
    let mut engine = sandbox();
    engine.register_fn("config_digest", config_digest);
    let digest_ast = compile(&engine, include_str!("../../scripts/json_digest.rhai"));
    let sieve_ast = compile(&engine, include_str!("../../scripts/sieve.rhai"));
    let fib_ast = compile(&engine, include_str!("../../scripts/fib.rhai"));

    let samples = [
        measure("cold_vm_new", "rhai", ITERS_FAST, sandbox, |_| {
            "ok".to_owned()
        }),
        measure(
            "cold_plugin_call",
            "rhai",
            ITERS_HEAVY,
            || complete(&completer(&branches), &complete_ast),
            |result| render_branches(result),
        ),
        measure(
            "warm_completer_50",
            "rhai",
            ITERS_FAST,
            || complete(&complete_engine, &complete_ast),
            |result| render_branches(result),
        ),
        measure(
            "warm_json_digest",
            "rhai",
            ITERS_HEAVY,
            || {
                call(&engine, &digest_ast, "digest", (CONFIG_JSON,))
                    .into_string()
                    .unwrap_or_else(|err| fail(err))
            },
            Clone::clone,
        ),
        measure(
            "warm_sieve_2000",
            "rhai",
            ITERS_FAST,
            || {
                call(&engine, &sieve_ast, "sieve", (SIEVE_N,))
                    .as_int()
                    .unwrap_or_else(|err| fail(err))
            },
            ToString::to_string,
        ),
        measure(
            "warm_fib_22",
            "rhai",
            ITERS_HEAVY,
            || {
                call(&engine, &fib_ast, "fib", (FIB_N,))
                    .as_int()
                    .unwrap_or_else(|err| fail(err))
            },
            ToString::to_string,
        ),
    ];
    print_report("rhai", "Rhai (default features, AST interpreter)", &samples);
}
