//! Exercise the prepared dispatch paths at instruction, fuel and memory boundaries.
#![cfg(feature = "compiler")]
#![allow(clippy::unwrap_used)]

use morrow::{FastPlan, Limits, NoopHost, Step, Vm, compile_single};

fn compare(source: &str) {
    let program = compile_single("sample", source).unwrap();
    let plan = FastPlan::compile(&program);
    let id = program.find_export("main").unwrap().0;
    let mut raw = Vm::new();
    let mut fast = Vm::new();
    let limits = Limits::default();
    let result = raw.call(&program, &mut NoopHost, id, &[], limits);
    let stats = raw.stats();
    assert_eq!(
        result,
        fast.call_planned(&program, &plan, &mut NoopHost, id, &[], limits)
    );
    for fuel in 0..=stats.fuel_used {
        let limits = Limits { fuel, ..limits };
        assert_eq!(
            raw.call(&program, &mut NoopHost, id, &[], limits),
            fast.call_planned(&program, &plan, &mut NoopHost, id, &[], limits),
            "fuel {fuel}"
        );
        assert_eq!(fast.stats(), raw.stats(), "fuel {fuel}");
    }
    for memory_bytes in 0..=stats.mem_peak {
        let limits = Limits {
            memory_bytes,
            ..limits
        };
        assert_eq!(
            raw.call(&program, &mut NoopHost, id, &[], limits),
            fast.call_planned(&program, &plan, &mut NoopHost, id, &[], limits),
            "memory {memory_bytes}"
        );
        assert_eq!(fast.stats(), raw.stats(), "memory {memory_bytes}");
    }
    for slice in [1, 2, 3, 5, 7, 11, 16, 23, 37, 61, 113, 257] {
        raw.start(&program, id, &[], limits).unwrap();
        fast.start(&program, id, &[], limits).unwrap();
        loop {
            let step = raw.resume(&program, &mut NoopHost, slice);
            assert_eq!(
                step,
                fast.resume_planned(&program, &plan, &mut NoopHost, slice),
                "slice {slice}"
            );
            assert_eq!(fast.stats(), raw.stats(), "slice {slice}");
            if !matches!(step, Ok(Step::Yielded)) {
                break;
            }
            #[cfg(feature = "snapshot")]
            assert_eq!(
                raw.snapshot(&program, None).unwrap(),
                fast.snapshot(&program, None).unwrap(),
                "slice {slice}"
            );
        }
    }
}

#[test]
fn branch_scans_aliases_and_list_updates() {
    compare(
        "pub fn main() -> List<Int> {
        let mut flags = [false, false, true, true, false, true, false, false]
        let saved = flags
        let mut hits: List<Int> = []
        for i in 0..8 {
            if flags[i] { hits.push(i) }
        }
        let mut j = 0
        while j < 8 {
            if !flags[j] { flags[j] = true }
            j += 1
        }
        if !saved[0] { hits.push(j) }
        hits
    }",
    );
}

#[test]
fn heap_strings_short_circuits_and_fields() {
    compare(
        r#"
        record Item { name: String, rank: Int }
        fn pick(a: String, b: String) -> Bool {
            let pattern = "λ*"
            let prefix = "λ"
            let suffix = "x"
            (a == b || a == prefix) && a.starts_with(prefix) && a.ends_with(suffix) && b.matches_glob(pattern)
        }
        pub fn main() -> List<Int> {
            let mut ranks: List<Int> = []
            for n in 0..4 {
                let item = Item(name: f"λ{n}x", rank: n)
                let other = f"λ{n}x"
                if pick(item.name, other) { ranks.push(-item.rank) }
                if !pick(item.name, "x") { ranks.push(item.rank) }
            }
            ranks
        }
    "#,
    );
}

#[test]
fn short_circuit_comparisons_keep_the_boolean_on_the_taken_path() {
    compare(
        "pub fn main() -> List<Bool> {
        let mut results: List<Bool> = []
        for n in [-65536, -4, 0, 1, 443, 65535, 65536] {
            results.push(n >= 1 && n <= 65535)
            results.push(n < 0 || n >= 65535)
            results.push(n > 65535 || n < 1)
        }
        results
    }",
    );
}

#[test]
fn batched_list_writes_stop_at_the_last_safe_iteration() {
    compare(
        "pub fn main() -> List<Int> {
            let mut out: List<Int> = []
            let max = 9223372036854775807
            for i in (max - 4)..=max { out.push(i) }
            out
        }",
    );
    compare(
        "pub fn main() -> List<Int> {
            let mut xs = [1, 2, 3, 4, 5]
            let mut j = 1
            while j < 10 {
                xs[j] = 7
                j += 2
            }
            xs
        }",
    );
}
