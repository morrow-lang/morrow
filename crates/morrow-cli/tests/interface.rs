//! End-to-end tests for `morrow interface from-mcp` and `morrow interface from-json-schema`,
//! and for the agent-triage example built on the generated interface.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn example(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-interface")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn morrow(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(args)
        .output()
        .expect("spawn morrow binary")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[track_caller]
fn assert_exit(out: &Output, code: i32) {
    assert_eq!(
        out.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        stdout(out),
        stderr(out)
    );
}

fn lib() -> String {
    format!("mcp_tools={}", example("mcp_tools.mr"))
}

#[test]
fn checked_in_example_interface_is_up_to_date() {
    let out = morrow(&[
        "interface",
        "from-mcp",
        &example("mcp_tools.json"),
        "--expect",
        "triage",
        "--check",
        &example("mcp_tools.mr"),
    ]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "");
    // Lossy and unenforced mappings are reported on stderr, with their JSON pointer.
    let err = stderr(&out);
    assert!(err.contains("warning: MCP tool `delete_database` has no `outputSchema`"));
    assert!(err.contains("at JSON pointer `/tools/0/inputSchema/properties/ticket_id`"));

    let out = morrow(&[
        "interface",
        "from-mcp",
        &example("mcp_tools.json"),
        "--expect",
        "triage",
    ]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        fs::read_to_string(example("mcp_tools.mr")).unwrap()
    );
}

#[test]
fn agent_triage_example_checks_tests_and_never_reaches_delete() {
    let lib = lib();
    let script = example("agent_triage.mr");
    let out = morrow(&["check", "--lib", &lib, &script]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "ok: agent_triage (2 modules)\n");

    let out = morrow(&["test", "--lib", &lib, &script]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).ends_with("\ntest result: ok. 4 passed; 0 failed\n"),
        "{}",
        stdout(&out)
    );

    let out = morrow(&["reach", "--lib", &lib, &script, "triage"]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "mcp_tools.list_orders\nmcp_tools.post_reply\nmcp_tools.read_ticket\n"
    );

    for path in [script, example("mcp_tools.mr")] {
        let out = morrow(&["fmt", "--check", &path]);
        assert_exit(&out, 0);
    }
}

#[test]
fn check_detects_drift() {
    let dir = scratch("check_detects_drift");
    let iface = dir.join("tools.mr");
    let iface = iface.to_str().unwrap();
    let input = example("mcp_tools.json");

    let out = morrow(&["interface", "from-mcp", &input, "--out", iface]);
    assert_exit(&out, 0);
    let out = morrow(&["interface", "from-mcp", &input, "--check", iface]);
    assert_exit(&out, 0);

    // A hand edit drifts from the schema.
    let text = fs::read_to_string(iface).unwrap();
    fs::write(iface, text.replace("limit: Int = 10", "limit: Int = 20")).unwrap();
    let out = morrow(&["interface", "from-mcp", &input, "--check", iface]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("is out of date"), "{}", stderr(&out));
    assert!(stderr(&out).contains("first difference on line"));

    // So does a schema change: a new tool appears in the generated interface.
    fs::write(iface, &text).unwrap();
    let changed = dir.join("tools.json");
    let json = fs::read_to_string(&input).unwrap().replacen(
        "\"tools\": [",
        "\"tools\": [{\"name\": \"escalate\", \"inputSchema\": {\"type\": \"object\"}},",
        1,
    );
    fs::write(&changed, json).unwrap();
    let out = morrow(&[
        "interface",
        "from-mcp",
        changed.to_str().unwrap(),
        "--check",
        iface,
    ]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("is out of date"));

    let out = morrow(&[
        "interface",
        "from-mcp",
        &input,
        "--check",
        dir.join("missing.mr").to_str().unwrap(),
    ]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("cannot read"));
}

#[test]
fn json_schema_command_and_json_reports() {
    let dir = scratch("json_schema_command_and_json_reports");
    let schema = dir.join("ticket.schema.json");
    fs::write(
        &schema,
        r#"{"type": "object", "properties": {"id": {"type": "string"},
            "status": {"enum": ["open", "closed"]}}, "required": ["id", "status"]}"#,
    )
    .unwrap();
    let schema = schema.to_str().unwrap();

    let out = morrow(&["interface", "from-json-schema", schema, "--name", "Ticket"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("pub record Ticket {\n    id: String,\n    status: TicketStatus,\n}"));
    assert!(text.contains("pub enum TicketStatus {\n    Open,\n    Closed,\n}"));

    let out = morrow(&["interface", "from-json-schema", schema]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).contains("pub record Ticket {"),
        "file stem names the root"
    );

    let out = morrow(&["interface", "from-json-schema", "--json", schema]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(json.starts_with(
        "{\"schema_version\":1,\"ok\":true,\"types\":[\"Ticket\",\"TicketStatus\"],\
         \"functions\":[],\"warnings\":[],\"source\":\"/// Morrow host interface"
    ));

    let out_path = dir.join("gen/ticket.mr");
    let out = morrow(&[
        "interface",
        "from-json-schema",
        "--json",
        schema,
        "-o",
        out_path.to_str().unwrap(),
    ]);
    assert_exit(&out, 0);
    assert!(!stdout(&out).contains("\"source\""));
    assert!(
        fs::read_to_string(&out_path)
            .unwrap()
            .contains("pub record Ticket {")
    );
}

#[test]
fn unsupported_schemas_fail_with_a_pointer() {
    let dir = scratch("unsupported_schemas_fail_with_a_pointer");
    let tools = dir.join("tools.json");
    fs::write(
        &tools,
        r#"{"tools": [{"name": "search", "inputSchema": {"type": "object",
            "properties": {"q": {"anyOf": [{"type": "string"}, {"type": "integer"}]}}}}]}"#,
    )
    .unwrap();
    let tools = tools.to_str().unwrap();

    let out = morrow(&["interface", "from-mcp", tools]);
    assert_exit(&out, 1);
    assert_eq!(stdout(&out), "");
    let err = stderr(&out);
    assert!(
        err.contains("error: `anyOf` with 2 alternatives is not supported"),
        "{err}"
    );
    assert!(
        err.contains("at JSON pointer `/tools/0/inputSchema/properties/q`"),
        "{err}"
    );

    let out = morrow(&["interface", "from-mcp", "--json", tools]);
    assert_exit(&out, 1);
    assert!(stdout(&out).starts_with(
        "{\"schema_version\":1,\"ok\":false,\"error\":{\"pointer\":\
         \"/tools/0/inputSchema/properties/q\",\"message\":\"`anyOf` with 2"
    ));

    let bad = dir.join("bad.json");
    fs::write(&bad, "{\"tools\": [").unwrap();
    let out = morrow(&["interface", "from-mcp", bad.to_str().unwrap()]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("invalid JSON at byte"));
    assert!(stderr(&out).contains("at the document root"));
}

#[test]
fn usage_errors_exit_2() {
    let input = example("mcp_tools.json");
    for (args, message) in [
        (vec!["interface"], "missing interface command"),
        (
            vec!["interface", "from-openapi", &input],
            "unknown interface command",
        ),
        (vec!["interface", "from-mcp"], "missing input file"),
        (
            vec!["interface", "from-mcp", &input, "--name", "X"],
            "`--name` only applies to `morrow interface from-json-schema`",
        ),
        (
            vec!["interface", "from-json-schema", &input, "--expect", "run"],
            "`--expect` only applies to `morrow interface from-mcp`",
        ),
        (
            vec![
                "interface",
                "from-mcp",
                &input,
                "--out",
                "a.mr",
                "--check",
                "b.mr",
            ],
            "`--out` and `--check` cannot be combined",
        ),
        (
            vec!["interface", "from-mcp", &input, "--bogus"],
            "unknown option `--bogus`",
        ),
    ] {
        let out = morrow(&args);
        assert_exit(&out, 2);
        assert!(stderr(&out).contains(message), "{args:?}: {}", stderr(&out));
    }

    let out = morrow(&["interface", "--help"]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("morrow interface from-mcp <tools.json>"));
    let out = morrow(&["--help"]);
    assert!(stdout(&out).contains("interface"));
}
