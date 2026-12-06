use std::process::ExitCode;

fn main() -> ExitCode {
    let limits = morrow::CompileLimits::default();
    let _ = morrow_syntax::lex(morrow::SourceId(0), "", &mut Vec::new());
    println!(
        "morrow v0.1.0 (max source {} bytes)",
        limits.max_source_bytes
    );
    ExitCode::SUCCESS
}
