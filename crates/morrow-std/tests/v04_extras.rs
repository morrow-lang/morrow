//! Exercise the pure v0.4 extras independently through the public compiler and test runner.

use morrow::{CompileOptions, Limits, SourceSet, compile_with_options, run_tests};

const MODULES: [(&str, &str); 5] = [
    ("std.kdl", include_str!("../std/kdl.mr")),
    ("std.duration", include_str!("../std/duration.mr")),
    ("std.size", include_str!("../std/size.mr")),
    ("std.net", include_str!("../std/net.mr")),
    ("std.url", include_str!("../std/url.mr")),
];

#[test]
fn each_module_is_pure_and_passes_its_tests() -> Result<(), String> {
    let options = CompileOptions {
        include_tests: true,
        ..CompileOptions::default()
    };
    for (name, source) in MODULES {
        let mut sources = SourceSet::new();
        sources
            .add_builtin(name, source)
            .map_err(|error| format!("{name}: {error:?}"))?;
        let program = compile_with_options(&sources, name, &options)
            .map_err(|diagnostics| format!("{name}: {diagnostics:#?}"))?;
        if !program.externs.is_empty() {
            return Err(format!("{name} links externs"));
        }
        if program.tests.is_empty() {
            return Err(format!("{name} has no test blocks"));
        }
        let report = run_tests(&program, Limits::default());
        if report.failed != 0 || report.passed != program.tests.len() {
            let failures: Vec<String> = report
                .results
                .iter()
                .filter(|case| !case.passed)
                .map(|case| format!("{} -> {:?}", case.name, case.trap))
                .collect();
            return Err(format!("{name}:\n{}", failures.join("\n")));
        }
    }
    Ok(())
}
