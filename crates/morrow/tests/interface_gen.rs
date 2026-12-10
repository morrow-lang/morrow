//! Offline MCP and JSON Schema interface generation: round trips through the compiler and the
//! formatter, deterministic naming, and clean rejection of unsupported schemas.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use morrow::{
    CompileOptions, InterfaceError, McpOptions, ReturnStyle, SchemaOptions, SourceSet,
    compile_with_sources, format_source, interface_from_json_schema, interface_from_mcp,
};

/// Compile `iface` as module `tools`, imported by a guest that calls nothing, and as a root.
#[track_caller]
fn assert_compiles(iface: &str) {
    let mut sources = SourceSet::new();
    sources.add("tools", iface).unwrap();
    sources
        .add(
            "guest",
            "import tools\n\npub fn main() -> Int {\n    1\n}\n",
        )
        .unwrap();
    let options = CompileOptions::default();
    if let Err(err) = compile_with_sources(&sources, "guest", &options) {
        panic!("generated interface does not compile:\n{err}\n---\n{iface}");
    }
    let mut root = SourceSet::new();
    root.add("tools", iface).unwrap();
    if let Err(err) = compile_with_sources(&root, "tools", &options) {
        panic!("generated interface does not compile as a root:\n{err}\n---\n{iface}");
    }
}

#[track_caller]
fn assert_formatted(iface: &str) {
    let formatted = format_source(iface).unwrap_or_else(|d| panic!("{d:?}\n---\n{iface}"));
    assert_eq!(
        formatted, iface,
        "generated interface is not `morrow fmt`-clean"
    );
}

#[track_caller]
fn mcp(json: &str) -> String {
    let generated =
        interface_from_mcp(json, &McpOptions::default()).unwrap_or_else(|err| panic!("{err}"));
    assert_compiles(&generated.source);
    assert_formatted(&generated.source);
    generated.source
}

#[track_caller]
fn schema(json: &str, root: Option<&str>) -> String {
    let options = SchemaOptions {
        root_name: root.map(str::to_owned),
        source_name: Some(String::from("schema.json")),
    };
    let generated =
        interface_from_json_schema(json, &options).unwrap_or_else(|err| panic!("{err}"));
    assert_compiles(&generated.source);
    assert_formatted(&generated.source);
    generated.source
}

#[track_caller]
fn mcp_err(json: &str) -> InterfaceError {
    match interface_from_mcp(json, &McpOptions::default()) {
        Ok(generated) => panic!("expected an error, got:\n{}", generated.source),
        Err(err) => err,
    }
}

#[track_caller]
fn schema_err(json: &str) -> InterfaceError {
    match interface_from_json_schema(json, &SchemaOptions::default()) {
        Ok(generated) => panic!("expected an error, got:\n{}", generated.source),
        Err(err) => err,
    }
}

const EXAMPLE: &str = include_str!("../../../examples/mcp_tools.json");
const EXAMPLE_IFACE: &str = include_str!("../../../examples/mcp_tools.mr");

#[test]
fn example_fixture_matches_checked_in_interface() {
    let options = McpOptions {
        expect: Some(String::from("triage")),
        source_name: Some(String::from("mcp_tools.json")),
        ..McpOptions::default()
    };
    let generated = interface_from_mcp(EXAMPLE, &options).unwrap();
    assert_eq!(generated.source, EXAMPLE_IFACE);
    assert_compiles(&generated.source);
    assert_formatted(&generated.source);
    let names: Vec<&str> = generated
        .functions
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "delete_database",
            "list_orders",
            "post_reply",
            "read_ticket"
        ]
    );
    assert!(generated.source.contains(
        "pub extern fn read_ticket(ticket_id: String) -> Result<ReadTicketOutput, String>"
    ));
    assert!(
        generated
            .source
            .contains("expect pub fn triage(task: String) -> Result<String, String>")
    );
    // The one lossy mapping is reported, never silent.
    assert!(generated.warnings.iter().any(|w| w.pointer == "/tools/3"
        && w.message.contains("no `outputSchema`")
        && w.message.contains("`String`")));
    assert!(
        generated
            .warnings
            .iter()
            .any(|w| w.pointer == "/tools/0/inputSchema/properties/ticket_id"
                && w.message.contains("`pattern`"))
    );
}

#[test]
fn mcp_wrappers_and_bare_arrays_are_accepted() {
    let tool = r#"{"name": "ping", "inputSchema": {"type": "object"}}"#;
    let a = mcp(&format!(r#"{{"tools": [{tool}]}}"#));
    let b = mcp(&format!(
        r#"{{"jsonrpc": "2.0", "id": 1, "result": {{"tools": [{tool}], "nextCursor": null}}}}"#
    ));
    let c = mcp(&format!("[{tool}]"));
    assert_eq!(a, b);
    assert_eq!(a, c);
    assert!(a.contains("pub extern fn ping() -> Result<String, String>"));
}

#[test]
fn output_is_independent_of_tool_order() {
    let one = r#"{"name": "b_tool", "inputSchema": {"type": "object", "properties": {"x": {"type": "integer"}}, "required": ["x"]}}"#;
    let two = r#"{"name": "a_tool", "inputSchema": {"type": "object", "properties": {"y": {"type": "number"}}}}"#;
    let forward = mcp(&format!("[{one}, {two}]"));
    let backward = mcp(&format!("[{two}, {one}]"));
    assert_eq!(forward, backward);
    let a = forward.find("pub extern fn a_tool").unwrap();
    let b = forward.find("pub extern fn b_tool").unwrap();
    assert!(a < b);
    assert!(forward.contains("pub extern fn b_tool(x: Int) -> Result<String, String>"));
    assert!(forward.contains("pub extern fn a_tool(input: AToolInput)"));
    assert!(forward.contains("    y: Option<Float> = None,"));
}

#[test]
fn direct_returns_and_renamed_tools() {
    let json = r#"[
        {"name": "github.createIssue", "description": "Open an issue.",
         "inputSchema": {"type": "object",
            "properties": {"repoName": {"type": "string", "description": "owner/name"},
                           "type": {"type": "string"}},
            "required": ["repoName", "type"]},
         "outputSchema": {"type": "object", "properties": {"number": {"type": "integer"}},
            "required": ["number"]}},
        {"name": "github-create-issue", "inputSchema": {"type": "object"}}
    ]"#;
    let options = McpOptions {
        returns: ReturnStyle::Direct,
        ..McpOptions::default()
    };
    let generated = interface_from_mcp(json, &options).unwrap();
    assert_compiles(&generated.source);
    assert_formatted(&generated.source);
    let text = &generated.source;
    assert!(
        text.contains("pub extern fn github_create_issue() -> String"),
        "{text}"
    );
    assert!(text.contains(
        "pub extern fn github_create_issue_2(repo_name: String, type_: String) -> \
         GithubCreateIssueOutput"
    ));
    assert!(text.contains("/// MCP tool: `github.createIssue`."));
    assert!(text.contains("/// - `repo_name`: owner/name (JSON name `repoName`)"));
    assert!(text.contains("/// - `type_`: (JSON name `type`)"));
    assert_eq!(generated.functions[1].tool, "github.createIssue");
}

#[test]
fn json_schema_records_enums_maps_and_defaults() {
    let json = r##"{
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Deploy config",
        "description": "How a service is deployed.",
        "type": "object",
        "properties": {
            "service": {"type": "string"},
            "replicas": {"type": "integer", "default": 2},
            "ratio": {"type": "number", "default": 1},
            "env": {"type": "object", "additionalProperties": {"type": "string"}, "default": {}},
            "labels": {"type": "object", "additionalProperties": {"type": "integer"},
                       "default": {"tier": 1}},
            "regions": {"type": "array", "items": {"$ref": "#/$defs/Region"},
                        "default": ["eu-west"]},
            "owner": {"type": ["string", "null"]},
            "canary": {"$ref": "#/$defs/Canary", "default": {"percent": 5}},
            "notes": {"anyOf": [{"type": "string"}, {"type": "null"}], "default": "n/a"},
            "mode": {"enum": ["in_progress", "done", null]},
            "quote": {"type": "string", "default": "say \"hi\"\n"}
        },
        "required": ["service", "owner"],
        "$defs": {
            "Region": {"type": "string", "enum": ["eu-west", "us-east", "1st"]},
            "Canary": {
                "type": "object",
                "properties": {
                    "percent": {"type": "integer"},
                    "enabled": {"type": "boolean", "default": true}
                },
                "required": ["percent"]
            },
            "Unused": {"type": "object", "properties": {"x": {"type": "boolean"}},
                       "required": ["x"]},
            "Email": {"type": "string", "format": "email"}
        }
    }"##;
    let text = schema(json, None);
    for expected in [
        "/// How a service is deployed.\npub record DeployConfig {",
        "    service: String,\n",
        "    replicas: Int = 2,\n",
        "    ratio: Float = 1.0,\n",
        "    env: Map<String, String> = [:],\n",
        "    labels: Map<String, Int> = [\"tier\": 1],\n",
        "    regions: List<Region> = [Region::EuWest],\n",
        "    owner: Option<String>,\n",
        "    canary: Canary = Canary(percent: 5),\n",
        "    notes: Option<String> = Some(\"n/a\"),\n",
        "    mode: Option<DeployConfigMode> = None,\n",
        "    quote: String = \"say \\\"hi\\\"\\n\",\n",
        "    enabled: Bool = true,\n",
        "pub enum Region {\n    EuWest,\n    UsEast,\n    V1st,\n}",
        "/// JSON values: `in_progress` = InProgress, `done` = Done.\npub enum DeployConfigMode",
        "pub record Unused {\n    x: Bool,\n}",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
    // Plain string aliases get no declaration of their own.
    assert!(!text.contains("Email"));
    // Same input, same output.
    assert_eq!(text, schema(json, None));
}

#[test]
fn json_schema_root_naming() {
    let json = r#"{"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]}"#;
    assert!(schema(json, Some("Settings")).contains("pub record Settings {"));
    let generated = interface_from_json_schema(
        json,
        &SchemaOptions {
            root_name: None,
            source_name: Some(String::from("dir/my-config.schema.json")),
        },
    )
    .unwrap();
    assert!(generated.source.contains("pub record MyConfig {"));
    assert!(schema(json, None).contains("pub record Schema {"));
    let defs_only = r#"{"definitions": {"point": {"type": "object",
        "properties": {"x": {"type": "number"}, "y": {"type": "number"}},
        "required": ["x", "y"]}}}"#;
    assert!(
        schema(defs_only, None).contains("pub record Point {\n    x: Float,\n    y: Float,\n}")
    );
}

#[test]
fn names_are_deduplicated_and_reused() {
    // Two tools with an identical `$defs/Address` share one record; a different one is renamed.
    let address =
        r#"{"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}"#;
    let other =
        r#"{"type": "object", "properties": {"zip": {"type": "string"}}, "required": ["zip"]}"#;
    let tool = |name: &str, def: &str| {
        format!(
            r##"{{"name": "{name}", "inputSchema": {{"type": "object",
                "properties": {{"to": {{"$ref": "#/$defs/Address"}}}}, "required": ["to"],
                "$defs": {{"Address": {def}}}}}}}"##
        )
    };
    let text = mcp(&format!(
        "[{}, {}, {}]",
        tool("a", address),
        tool("b", address),
        tool("c", other)
    ));
    assert!(text.contains("pub extern fn a(to: Address)"));
    assert!(text.contains("pub extern fn b(to: Address)"));
    assert!(text.contains("pub extern fn c(to: Address2)"));
    assert_eq!(text.matches("pub record Address {").count(), 1);

    // Field names that collide after snake_casing get a suffix; keywords get `_`.
    let text = schema(
        r#"{"title": "Row", "type": "object",
            "properties": {"fooBar": {"type": "string"}, "foo_bar": {"type": "string"},
                           "match": {"type": "boolean"}, "Result": {"type": "integer"}},
            "required": ["fooBar", "foo_bar", "match", "Result"]}"#,
        None,
    );
    assert!(text.contains("    foo_bar: String,\n"), "{text}");
    assert!(text.contains("    foo_bar_2: String,\n"), "{text}");
    assert!(text.contains("    match_: Bool,\n"), "{text}");
    assert!(text.contains("    result: Int,\n"), "{text}");
}

#[test]
fn expect_contract_is_emitted() {
    let options = McpOptions {
        returns: ReturnStyle::Direct,
        expect: Some(String::from("run")),
        source_name: None,
    };
    let generated = interface_from_mcp(r#"[{"name": "t", "inputSchema": {}}]"#, &options).unwrap();
    assert_compiles(&generated.source);
    assert_formatted(&generated.source);
    assert!(
        generated
            .source
            .ends_with("expect pub fn run(task: String) -> String\n")
    );
    let bad = McpOptions {
        expect: Some(String::from("match")),
        ..McpOptions::default()
    };
    assert!(interface_from_mcp("[]", &bad).is_err());
}

#[test]
fn recursive_refs_are_rejected() {
    let err = schema_err(
        r##"{"$ref": "#/$defs/Node", "$defs": {"Node": {"type": "object",
            "properties": {"children": {"type": "array", "items": {"$ref": "#/$defs/Node"}}}}}}"##,
    );
    assert_eq!(err.pointer, "/$defs/Node/properties/children/items");
    assert!(err.message.contains("recursive `$ref` cycle"), "{err}");
    assert!(
        err.message.contains("#/$defs/Node -> #/$defs/Node"),
        "{err}"
    );

    // Mutual recursion through two definitions, and a reference back to the root.
    let err = schema_err(
        r##"{"$defs": {
            "A": {"type": "object", "properties": {"b": {"$ref": "#/$defs/B"}}},
            "B": {"type": "object", "properties": {"a": {"$ref": "#/$defs/A"}}}}}"##,
    );
    assert!(
        err.message.contains("#/$defs/A -> #/$defs/B -> #/$defs/A"),
        "{err}"
    );
    let err = mcp_err(
        r##"[{"name": "t", "inputSchema": {"type": "object",
            "properties": {"self": {"$ref": "#"}}}}]"##,
    );
    assert_eq!(err.pointer, "/0/inputSchema/properties/self");
    assert!(err.message.contains("recursive"), "{err}");
}

#[test]
fn unions_are_rejected_except_nullable() {
    let cases = [
        (
            r#"{"title": "X", "type": "object", "properties": {"v": {"anyOf": [{"type": "string"}, {"type": "integer"}]}}}"#,
            "/properties/v",
            "`anyOf` with 2 alternatives is not supported",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"v": {"oneOf": [{"type": "string"}, {"type": "integer"}, {"type": "null"}]}}}"#,
            "/properties/v",
            "`oneOf` with 3 alternatives",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"v": {"type": ["string", "integer"]}}}"#,
            "/properties/v",
            "union type [\"string\", \"integer\"]",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"v": {"allOf": [{"type": "string"}, {"minLength": 1}]}}}"#,
            "/properties/v",
            "`allOf` with several schemas",
        ),
    ];
    for (json, pointer, message) in cases {
        let err = schema_err(json);
        assert_eq!(err.pointer, pointer, "{json}");
        assert!(err.message.contains(message), "{err}");
    }
}

#[test]
fn other_unsupported_constructs_are_rejected() {
    let cases = [
        (r#"{"title": "X", "type": "object"}"#, "", "open object"),
        (
            r#"{"title": "X", "type": "object", "additionalProperties": true}"#,
            "",
            "open object",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"m": {"type": "object", "additionalProperties": true}}}"#,
            "/properties/m",
            "open object",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"k": {"const": "a"}}}"#,
            "/properties/k",
            "`const` is not supported",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"t": {"type": "array", "items": [{"type": "string"}]}}}"#,
            "/properties/t",
            "tuple arrays",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"n": {"enum": [1, 2]}}}"#,
            "/properties/n",
            "`enum` values must be strings",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"a": {}}}"#,
            "/properties/a",
            "accepts any JSON value",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"a": {"type": "array"}}}"#,
            "/properties/a",
            "without `items`",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"a": {"$ref": "other.json#/x"}}}"#,
            "/properties/a",
            "only local `$ref`s",
        ),
        (
            r##"{"title": "X", "type": "object", "properties": {"a": {"$ref": "#/$defs/Missing"}}}"##,
            "/properties/a",
            "does not exist",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"a": {"type": "integer", "default": "x"}}}"#,
            "/properties/a/default",
            "does not fit",
        ),
        (
            r#"{"title": "X", "type": "object", "properties": {"a": {"type": "string"}}, "required": ["b"]}"#,
            "",
            "required property `b`",
        ),
        (
            r#"{"type": "array", "items": {"type": "string"}}"#,
            "",
            "root schema",
        ),
    ];
    for (json, pointer, message) in cases {
        let err = schema_err(json);
        assert_eq!(err.pointer, pointer, "{json}: {err}");
        assert!(err.message.contains(message), "{json}: {err}");
    }
}

#[test]
fn invalid_input_is_rejected() {
    let err = schema_err("{\"type\": ");
    assert!(err.message.starts_with("invalid JSON at byte"), "{err}");
    let err = mcp_err("{\"tools\": [1,]}");
    assert!(err.message.starts_with("invalid JSON"), "{err}");
    let err = mcp_err(r#"{"items": []}"#);
    assert!(err.message.contains("MCP `tools/list` result"), "{err}");
    let err = mcp_err(r#"[{"name": "a", "inputSchema": {}}, {"name": "a", "inputSchema": {}}]"#);
    assert_eq!(err.pointer, "/1/name");
    let err = mcp_err(r#"[{"name": "a"}]"#);
    assert!(err.message.contains("no `inputSchema`"), "{err}");
    assert_eq!(
        err.to_json(),
        "{\"schema_version\":1,\"ok\":false,\"error\":{\"pointer\":\"/0\",\"message\":\
         \"MCP tool `a` has no `inputSchema`\"}}"
    );
}

#[test]
fn report_json_lists_types_functions_and_warnings() {
    let generated = interface_from_mcp(
        r#"[{"name": "t", "inputSchema": {"type": "object",
            "properties": {"s": {"type": "string", "format": "uri"}}, "required": ["s"]}}]"#,
        &McpOptions::default(),
    )
    .unwrap();
    let json = generated.report_json(false);
    assert!(
        json.starts_with(
            "{\"schema_version\":1,\"ok\":true,\"types\":[],\"functions\":[{\"name\":\"t\",\
             \"tool\":\"t\"}],\"warnings\":[{\"pointer\":\"/0/inputSchema/properties/s\""
        ),
        "{json}"
    );
    assert!(json.contains("`format`"));
    assert!(!json.contains("\"source\""));
    assert!(generated.report_json(true).contains("\"source\":\"///"));
}

#[test]
fn deep_acyclic_ref_chain_is_rejected_without_stack_overflow() {
    use std::fmt::Write as _;

    let mut defs = String::new();
    for i in 0..200 {
        if i > 0 {
            defs.push(',');
        }
        let next = i + 1;
        let _ = write!(defs, "\"N{i}\":{{\"$ref\":\"#/$defs/N{next}\"}}");
    }
    defs.push_str(
        ",\"N200\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false}",
    );
    let schema = format!("{{\"$ref\":\"#/$defs/N0\",\"$defs\":{{{defs}}}}}");
    let err = schema_err(&schema);
    assert!(
        err.message.contains("exceeds the limit of"),
        "expected depth limit error, got: {err}"
    );
}

#[test]
fn composition_with_sibling_constraints_is_rejected() {
    let err = schema_err(
        r#"{
            "type": "object",
            "properties": {"a": {"type": "integer"}},
            "required": ["a"],
            "allOf": [{"type": "object", "properties": {"b": {"type": "string"}}, "required": ["b"]}]
        }"#,
    );
    assert!(
        err.message.contains("`allOf` next to"),
        "expected sibling constraint error, got: {err}"
    );

    let err = schema_err(
        r#"{
            "type": "string",
            "anyOf": [{"type": "string"}, {"type": "null"}]
        }"#,
    );
    assert!(
        err.message.contains("`anyOf` next to `type`"),
        "expected sibling constraint error, got: {err}"
    );
}

#[test]
fn open_mcp_input_schema_is_rejected() {
    let err = mcp_err(
        r#"[{"name": "any", "inputSchema": {"type": "object", "additionalProperties": true}}]"#,
    );
    assert!(
        err.message.contains("open object"),
        "expected open object rejection, got: {err}"
    );
}
