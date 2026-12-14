//! See session.sh. The allocator counts native allocations separately from logical VM bytes.
use morrow::{
    CompileLimits, FastPlan, Host, HostCtx, HostError, HostReply, HostValue, Limits, Outcome,
    Program, Recorder, SourceSet, Step, Vm, compile, program_sha256,
};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::{alloc::System, hint::black_box, time::Instant};

#[global_allocator]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const LIMITS: Limits = Limits {
    fuel: 2_000_000,
    memory_bytes: 32 << 20,
    call_depth: 128,
};

struct DeferAll;
impl Host for DeferAll {
    fn call(
        &mut self,
        _: u32,
        _: &[HostValue],
        _: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        Err(HostError::new("defer"))
    }
    fn call_step(
        &mut self,
        _: u32,
        _: &[HostValue],
        _: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        Ok(HostReply::Pending)
    }
}

fn make_choices(prefix: &str, ids: &[&str]) -> HostValue {
    HostValue::List(
        ids.iter()
            .enumerate()
            .map(|(i, id)| HostValue::Record {
                type_name: "editor.AppearanceChoice".into(),
                fields: vec![
                    HostValue::String((*id).into()),
                    HostValue::String(format!("{prefix} {id}")),
                    HostValue::String(format!("Detail for {id}")),
                    HostValue::Bool(i == 0),
                    HostValue::Bool(false),
                    HostValue::Bool(false),
                ],
            })
            .collect(),
    )
}

fn make_state() -> HostValue {
    HostValue::Record {
        type_name: "editor.StateEnvelope".into(),
        fields: vec![HostValue::Int(1), HostValue::String("{}".into())],
    }
}

fn make_event() -> HostValue {
    HostValue::Variant {
        type_name: "editor.Event".into(),
        variant_name: "Action".into(),
        fields: vec![HostValue::Record {
            type_name: "editor.Action".into(),
            fields: vec![
                HostValue::String("focus".into()),
                HostValue::Int(2),
                HostValue::String(String::new()),
            ],
        }],
    }
}

fn measure<T>(name: &str, count: usize, mut run: impl FnMut() -> T) {
    for _ in 0..5 {
        black_box(run());
    }
    let mut samples = [0.0; 7];
    for ns in &mut samples {
        let start = Instant::now();
        for _ in 0..count {
            black_box(run());
        }
        *ns = start.elapsed().as_nanos() as f64 / count as f64;
    }
    samples.sort_by(f64::total_cmp);
    let region = Region::new(ALLOC);
    black_box(run());
    let stats = region.change();
    println!(
        "{name:28} {:10.1} ns {:6} allocations {:4} reallocations {:9} bytes",
        samples[3], stats.allocations, stats.reallocations, stats.bytes_allocated
    );
}

struct Data {
    themes: HostValue,
    keys: HostValue,
}
impl Data {
    fn answer(&self, program: &Program, index: u32, args: &[HostValue]) -> HostValue {
        match program.externs[index as usize].qualified_name.as_str() {
            "editor.appearance" => match args.first() {
                Some(HostValue::String(s)) if s == "theme" => self.themes.clone(),
                Some(HostValue::String(s)) if s == "keymap" => self.keys.clone(),
                _ => panic!("unexpected appearance arguments"),
            },
            "editor.focus_pane" => HostValue::Bool(true),
            name => panic!("unexpected call to {name}"),
        }
    }
}

fn recorded(
    program: &Program,
    export: &str,
    args: &[HostValue],
    data: &Data,
    vm: &mut Vm,
    always: bool,
) -> (Outcome, Option<String>, usize) {
    let mut rec = Recorder::new(program, export, args, LIMITS).unwrap();
    rec.start(vm).unwrap();
    let mut calls = 0;
    loop {
        match rec.resume(vm, &mut DeferAll, 20_000).unwrap() {
            Step::Done(o) => return (o, always.then(|| rec.finish().unwrap().to_json()), calls),
            Step::Yielded => {}
            Step::HostCall(call) => {
                calls += 1;
                rec.provide(vm, Ok(data.answer(program, call.extern_idx, &call.args)), 0)
                    .unwrap();
            }
        }
    }
}

fn main() {
    let data = Data {
        themes: make_choices(
            "Theme",
            &[
                "zeile-dark",
                "zeile-light",
                "tokyo-night",
                "gruvbox",
                "catppuccin",
                "nord",
            ],
        ),
        keys: make_choices(
            "Keymap",
            &["helix", "neovim", "doom", "emacs", "vscode", "zed"],
        ),
    };
    measure("clone six typed choices", 5000, || data.themes.clone());
    for (export, source, args, count, calls) in [
        (
            "view",
            include_str!("zeile_start.mr"),
            vec![make_state()],
            150,
            2,
        ),
        (
            "update",
            include_str!("buffers.mr"),
            vec![make_state(), make_event()],
            1500,
            1,
        ),
        (
            "small",
            "pub fn small(i: Int) -> Int { i + 1 }",
            vec![HostValue::Int(41)],
            10000,
            0,
        ),
    ] {
        println!("\n{export}");
        let mut sources = SourceSet::new();
        sources.add("editor", include_str!("editor.mr")).unwrap();
        sources.add("main", source).unwrap();
        let build = || compile(&sources, "main", &CompileLimits::default()).unwrap();
        measure("compile", 3, build);
        let program = build();
        measure("prepare plan", 20, || FastPlan::compile(&program));
        measure("hash image", 20, || program_sha256(&program));
        measure("new recorder", count, || {
            Recorder::new(&program, export, &args, LIMITS).unwrap()
        });
        measure("new VM, start and cancel", count, || {
            let mut vm = Vm::new();
            vm.start(
                &program,
                program.find_export(export).unwrap().0,
                &args,
                LIMITS,
            )
            .unwrap();
            vm.cancel();
        });
        let mut vm = Vm::new();
        let expected = recorded(&program, export, &args, &data, &mut vm, true);
        assert_eq!(expected.2, calls);
        if export == "small" {
            assert_eq!(expected.0.value, HostValue::Int(42));
        }
        if export == "update" {
            assert_eq!(expected.0.value, args[0]);
        }
        if export == "view" {
            assert!(
                matches!(&expected.0.value, HostValue::Record{type_name,..} if type_name == "editor.PluginView")
            );
        }
        println!("{calls} host calls, {:?}", expected.0.stats);
        measure("reuse VM without recording", count, || {
            vm.start(
                &program,
                program.find_export(export).unwrap().0,
                &args,
                LIMITS,
            )
            .unwrap();
            loop {
                match vm.resume(&program, &mut DeferAll, 20_000).unwrap() {
                    Step::Done(o) => break o,
                    Step::Yielded => {}
                    Step::HostCall(call) => vm
                        .provide(
                            &program,
                            Ok(data.answer(&program, call.extern_idx, &call.args)),
                            0,
                        )
                        .unwrap(),
                }
            }
        });
        for always in [false, true] {
            println!("capture {}", if always { "always" } else { "on failure" });
            measure("fresh VM and recorder", count, || {
                recorded(&program, export, &args, &data, &mut Vm::new(), always)
            });
            measure("reuse VM only", count, || {
                recorded(&program, export, &args, &data, &mut vm, always)
            });
            #[cfg(feature = "session")]
            {
                use morrow::{Session, TranscriptCapture};
                let mut session = Session::new(program.clone());
                let capture = if always {
                    TranscriptCapture::Always
                } else {
                    TranscriptCapture::OnFailure
                };
                let mut run = || {
                    let mut invocation = session
                        .invoke(export, &args, LIMITS)
                        .unwrap()
                        .capture(capture);
                    invocation.start().unwrap();
                    let mut calls = 0;
                    loop {
                        match invocation.resume(&mut DeferAll, 20_000).unwrap() {
                            Step::Done(o) => {
                                break (
                                    o,
                                    invocation.into_transcript().map(|t| t.to_json()),
                                    calls,
                                );
                            }
                            Step::Yielded => {}
                            Step::HostCall(call) => {
                                calls += 1;
                                invocation
                                    .provide(
                                        Ok(data.answer(&program, call.extern_idx, &call.args)),
                                        0,
                                    )
                                    .unwrap();
                            }
                        }
                    }
                };
                let actual = run();
                assert_eq!(actual.0.value, expected.0.value);
                assert_eq!(actual.0.stats, expected.0.stats);
                assert_eq!(actual.2, expected.2);
                assert_eq!(
                    actual.1.as_ref(),
                    if always { expected.1.as_ref() } else { None }
                );
                measure("warm session", count, run);
            }
        }
    }
}
