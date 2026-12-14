//! Build separately for timing and allocation counts. Logical VM bytes are reported separately.
use morrow::{CacheEnvelope, Host, HostCtx, HostError, HostValue, Limits, Session, SourceSet};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::{alloc::System, hint::black_box, time::Instant};

mod rss;

#[cfg_attr(feature = "count", global_allocator)]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;
struct Closed;
impl Host for Closed {
    fn call(
        &mut self,
        _: u32,
        _: &[HostValue],
        _: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        Err(HostError::new("no capabilities"))
    }
}
fn measure<T>(name: &str, n: u32, mut f: impl FnMut() -> T) {
    for _ in 0..5 {
        black_box(f());
    }
    let mut times = [0; 7];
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
        "{name:30} {:9} ns {:6} alloc {:6} realloc {:10} B",
        times[3], stats.allocations, stats.reallocations, stats.bytes_allocated
    );
}

const SOURCE: &str = r#"
pub type Port = Int where self >= 1 && self <= 65535
pub record Endpoint { port: Port = 8080, enabled: Bool = false }
pub record Options { web: Endpoint = Endpoint(), workers: List<Endpoint> = [] }
pub pure fn main(opts: Options) -> Int { opts.web.port + opts.workers.len() }
pub pure fn add(x: Int) -> Int { x + 1 }
"#;
fn main() {
    let limits = Limits::default();
    let mut sources = SourceSet::new();
    sources.add("app", SOURCE).unwrap();
    let compile = || morrow::compile(&sources, "app", &Default::default()).unwrap();
    let p = compile();
    let key = morrow::source_fingerprint(&sources, "app");
    let cache = CacheEnvelope::encode(&p, key);
    println!(
        "image {} B sha256 {}",
        morrow::encode(&p).len(),
        morrow::program_sha256(&p)
    );
    measure("compile", 200, compile);
    measure("fingerprint + load", 1000, || {
        CacheEnvelope::decode(&cache, morrow::source_fingerprint(&sources, "app")).unwrap()
    });
    let mut session = Session::new(p.clone());
    measure("unrelated add", 10000, || {
        session
            .call(&mut Closed, "add", &[HostValue::Int(1)], limits)
            .unwrap()
    });
    let ty = &p.find_export("main").unwrap().1.sig.params[0];
    for (count, n) in [(0, 2000), (64, 100), (1024, 10)] {
        let item = r#"{"port":443,"enabled":false}"#;
        let json = format!(
            r#"{{"web":{item},"workers":[{}]}}"#,
            vec![item; count].join(",")
        );
        let decode = || morrow::parse_typed_json_arg(&p, ty, &json).unwrap();
        let args = [decode()];
        let call = || morrow::eval_pure_value(&p, "main", &args, limits).unwrap();
        println!("workers {count} {:?}", call().stats);
        let encode = || morrow::value_to_typed_json(&p, ty, &args[0]).unwrap();
        assert_eq!(encode(), json);
        measure("encode", n, encode);
        if count == 1024 {
            let other = json.replacen("443", "8443", 1);
            let diff = || morrow::diff_json(&json, &other).unwrap();
            assert_eq!(diff().entries.len(), 1);
            measure("diff one field", n, diff);
            measure("map descending 4096", 2, || {
                HostValue::map_from_entries(
                    (0..4096)
                        .rev()
                        .map(|k| (morrow::MapKey::Int(k), HostValue::Bool(true)))
                        .collect(),
                )
            });
        }
        measure("decode", n, decode);
        measure("eval_pure_value", n, call);
        measure("prepared session", n, || {
            session.call(&mut Closed, "main", &args, limits).unwrap()
        });
    }
    #[cfg(feature = "strict")]
    strict(&sources);
    rss::report();
}

#[cfg(feature = "strict")]
#[allow(dead_code)]
#[path = "RECIPES_PATH"]
mod recipes;

#[cfg(feature = "strict")]
fn strict(sources: &SourceSet) {
    use morrow::config::{ComposeOptions, ConfigLayer, ConfigProgram, ConfigSession};
    let compile = || ConfigProgram::compile(sources, "app", &Default::default()).unwrap();
    let p = compile();
    let mut fleet = SourceSet::new();
    fleet.add("fleet", include_str!("fleet.mr")).unwrap();
    let compile_fleet = || ConfigProgram::compile(&fleet, "fleet", &Default::default()).unwrap();
    let planner = compile_fleet();
    println!(
        "fleet image {} B sha256 {}",
        morrow::encode(planner.program()).len(),
        morrow::program_sha256(planner.program())
    );
    measure("compile fleet with metadata", 10, compile_fleet);
    measure("compile retaining sources", 200, || {
        morrow::compile_with_sources(sources, "app", &Default::default()).unwrap()
    });
    measure("compile with metadata", 200, compile);
    let mut session = ConfigSession::new(p.program().clone(), 8);
    let mut plain = ConfigSession::new(p.program().clone(), 0);
    let limits = Limits::default();
    let layer = ConfigLayer {
        name: "profile",
        json: r#"{"opts":{"web":{"port":443}}}"#,
    };
    for n in [1, 8, 64] {
        let layers = vec![layer; n];
        for explain in [None, Some("opts.web.port")] {
            let mut opts = ComposeOptions::default();
            opts.explain = explain;
            measure(
                &format!("layers {n} explain {}", explain.is_some()),
                1000,
                || p.compose("main", &layers, opts).unwrap(),
            );
        }
    }
    for (count, n) in [(0, 2000), (64, 100), (1024, 10)] {
        let json = format!(
            r#"{{"opts":{{"web":{{"port":443,"enabled":false}},"workers":[{}]}}}}"#,
            vec![r#"{"port":443,"enabled":false}"#; count].join(",")
        );
        let decode = || {
            p.compose(
                "main",
                &[ConfigLayer {
                    name: "workers",
                    json: &json,
                }],
                Default::default(),
            )
            .unwrap()
        };
        let args = decode().args;
        if count == 1024 {
            let layers = [
                ConfigLayer {
                    name: "workers",
                    json: &json,
                },
                ConfigLayer {
                    name: "profile",
                    json: r#"{"opts":{"web":{"port":80}}}"#,
                },
            ];
            measure("observe worker 1023", n, || {
                p.compose(
                    "main",
                    &layers[..1],
                    ComposeOptions::default().explain("opts.workers[1023].port"),
                )
                .unwrap()
            });
            measure("compare plans 1024", n, || {
                p.explain_layer("main", &layers, "profile", Default::default(), limits)
                    .unwrap()
            });
            // All keys differ only in the final worker. Varying the limit alone
            // would reject each candidate before comparing any argument data.
            for capacity in [0, 64] {
                let mut cache = ConfigSession::with_budget(p.program().clone(), capacity, 64 << 20);
                let mut similar = args.clone();
                let mut n = 0i64;
                let mut call = || {
                    n += 1;
                    let HostValue::Record { fields, .. } = &mut similar[0] else {
                        unreachable!()
                    };
                    let HostValue::List(workers) = &mut fields[1] else {
                        unreachable!()
                    };
                    let HostValue::Record { fields, .. } = workers.last_mut().unwrap() else {
                        unreachable!()
                    };
                    fields[0] = HostValue::Int(n);
                    cache.eval("main", &similar, limits).unwrap()
                };
                for _ in 0..64 {
                    call();
                }
                measure(&format!("common prefix capacity {capacity}"), 10, call);
                println!("retained weight {} bytes", cache.retained_bytes());
            }
        }
        measure(&format!("strict {count}"), n, decode);
        measure("pure session uncached", n, || {
            plain.eval("main", &args, limits).unwrap()
        });
        measure("pure session hit", n, || {
            session.eval("main", &args, limits).unwrap()
        });
        let mut fuel = 100_000;
        measure("pure session miss", n, || {
            fuel += 1;
            session
                .eval("main", &args, Limits { fuel, ..limits })
                .unwrap()
        });
    }
    measure("reject typo", 500, || {
        p.compose(
            "main",
            &[ConfigLayer {
                name: "bad",
                json: r#"{"opts":{"web":{"prot":0}}}"#,
            }],
            Default::default(),
        )
        .unwrap_err()
    });
    let deep = "[".repeat(10000);
    measure("reject depth", 1000, || {
        p.compose(
            "main",
            &[ConfigLayer {
                name: "bad",
                json: &deep,
            }],
            Default::default(),
        )
        .unwrap_err()
    });
    let mut src = String::from("record R0 { n: Int = 0 }\n");
    let mut input = String::from(r#"{"n":1}"#);
    for depth in 1..=16 {
        src.push_str(&format!(
            "record R{depth} {{ child: R{} = R{}() }}\n",
            depth - 1,
            depth - 1
        ));
        input = format!(r#"{{"child":{input}}}"#);
        if matches!(depth, 4 | 16) {
            let mut sources = SourceSet::new();
            sources
                .add(
                    "tree",
                    format!("{src}pub fn main(x: R{depth}) -> R{depth} {{ x }}"),
                )
                .unwrap();
            let tree = ConfigProgram::compile(&sources, "tree", &Default::default()).unwrap();
            let text = format!(r#"{{"x":{input}}}"#);
            let layers = vec![
                ConfigLayer {
                    name: "edit",
                    json: &text
                };
                8
            ];
            measure(&format!("depth {depth} x 8 layers"), 200, || {
                tree.compose("main", &layers, Default::default()).unwrap()
            });
        }
    }
    // Measure decoding separately from guest boundary checks. The unrelated
    // enum used to force every collection through the host range walker.
    let nums = (0..1024)
        .map(|i| format!(r#""k{i}":443"#))
        .collect::<Vec<_>>()
        .join(",");
    let texts = (0..1024)
        .map(|i| format!(r#""k{i}":"443""#))
        .collect::<Vec<_>>()
        .join(",");
    let list = vec!["443"; 1024].join(",");
    let mut source = SourceSet::new();
    source
        .add(
            "app",
            r#"
type Port = Int where self >= 1 && self <= 65535
type NonEmpty = String where self.byte_len() > 0
enum Entry { Open(Port), Named(NonEmpty) }
pub pure fn ports(xs:List<Port>) -> Int { xs.len() }
pub pure fn by_name(xs:Map<String,Port>) -> Int { xs.len() }
pub pure fn names(xs:Map<String,NonEmpty>) -> Int { xs.len() }
pub pure fn plain(xs:Map<String,String>) -> Int { xs.len() }
pub pure fn raw(xs:List<Int>) -> Int { xs.len() }
pub pure fn entries(xs:List<Entry>) -> Int { xs.len() }
"#,
        )
        .unwrap();
    let cfg = ConfigProgram::compile(&source, "app", &Default::default()).unwrap();
    for (name, doc) in [
        ("raw", format!("[{list}]")),
        ("ports", format!("[{list}]")),
        ("by_name", format!("{{{nums}}}")),
        ("plain", format!("{{{texts}}}")),
        ("names", format!("{{{texts}}}")),
        (
            "entries",
            format!("[{}]", vec![r#"{"Open":443}"#; 1024].join(",")),
        ),
    ] {
        let json = format!(r#"{{"xs":{doc}}}"#);
        let layers = [ConfigLayer {
            name: "input",
            json: &json,
        }];
        let compose = || {
            cfg.compose(name, &layers, ComposeOptions::default())
                .unwrap()
        };
        measure(&format!("compose {name} 1024"), 40, compose);
        if name == "ports" {
            measure("compose + evaluate ports", 40, || {
                morrow::eval_pure_value(cfg.program(), name, &compose().args, limits).unwrap()
            });
        }
    }
    for (label, declaration) in [
        (
            "manual patch",
            "record Edit { port: Option<Int> = None, enabled: Option<Bool> = None }\nimpl Edit { pure fn apply(self, base: Web) -> Web { Web(port: self.port.unwrap_or(base.port), enabled: self.enabled.unwrap_or(base.enabled)) } }",
        ),
        ("declared patch", "patch Edit for Web"),
    ] {
        let source = format!(
            "record Web {{ port: Int = 80, enabled: Bool = false }}\n{declaration}\npub pure fn main() -> Int {{ let mut base = Web()\nfor i in 0..64 {{ base = Edit(port: Some(i)).apply(base) }}\nbase.port }}"
        );
        let p = morrow::compile_single("edits", &source).unwrap();
        let mut run = Session::new(p.clone());
        let mut call = || run.call(&mut Closed, "main", &[], limits).unwrap();
        let outcome = call();
        assert_eq!(outcome.value, HostValue::Int(63));
        println!("{label} {} B {:?}", morrow::encode(&p).len(), outcome.stats);
        measure(label, 100, call);
    }
    for (kind, ty, check) in [
        ("raw", "Int", ""),
        (
            "predicate",
            "Int",
            "requires xs.all(|x| x >= 1 && x <= 65535)",
        ),
        ("wrapper", "Checked", ""),
        ("native", "Port", ""),
    ] {
        let source = format!(
            "type Port = Int where self >= 1 && self <= 65535\nrecord Checked {{ port: Port }}\npub fn main(xs: List<{ty}>) -> Int {check} {{ xs.len() }}"
        );
        let p = morrow::compile_single("ports", &source).unwrap();
        let item = if kind == "wrapper" {
            HostValue::Record {
                type_name: "Checked".into(),
                fields: vec![HostValue::Int(443)],
            }
        } else {
            HostValue::Int(443)
        };
        let args = [HostValue::List(vec![item; 1024])];
        let mut run = Session::new(p.clone());
        let mut call = || {
            run.call(
                &mut Closed,
                "main",
                &args,
                Limits {
                    fuel: 1_000_000,
                    ..limits
                },
            )
            .unwrap()
        };
        println!("{kind} {} B {:?}", morrow::encode(&p).len(), call().stats);
        measure(kind, 30, call);
    }
    measure("100 independent programs", 3, || {
        (0..100)
            .map(|id| {
                morrow::compile_single("app", &format!("pub fn main() -> Int {{ {id} }}")).unwrap()
            })
            .collect::<Vec<_>>()
    });
    let program = recipes::compile_recipes(false).unwrap();
    let base = recipes::Workspace::new("X86_64", "Linux");
    for capacity in [0, 64] {
        let mut graph = recipes::Planner::new(program.clone(), capacity).unwrap();
        measure(&format!("graph capacity {capacity}"), 30, || {
            graph.resolve(&base).unwrap()
        });
        let mut version = 0;
        measure(&format!("graph change capacity {capacity}"), 30, || {
            version += 1;
            let ws = base
                .clone()
                .pin("zlib", &format!("1.3.{version}"), &"c".repeat(64));
            let lock = graph.resolve(&ws).unwrap();
            assert_eq!(lock.reused().len(), if capacity == 0 { 0 } else { 2 });
            lock
        });
    }
}
