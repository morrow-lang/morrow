//! `morrow`: check, format, compile, run, test, compare, explore, inspect, replay, profile, fix, explain, and disassemble
//! Morrow scripts, evaluate pure configs, generate typed host bindings and host interfaces,
//! scaffold host applications that embed Morrow, and serve the language server and the
//! time-travel debug adapter.

mod args;
mod bindgen;
mod commands;
mod config_cmd;
mod dap;
mod debug_cmd;
mod explain;
mod explore_cmd;
mod fix;
mod impact_cmd;
mod init;
mod interface_cmd;
mod profile_cmd;
mod repl;
mod replay_diff_cmd;
mod report;
mod skills;
mod sys;

use std::process::ExitCode;

use args::{Command, MAIN_HELP};
use report::Failure;

fn main() -> ExitCode {
    let mut argv = Vec::new();
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(arg) => argv.push(arg),
            Err(raw) => {
                report::stderr(&format!(
                    "error: argument {} is not valid UTF-8\n",
                    raw.display()
                ));
                return ExitCode::from(2);
            }
        }
    }
    let command = match args::parse(argv) {
        Ok(command) => command,
        Err(err) => {
            report::stderr(&format!("{err}\n"));
            return ExitCode::from(2);
        }
    };
    let json = command.wants_json();
    let result = match &command {
        Command::Help(None) => report::stdout(MAIN_HELP),
        Command::Help(Some(sub)) => report::stdout(sub.help()),
        Command::Version => report::stdout(concat!("morrow ", env!("CARGO_PKG_VERSION"), "\n")),
        Command::Check(a) => commands::check(a),
        Command::Fmt(a) => commands::fmt(a),
        Command::Compile(a) => commands::compile(a),
        Command::Run(a) => commands::run(a),
        Command::Disasm(a) => commands::disasm(a),
        Command::Test(a) => commands::test(a),
        Command::TestReplay(a) => replay_diff_cmd::test_replay(a),
        Command::Compare(a) => explore_cmd::compare(a),
        Command::Explore(a) => explore_cmd::explore(a),
        Command::Schema(a) => commands::schema(a),
        Command::Reach(a) => commands::reach(a),
        Command::Replay(a) => a.fork.as_ref().map_or_else(
            || commands::replay(a),
            |fork| debug_cmd::replay_fork(a, fork),
        ),
        Command::ReplayDiff(a) => replay_diff_cmd::replay_diff(a),
        Command::Impact(a) => impact_cmd::impact(a),
        Command::Profile(a) => profile_cmd::profile(a),
        Command::ProfileDiff(a) => profile_cmd::profile_diff(a),
        Command::Resume(a) => commands::resume(a),
        Command::Fix(a) => fix::fix(a),
        Command::Explain(a) => explain::explain(a),
        Command::Bindgen(a) => bindgen::bindgen(a),
        Command::Interface(a) => interface_cmd::interface(a),
        Command::Config(a) => config_cmd::config(a),
        Command::Repl(a) => repl::repl(a),
        Command::Skills(a) => skills::skills(a),
        Command::Init(a) => init::init(a),
        Command::Lsp => commands::lsp(),
        Command::Dap => dap::serve(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Reported) => ExitCode::FAILURE,
        Err(Failure::Exit(code)) => ExitCode::from(code),
        Err(Failure::Error(message)) => {
            if json {
                // Best effort: stdout itself may be the thing that failed.
                let _ = report::stdout(&report::error_json(&message));
            } else {
                report::stderr(&format!("error: {message}\n"));
            }
            ExitCode::FAILURE
        }
    }
}
