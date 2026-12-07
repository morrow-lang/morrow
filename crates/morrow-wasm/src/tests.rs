#![allow(
    clippy::panic_in_result_fn,
    reason = "Tests use assertions and propagate fixture errors"
)]

use morrow_core::json::JsonWriter;

use crate::{dispatch, json};

fn reply(request: &str) -> Result<json::Json, String> {
    json::parse(&dispatch(request))
}

fn compile(source: &str) -> Result<u32, String> {
    let mut request = JsonWriter::new();
    request.push_raw(r#"{"op":"compile","root":"main","sources":{"main":"#);
    request.push_str(source);
    request.push_raw("}}");
    let response = reply(request.as_str())?;
    id(&response, "handle")
}

fn id(response: &json::Json, key: &str) -> Result<u32, String> {
    if let Some(json::Json::Number(id)) = response.get(key) {
        id.parse().map_err(|error| format!("{error}"))
    } else {
        Err(format!("missing {key} in {response:?}"))
    }
}

#[test]
fn typed_arguments_and_tagged_values_round_trip() -> Result<(), String> {
    let handle = compile(
        r"
record Payload {
    text: String,
    scores: Map<Int, String>,
    bonus: Option<Int>,
}

pub fn echo(payload: Payload) -> Payload {
    payload
}
",
    )?;
    let start = reply(&format!(
        r#"
        {{"op":"start","handle":{handle},"export":"echo",
          "args_json":[{{"text":"démo","scores":{{"10":"ten","-2":"minus two"}}}}]}}
    "#
    ))?;
    let session = id(&start, "session")?;
    let done = reply(&format!(r#"{{"op":"step","session":{session}}}"#))?;
    assert_eq!(done.get("state").and_then(json::Json::as_str), Some("done"));
    let value = done.get("value_json").ok_or("missing value")?;
    let fields = value
        .get("fields")
        .and_then(json::Json::as_array)
        .ok_or("missing fields")?;
    let [text, scores, bonus] = fields else {
        return Err(format!("unexpected record fields: {fields:?}"));
    };
    assert_eq!(text.as_str(), Some("démo"));
    assert_eq!(
        scores.get("$map"),
        Some(&json::parse(r#"[[-2,"minus two"],[10,"ten"]]"#)?),
    );
    assert_eq!(
        bonus.get("$variant").and_then(json::Json::as_str),
        Some("None")
    );

    let mut request = JsonWriter::new();
    request.push_raw(r#"{"op":"start","handle":"#);
    request.push_u32(handle);
    request.push_raw(r#","export":"echo","args_json":["#);
    value.write(&mut request);
    request.push_raw("]}");
    let session = id(&reply(request.as_str())?, "session")?;
    let echoed = reply(&format!(r#"{{"op":"step","session":{session}}}"#))?;
    assert_eq!(echoed.get("value_json"), Some(value));
    Ok(())
}

#[test]
fn dropping_a_program_leaves_its_pending_session_live() -> Result<(), String> {
    let handle = compile(
        r"
extern fn reply() -> Int
pub fn main() -> Int { reply() }
",
    )?;
    let response = reply(&format!(
        r#"{{"op":"start","handle":{handle},"export":"main"}}"#
    ))?;
    let session = id(&response, "session")?;
    let call = reply(&format!(r#"{{"op":"step","session":{session}}}"#))?;
    assert_eq!(
        call.get("state").and_then(json::Json::as_str),
        Some("host_call")
    );

    let dropped = reply(&format!(r#"{{"op":"drop","handle":{handle}}}"#))?;
    assert_eq!(dropped.get("ok"), Some(&json::Json::Bool(true)));
    let invalid = reply(&format!(
        r#"{{"op":"provide","session":{session},"value_json":"true"}}"#
    ))?;
    assert_eq!(invalid.get("ok"), Some(&json::Json::Bool(false)));
    let provided = reply(&format!(
        r#"{{"op":"provide","session":{session},"value_json":"9223372036854775807"}}"#
    ))?;
    assert_eq!(provided.get("ok"), Some(&json::Json::Bool(true)));

    let done = reply(&format!(r#"{{"op":"step","session":{session}}}"#))?;
    assert_eq!(
        done.get("value_canonical").and_then(json::Json::as_str),
        Some("9223372036854775807"),
    );
    let closed = reply(&format!(r#"{{"op":"step","session":{session}}}"#))?;
    assert_eq!(closed.get("ok"), Some(&json::Json::Bool(false)));
    Ok(())
}

#[test]
fn exact_tagged_values_round_trip_through_a_deferred_host() -> Result<(), String> {
    let handle = compile(
        r"
record Payload {
    numbers: List<Int>,
    keys: Map<Int, String>,
    unit: Unit,
    none: Option<Unit>,
    some: Option<Unit>,
}

extern fn echo(payload: Payload) -> Payload
pub fn main(payload: Payload) -> Payload { echo(payload) }
",
    )?;
    let payload = r#"{"$t":"record","name":"Payload","fields":[
        {"$t":"list","v":[{"$t":"int","v":"-9223372036854775808"},{"$t":"int","v":"9223372036854775807"}]},
        {"$t":"map","v":[[{"$t":"int","v":"9223372036854775807"},{"$t":"str","v":"max"}]]},
        {"$t":"unit"},{"$t":"none"},{"$t":"some","v":{"$t":"unit"}}
    ]}"#;
    let tagged = json::parse(payload)?;
    let start = reply(&format!(
        r#"{{"op":"start","handle":{handle},"export":"main","tagged_values":true,"args_tagged":[{payload}]}}"#
    ))?;
    let session = id(&start, "session")?;
    let call = reply(&format!(r#"{{"op":"step","session":{session}}}"#))?;
    assert_eq!(
        call.get("state").and_then(json::Json::as_str),
        Some("host_call")
    );
    assert_eq!(
        call.get("args_tagged"),
        Some(&json::Json::Array(vec![tagged.clone()]))
    );
    assert_eq!(call.get("args_json"), None);

    for invalid in [
        payload.replace("9223372036854775807", "9223372036854775808"),
        payload.replace(r#""$t":"unit""#, r#""$t":"none""#),
    ] {
        let rejected = reply(&format!(
            r#"{{"op":"provide","session":{session},"value_tagged":{invalid}}}"#
        ))?;
        assert_eq!(rejected.get("ok"), Some(&json::Json::Bool(false)));
    }
    let provided = reply(&format!(
        r#"{{"op":"provide","session":{session},"value_tagged":{payload}}}"#
    ))?;
    assert_eq!(provided.get("ok"), Some(&json::Json::Bool(true)));

    let done = reply(&format!(r#"{{"op":"step","session":{session}}}"#))?;
    assert_eq!(done.get("value_tagged"), Some(&tagged));
    assert_eq!(done.get("value_json"), None);
    assert_eq!(
        reply(&format!(r#"{{"op":"drop","handle":{handle}}}"#))?.get("ok"),
        Some(&json::Json::Bool(true))
    );
    Ok(())
}
