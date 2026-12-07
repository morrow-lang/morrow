//! Native Rust baseline: the same workloads as plain Rust functions, no VM.

use std::hint::black_box;

use morrow_benchmarks::{
    COMPLETE_PREFIX, CONFIG_JSON, DEFAULT_BRANCH, FIB_N, ITERS_FAST, ITERS_HEAVY, SIEVE_N,
    branches, measure, native, not_applicable, print_report,
};

fn main() {
    let branches = branches();
    let complete = || {
        native::complete(
            black_box(&branches),
            black_box(COMPLETE_PREFIX),
            black_box(DEFAULT_BRANCH),
        )
    };
    let join = |rows: &Vec<String>| rows.join(",");
    let samples = vec![
        not_applicable("cold_vm_new", "rust"),
        measure("cold_plugin_call", "rust", ITERS_HEAVY, complete, join),
        measure("warm_completer_50", "rust", ITERS_FAST, complete, join),
        measure(
            "warm_json_digest",
            "rust",
            ITERS_HEAVY,
            || native::json_digest(black_box(CONFIG_JSON)),
            Clone::clone,
        ),
        measure(
            "warm_sieve_2000",
            "rust",
            ITERS_FAST,
            || native::sieve(black_box(SIEVE_N)),
            ToString::to_string,
        ),
        measure(
            "warm_fib_22",
            "rust",
            ITERS_HEAVY,
            || native::fib(black_box(FIB_N)),
            ToString::to_string,
        ),
    ];
    print_report(
        "rust",
        "native Rust (same rustc and profile as Morrow)",
        &samples,
    );
}
