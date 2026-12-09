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

const CHECKPOINTED: &str = r#"
extern fn ask(label: String, n: Int) -> Int

fn spin(n: Int) -> Int {
    let mut i = 0
    let mut total = 0
    while i < n {
        total += i
        i += 1
    }
    total
}

pub fn main(n: Int) -> Int {
    let words = ["alpha", "beta"]
    let before = spin(n)
    let answer = ask(f"{words[0]}-{before}", n)
    spin(answer) + before + words.len()
}
"#;

fn text<'a>(response: &'a json::Json, key: &str) -> Option<&'a str> {
    response.get(key).and_then(json::Json::as_str)
}

fn is_ok(response: &json::Json) -> bool {
    response.get("ok") == Some(&json::Json::Bool(true))
}

/// Step a session to completion, answering `ask` with 25. With `freeze`, every pause is
/// frozen into a checkpoint, the session is cancelled, and the run continues in a new
/// session thawed from that checkpoint.
fn drive(handle: u32, freeze: bool) -> Result<(json::Json, usize), String> {
    let start = reply(&format!(
        r#"{{"op":"start","handle":{handle},"export":"main","args_json":[40]}}"#
    ))?;
    let mut session = id(&start, "session")?;
    let mut thaws = 0usize;
    loop {
        let mut step = reply(&format!(
            r#"{{"op":"step","session":{session},"slice_fuel":60}}"#
        ))?;
        if freeze && matches!(text(&step, "state"), Some("yielded" | "host_call")) {
            let frozen = reply(&format!(r#"{{"op":"vm_snapshot","session":{session}}}"#))?;
            assert!(is_ok(&frozen), "{frozen:?}");
            assert_eq!(text(&frozen, "state"), text(&step, "state"));
            let checkpoint = text(&frozen, "checkpoint").ok_or("missing checkpoint")?;
            assert!(is_ok(&reply(&format!(
                r#"{{"op":"cancel","session":{session}}}"#
            ))?));
            let thawed = reply(&format!(
                r#"{{"op":"vm_restore","handle":{handle},"checkpoint":"{checkpoint}"}}"#
            ))?;
            assert!(is_ok(&thawed), "{thawed:?}");
            assert_eq!(text(&thawed, "state"), text(&step, "state"));
            assert_eq!(thawed.get("fuel_used"), step.get("fuel_used"));
            assert_eq!(thawed.get("args_json"), step.get("args_json"));
            assert_eq!(thawed.get("extern_name"), step.get("extern_name"));
            session = id(&thawed, "session")?;
            step = thawed;
            thaws = thaws.saturating_add(1);
        }
        match text(&step, "state") {
            Some("yielded") => {}
            Some("host_call") => {
                assert_eq!(text(&step, "extern_name"), Some("ask"));
                let provided = reply(&format!(
                    r#"{{"op":"provide","session":{session},"value_json":"25"}}"#
                ))?;
                assert!(is_ok(&provided), "{provided:?}");
            }
            _ => return Ok((step, thaws)),
        }
    }
}

#[test]
fn checkpoints_thaw_into_new_sessions_with_identical_results() -> Result<(), String> {
    let handle = compile(CHECKPOINTED)?;
    let (plain, _) = drive(handle, false)?;
    let (thawed, thaws) = drive(handle, true)?;
    assert_eq!(text(&plain, "state"), Some("done"));
    assert!(thaws > 3, "only {thaws} checkpoints taken");
    for key in ["state", "value_canonical", "fuel_used", "mem_peak"] {
        assert_eq!(plain.get(key), thawed.get(key), "{key} differs");
    }
    Ok(())
}

#[test]
fn corrupted_or_over_limit_checkpoints_are_rejected() -> Result<(), String> {
    let handle = compile(CHECKPOINTED)?;
    let start = reply(&format!(
        r#"{{"op":"start","handle":{handle},"export":"main","args_json":[40]}}"#
    ))?;
    let session = id(&start, "session")?;
    let step = reply(&format!(
        r#"{{"op":"step","session":{session},"slice_fuel":60}}"#
    ))?;
    assert_eq!(text(&step, "state"), Some("yielded"));
    let frozen = reply(&format!(r#"{{"op":"vm_snapshot","session":{session}}}"#))?;
    let checkpoint = text(&frozen, "checkpoint").ok_or("missing checkpoint")?;
    let bytes = crate::base64::decode(checkpoint)?;
    assert_eq!(crate::base64::encode(&bytes), checkpoint);
    assert_eq!(bytes.get(..4), Some(&b"MRCK"[..]));

    let restore = |checkpoint: &str, extra: &str| {
        reply(&format!(
            r#"{{"op":"vm_restore","handle":{handle},"checkpoint":"{checkpoint}"{extra}}}"#
        ))
    };
    // One flipped bit in the program hash, the magic, and the declared length.
    for (offset, bit) in [(20usize, 0x01u8), (0, 0x20), (12, 0x80)] {
        let mut flipped = bytes.clone();
        let byte = flipped.get_mut(offset).ok_or("checkpoint too short")?;
        *byte ^= bit;
        let rejected = restore(&crate::base64::encode(&flipped), "")?;
        assert!(!is_ok(&rejected), "bit flip at {offset} accepted");
        assert!(
            text(&rejected, "error").is_some_and(|e| e.contains("invalid checkpoint")),
            "{rejected:?}"
        );
    }
    let truncated = bytes.get(..bytes.len().saturating_sub(1)).ok_or("empty")?;
    assert!(!is_ok(&restore(&crate::base64::encode(truncated), "")?));
    for bad in ["not base64!", "TVJDSw", "TVJDSx=="] {
        let rejected = restore(bad, "")?;
        assert!(
            text(&rejected, "error").is_some_and(|e| e.contains("base64")),
            "{bad}: {rejected:?}"
        );
    }
    let lower_fuel = restore(checkpoint, r#","fuel":10"#)?;
    assert!(
        text(&lower_fuel, "error").is_some_and(|e| e.contains("exceeds")),
        "{lower_fuel:?}"
    );

    // The original session is unaffected and a clean restore still works.
    let thawed = restore(checkpoint, "")?;
    assert!(is_ok(&thawed), "{thawed:?}");
    assert!(is_ok(&reply(&format!(
        r#"{{"op":"vm_snapshot","session":{session}}}"#
    ))?));
    Ok(())
}

#[test]
fn snapshot_requires_a_live_session() -> Result<(), String> {
    let handle = compile("pub fn main() -> Int { 1 }")?;
    let start = reply(&format!(
        r#"{{"op":"start","handle":{handle},"export":"main"}}"#
    ))?;
    let session = id(&start, "session")?;
    let done = reply(&format!(r#"{{"op":"step","session":{session}}}"#))?;
    assert_eq!(text(&done, "state"), Some("done"));
    let missing = reply(&format!(r#"{{"op":"vm_snapshot","session":{session}}}"#))?;
    assert!(!is_ok(&missing));
    Ok(())
}

#[test]
fn base64_round_trips_and_rejects_non_canonical_text() -> Result<(), String> {
    for (raw, encoded) in [
        (&b""[..], ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (b"\xff\xfe\x00", "//4A"),
    ] {
        assert_eq!(crate::base64::encode(raw), encoded);
        assert_eq!(crate::base64::decode(encoded)?, raw);
    }
    for bad in ["Zg=", "Zh==", "Zm9=", "Zg==Zg==", "Z===", "Zm 9", "Zm9v\n"] {
        assert!(crate::base64::decode(bad).is_err(), "{bad} accepted");
    }
    Ok(())
}
