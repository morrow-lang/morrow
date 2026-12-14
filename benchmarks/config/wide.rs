//! Microbenchmark for `parse_typed_json_arg` across small objects, wide maps,
//! string-heavy payloads, and hostile inputs (deep nesting, shared prefixes, duplicates).
//! Build separately for timing and allocation counts.
use morrow::{Limits, SourceSet};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::{alloc::System, fmt::Write as _, hint::black_box, time::Instant};

mod rss;

#[cfg_attr(feature = "count", global_allocator)]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

fn measure<T>(name: &str, n: u32, mut f: impl FnMut() -> T) {
    for _ in 0..3 {
        black_box(f());
    }
    let mut times = [0u128; 7];
    for time in &mut times {
        let start = Instant::now();
        for _ in 0..n {
            black_box(f());
        }
        *time = start.elapsed().as_nanos() / u128::from(n);
    }
    times.sort();
    let region = Region::new(ALLOC);
    black_box(f());
    let stats = region.change();
    println!(
        "{name:34} {:9} ns {:6} alloc {:6} realloc {:10} B",
        times[3], stats.allocations, stats.reallocations, stats.bytes_allocated
    );
}

const SOURCE: &str = r#"
pub type Port = Int where self >= 1 && self <= 65535
pub record Endpoint { port: Port = 8080, enabled: Bool = false }
pub record Options { web: Endpoint = Endpoint(), workers: List<Endpoint> = [] }
pub record Row8 {
    f0: Int, f1: Int, f2: Int, f3: Int,
    f4: Int, f5: Int, f6: Int, f7: Int,
}
pub pure fn workers(opts: Options) -> Int { opts.web.port + opts.workers.len() }
pub pure fn rows8(rows: List<Row8>) -> Int { rows.len() }
pub pure fn wide(m: Map<String, Int>) -> Int { m.len() }
pub pure fn texts(xs: List<String>) -> Int { xs.len() }
"#;

fn make_map(count: usize, prefix: &str, dup_tail: bool) -> String {
    let mut out = String::with_capacity(count * (prefix.len() + 12) + 32);
    out.push('{');
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "\"{prefix}{i}\":{i}");
    }
    if dup_tail {
        let _ = write!(out, ",\"{prefix}0\":0");
    }
    out.push('}');
    out
}

fn main() {
    let _ = Limits::default();
    let mut sources = SourceSet::new();
    sources.add("app", SOURCE).unwrap();
    let p = morrow::compile(&sources, "app", &Default::default()).unwrap();

    let workers_ty = &p.find_export("workers").unwrap().1.sig.params[0];
    let rows8_ty = &p.find_export("rows8").unwrap().1.sig.params[0];
    let wide_ty = &p.find_export("wide").unwrap().1.sig.params[0];
    let texts_ty = &p.find_export("texts").unwrap().1.sig.params[0];

    println!("=== small objects (2-field workers, matches main.rs) ===");
    for (count, n) in [(0usize, 2000u32), (64, 100), (1024, 10)] {
        let item = r#"{"port":443,"enabled":false}"#;
        let json = format!(
            r#"{{"web":{item},"workers":[{}]}}"#,
            vec![item; count].join(",")
        );
        measure(&format!("workers {count}"), n, || {
            morrow::parse_typed_json_arg(&p, workers_ty, &json).unwrap()
        });
    }

    println!("=== small objects (8-field records x 1024) ===");
    {
        let item = r#"{"f0":0,"f1":1,"f2":2,"f3":3,"f4":4,"f5":5,"f6":6,"f7":7}"#;
        let json = format!("[{}]", vec![item; 1024].join(","));
        measure("rows8 1024", 10, || {
            morrow::parse_typed_json_arg(&p, rows8_ty, &json).unwrap()
        });
    }

    println!("=== wide Map<String, Int> ===");
    for (count, n) in [
        (16usize, 500u32),
        (64, 200),
        (256, 50),
        (1024, 10),
        (4096, 3),
        (16384, 1),
    ] {
        let json = make_map(count, "k", false);
        measure(&format!("wide_map {count}"), n, || {
            morrow::parse_typed_json_arg(&p, wide_ty, &json).unwrap()
        });
    }

    println!("=== adversarial wide Map<String, Int> (64B shared prefix) ===");
    let prefix = "p".repeat(64);
    for (count, n) in [(1024usize, 5u32), (4096, 2)] {
        let json = make_map(count, &prefix, false);
        measure(&format!("wide_prefix64 {count}"), n, || {
            morrow::parse_typed_json_arg(&p, wide_ty, &json).unwrap()
        });
    }

    println!("=== string-heavy lists (1024 x 64B) ===");
    {
        let plain = format!("\"{}\"", "a".repeat(64));
        let json_plain = format!("[{}]", vec![plain; 1024].join(","));
        measure("strings_plain 1024x64B", 20, || {
            morrow::parse_typed_json_arg(&p, texts_ty, &json_plain).unwrap()
        });

        let esc = format!("\"{}\\n\\u00e9{}\"", "a".repeat(28), "b".repeat(28));
        let json_esc = format!("[{}]", vec![esc; 1024].join(","));
        measure("strings_escaped 1024x64B", 20, || {
            morrow::parse_typed_json_arg(&p, texts_ty, &json_esc).unwrap()
        });
    }

    println!("=== hostile inputs (expected Err) ===");
    {
        let dup = make_map(4096, "k", true);
        measure("hostile_dup_tail 4096", 2, || {
            morrow::parse_typed_json_arg(&p, wide_ty, &dup).unwrap_err()
        });

        let deep_arr = "[".repeat(10_000);
        measure("hostile_deep_arr 10000", 500, || {
            morrow::parse_typed_json_arg(&p, texts_ty, &deep_arr).unwrap_err()
        });

        let deep_obj = r#"{"a":"#.repeat(10_000);
        measure("hostile_deep_obj 10000", 500, || {
            morrow::parse_typed_json_arg(&p, wide_ty, &deep_obj).unwrap_err()
        });
    }
    rss::report();
}
