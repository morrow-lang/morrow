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

const REACH_HOST: &str = "pub record Req { url: String }\n\
    pub extern fn log(msg: String) -> Unit\n\
    pub extern fn fetch(req: Req) -> Int\n";

fn reach_request(fields: &[(&str, &str)]) -> String {
    let mut request = JsonWriter::new();
    request.push_raw(r#"{"op":"reach_diff","libs":{"host":"#);
    request.push_str(REACH_HOST);
    request.push_char('}');
    for (key, value) in fields {
        request.push_char(',');
        request.push_str(key);
        request.push_char(':');
        request.push_str(value);
    }
    request.push_char('}');
    request.into_string()
}

fn flag(response: &json::Json, key: &str) -> Option<bool> {
    match response.get(key) {
        Some(json::Json::Bool(value)) => Some(*value),
        _ => None,
    }
}

#[test]
fn reach_diff_detects_widening_and_accepts_snapshots() -> Result<(), String> {
    let v1 = "import host\npub fn main() -> Int { host.log(\"a\")\n 1 }\n";
    let v2 = "import host\npub fn main() -> Int { host.fetch(host.Req(url: \"x\")) }\n";

    let same = reply(&reach_request(&[("old_source", v1), ("new_source", v1)]))?;
    assert_eq!(flag(&same, "ok"), Some(true), "{same:?}");
    assert_eq!(flag(&same, "widened"), Some(false));
    assert_eq!(flag(&same, "changed"), Some(false));

    let widened = reply(&reach_request(&[("old_source", v1), ("new_source", v2)]))?;
    assert_eq!(flag(&widened, "widened"), Some(true), "{widened:?}");
    let rendered = widened.get("rendered").and_then(json::Json::as_str);
    assert_eq!(
        rendered,
        Some(
            "+ main -> host.fetch\n- main -> host.log\n\
             capabilities widened: 1 new edge(s), 0 signature change(s)\n"
        )
    );

    // The new side's snapshot works as the next baseline.
    let mut snapshot = JsonWriter::new();
    widened
        .get("new_reach")
        .ok_or("missing new_reach")?
        .write(&mut snapshot);
    let snapshot = snapshot.into_string();
    let rebased = reply(&reach_request(&[
        ("old_reach_json", &snapshot),
        ("new_source", v2),
    ]))?;
    assert_eq!(flag(&rebased, "changed"), Some(false), "{rebased:?}");

    let narrowed = reply(&reach_request(&[
        ("old_reach_json", &snapshot),
        ("new_source", "import host\npub fn main() -> Int { 1 }\n"),
    ]))?;
    assert_eq!(flag(&narrowed, "widened"), Some(false));
    assert_eq!(flag(&narrowed, "changed"), Some(true));

    let missing = reply(&reach_request(&[
        ("old_source", v1),
        ("new_source", v2),
        ("export", "nope"),
    ]))?;
    assert_eq!(flag(&missing, "ok"), Some(false));
    let broken = reply(&reach_request(&[
        ("old_source", "pub fn"),
        ("new_source", v2),
    ]))?;
    assert_eq!(flag(&broken, "ok"), Some(false));
    assert!(broken.get("diagnostics").is_some(), "{broken:?}");
    Ok(())
}

#[test]
fn verify_contract_checks_handles_and_sources() -> Result<(), String> {
    let contract = "{\"schema_version\":1,\"interface\":null,\
        \"exports\":[{\"name\":\"main\",\"signature\":\"(Int) -> Int\",\"types\":{}}],\
        \"externs\":[],\"consts\":[{\"name\":\"NAME\",\"type\":\"String\",\"optional\":true}]}";
    let handle = compile("pub fn main(x: Int) -> Int { x }")?;
    let mut request = JsonWriter::new();
    request.push_raw(&format!(
        r#"{{"op":"verify_contract","handle":{handle},"contract_json":"#
    ));
    request.push_str(contract);
    request.push_char('}');
    let ok = reply(request.as_str())?;
    assert_eq!(flag(&ok, "valid"), Some(true), "{ok:?}");

    let mut request = JsonWriter::new();
    request.push_raw(r#"{"op":"verify_contract","source":"pub const NAME = 1\npub fn main() -> Int { 1 }","contract_json":"#);
    request.push_str(contract);
    request.push_char('}');
    let bad = reply(request.as_str())?;
    assert_eq!(flag(&bad, "ok"), Some(true));
    assert_eq!(flag(&bad, "valid"), Some(false));
    let errors = bad
        .get("errors")
        .and_then(json::Json::as_array)
        .ok_or("missing errors")?;
    let errors: Vec<&str> = errors.iter().filter_map(json::Json::as_str).collect();
    assert_eq!(
        errors,
        vec![
            "export `main` has signature `() -> Int`, but the contract expects `(Int) -> Int`",
            "public constant `NAME` has `Int`, expected `String`",
        ]
    );
    Ok(())
}

const DEBUG_SOURCE: &str = "\
extern fn fetch(n: Int) -> Int

pub fn total(n: Int) -> Int {
    let mut acc = 0
    for i in 0..n {
        acc += i
    }
    acc
}

pub fn remote(n: Int) -> Int {
    let got = fetch(n)
    got + 1
}
";

fn debug_request(op: &str, fields: &str) -> Result<json::Json, String> {
    let response = reply(&format!(r#"{{"op":"{op}",{fields}}}"#))?;
    if response.get("ok") != Some(&json::Json::Bool(true)) {
        return Err(format!("{op} failed: {response:?}"));
    }
    Ok(response)
}

fn open_debug(extra: &str) -> Result<(u32, json::Json), String> {
    let mut request = JsonWriter::new();
    request.push_raw(r#""root":"main","sources":{"main":"#);
    request.push_str(DEBUG_SOURCE);
    request.push_raw("},");
    request.push_raw(extra);
    let response = debug_request("debug_open", request.as_str())?;
    Ok((id(&response, "debug")?, response))
}

/// `name -> display text` of the innermost frame's locals in a `stop` object.
fn stop_locals(response: &json::Json) -> Vec<(String, String)> {
    response
        .get("stop")
        .and_then(|s| s.get("frames"))
        .and_then(json::Json::as_array)
        .and_then(|frames| frames.first())
        .and_then(|f| f.get("locals"))
        .and_then(json::Json::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|l| {
            Some((
                l.get("name")?.as_str()?.to_owned(),
                l.get("text")?.as_str()?.to_owned(),
            ))
        })
        .collect()
}

fn stop_number(response: &json::Json, key: &str) -> Result<u64, String> {
    match response.get("stop").and_then(|s| s.get(key)) {
        Some(json::Json::Number(n)) => n.parse().map_err(|e| format!("{e}")),
        other => Err(format!("missing stop.{key}: {other:?}")),
    }
}

fn local_text(response: &json::Json, name: &str) -> Option<String> {
    stop_locals(response)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, text)| text)
}

#[test]
fn debug_session_scrubs_forward_and_backward_with_real_names() -> Result<(), String> {
    let (debug, opened) = open_debug(r#""export":"total","args_json":[4]"#)?;
    assert_eq!(stop_locals(&opened), [("n".to_owned(), "4".to_owned())]);
    let sources = opened
        .get("sources")
        .and_then(json::Json::as_array)
        .ok_or("missing sources")?;
    assert!(sources.contains(&json::Json::String("main".into())));

    let timeline = debug_request(
        "debug_timeline",
        &format!(r#""debug":{debug},"max_points":100000"#),
    )?;
    let points = timeline
        .get("points")
        .and_then(json::Json::as_array)
        .ok_or("missing points")?;
    let event = |p: &json::Json| {
        p.get("event")
            .and_then(json::Json::as_str)
            .map(str::to_owned)
    };
    assert_eq!(points.first().and_then(event).as_deref(), Some("start"));
    assert_eq!(points.last().and_then(event).as_deref(), Some("end"));
    let last_step = id(&timeline, "last_step")?;
    assert_eq!(
        points.len(),
        usize::try_from(last_step).map_err(|e| e.to_string())? + 1
    );

    // Continue to the loop body three times: i = 0, 1, 2.
    let step = |kind: &str| {
        debug_request(
            "debug_step",
            &format!(r#""debug":{debug},"kind":"{kind}","breakpoints":[6]"#),
        )
    };
    let mut hits = Vec::new();
    for _ in 0..3 {
        let hit = step("continue")?;
        hits.push((
            local_text(&hit, "i"),
            local_text(&hit, "acc"),
            stop_number(&hit, "fuel_used")?,
        ));
    }
    assert_eq!(
        hits.iter()
            .map(|(i, acc, _)| (i.clone(), acc.clone()))
            .collect::<Vec<_>>(),
        [
            (Some("0".into()), Some("0".into())),
            (Some("1".into()), Some("0".into())),
            (Some("2".into()), Some("1".into())),
        ]
    );

    // Rewind one hit, then seek forward by fuel back onto the third hit exactly.
    let back = step("reverse_continue")?;
    assert_eq!(local_text(&back, "i").as_deref(), Some("1"));
    let (_, _, third_fuel) = hits[2].clone();
    let again = debug_request(
        "debug_seek",
        &format!(r#""debug":{debug},"fuel":{third_fuel}"#),
    )?;
    assert_eq!(local_text(&again, "i").as_deref(), Some("2"));
    assert_eq!(local_text(&again, "acc").as_deref(), Some("1"));

    // Back to the start: only the parameter is in scope again.
    let start = debug_request("debug_seek", &format!(r#""debug":{debug},"step":0"#))?;
    assert_eq!(stop_locals(&start), [("n".to_owned(), "4".to_owned())]);
    let end = debug_request(
        "debug_seek",
        &format!(r#""debug":{debug},"fuel":999999999"#),
    )?;
    let ret = end
        .get("stop")
        .and_then(|s| s.get("return_value"))
        .ok_or("missing return value")?;
    assert_eq!(ret, &json::parse(r#"{"int":"6"}"#)?);
    let one_back = step("back")?;
    assert_eq!(stop_number(&one_back, "step")?, u64::from(last_step) - 1);

    debug_request("debug_close", &format!(r#""debug":{debug}"#))?;
    let closed = reply(&format!(
        r#"{{"op":"debug_seek","debug":{debug},"step":0}}"#
    ))?;
    assert_eq!(closed.get("ok"), Some(&json::Json::Bool(false)));
    Ok(())
}

#[test]
fn debug_session_replays_a_recorded_transcript() -> Result<(), String> {
    struct Fetch;
    impl morrow::Host for Fetch {
        fn call(
            &mut self,
            _extern_idx: u32,
            args: &[morrow::HostValue],
            _ctx: &mut morrow::HostCtx<'_>,
        ) -> Result<morrow::HostValue, morrow::HostError> {
            match args {
                [morrow::HostValue::Int(n)] => Ok(morrow::HostValue::Int(n.saturating_mul(10))),
                _ => Err(morrow::HostError::new("bad args")),
            }
        }
    }
    let program = morrow::compile_single("main", DEBUG_SOURCE).map_err(|e| e.to_string())?;
    let (_, transcript) = morrow::record_run(
        &program,
        &mut Fetch,
        "remote",
        &[morrow::HostValue::Int(5)],
        morrow::Limits::default(),
    )
    .map_err(|e| format!("{e:?}"))?;
    let mut extra = JsonWriter::new();
    extra.push_raw(r#""transcript_json":"#);
    extra.push_str(&transcript.to_json());
    let (debug, opened) = open_debug(extra.as_str())?;
    assert_eq!(id(&opened, "host_calls")?, 1);
    let hit = debug_request(
        "debug_step",
        &format!(
            r#""debug":{debug},"kind":"continue","breakpoints":[{{"line":13,"source":"main"}}]"#
        ),
    )?;
    assert_eq!(local_text(&hit, "got").as_deref(), Some("50"));
    assert_eq!(stop_number(&hit, "call_index")?, 1);
    let end = debug_request(
        "debug_step",
        &format!(r#""debug":{debug},"kind":"continue""#),
    )?;
    let ret = end
        .get("stop")
        .and_then(|s| s.get("return_value"))
        .ok_or("missing")?;
    assert_eq!(ret, &json::parse(r#"{"int":"51"}"#)?);
    // A pure open of an export that reaches an extern is refused.
    let impure = reply(&{
        let mut request = JsonWriter::new();
        request.push_raw(r#"{"op":"debug_open","root":"main","sources":{"main":"#);
        request.push_str(DEBUG_SOURCE);
        request.push_raw(r#"},"export":"remote","args_json":[1]}"#);
        request.into_string()
    })?;
    assert_eq!(impure.get("ok"), Some(&json::Json::Bool(false)));
    debug_request("debug_close", &format!(r#""debug":{debug}"#))?;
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
fn debug_sessions_are_capped() -> Result<(), String> {
    let mut open = Vec::new();
    for _ in 0..crate::debug::MAX_DEBUG_SESSIONS {
        open.push(open_debug(r#""export":"total","args_json":[1]"#)?.0);
    }
    assert!(open_debug(r#""export":"total","args_json":[1]"#).is_err());
    for debug in open {
        debug_request("debug_close", &format!(r#""debug":{debug}"#))?;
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

fn request(fields: &[(&str, &str)]) -> String {
    let mut w = JsonWriter::new();
    w.push_char('{');
    for (i, (key, value)) in fields.iter().enumerate() {
        if i != 0 {
            w.push_char(',');
        }
        w.push_str(key);
        w.push_char(':');
        w.push_raw(value);
    }
    w.push_char('}');
    w.into_string()
}

fn quoted(text: &str) -> String {
    let mut w = JsonWriter::new();
    w.push_str(text);
    w.into_string()
}

fn num(response: &json::Json, path: &[&str]) -> Option<u64> {
    let mut at = response;
    for key in path {
        at = at.get(key)?;
    }
    match at {
        json::Json::Number(n) => n.parse().ok(),
        _ => None,
    }
}

const FIB: &str = r"
fn fib(n: Int) -> Int {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}

pub fn main(n: Int) -> Int {
    fib(n)
}
";

const FIB_LOOP: &str = r"
fn fib(n: Int) -> Int {
    let mut a = 0
    let mut b = 1
    for _ in 0..n {
        let next = a + b
        a = b
        b = next
    }
    a
}

pub fn main(n: Int) -> Int {
    fib(n)
}
";

fn profile_of(source: &str) -> Result<json::Json, String> {
    let sources = format!(r#"{{"main":{}}}"#, quoted(source));
    reply(&request(&[
        ("op", r#""profile_run""#),
        ("root", r#""main""#),
        ("sources", &sources),
        ("export", r#""main""#),
        ("args_json", "[12]"),
    ]))
}

#[test]
fn profile_run_is_exact_and_repeatable() -> Result<(), String> {
    let first = profile_of(FIB)?;
    assert!(is_ok(&first), "{first:?}");
    let report = first.get("report").ok_or("missing report")?;
    assert_eq!(text(report, "format"), Some("morrow-profile"));
    let total = num(report, &["total_fuel"]).ok_or("missing total_fuel")?;
    assert!(total > 0);
    assert_eq!(num(&first, &["attributed_fuel"]), Some(total));
    let functions = report
        .get("functions")
        .and_then(json::Json::as_array)
        .ok_or("missing functions")?;
    assert!(functions.iter().any(|f| text(f, "name") == Some("fib")));
    let second = profile_of(FIB)?;
    assert_eq!(text(&first, "profile_json"), text(&second, "profile_json"));
    Ok(())
}

#[test]
fn profile_diff_reports_the_optimized_saving() -> Result<(), String> {
    let base = profile_of(FIB)?;
    let head = profile_of(FIB_LOOP)?;
    let diff = reply(&request(&[
        ("op", r#""profile_diff""#),
        (
            "base_json",
            &quoted(text(&base, "profile_json").ok_or("base")?),
        ),
        (
            "head_json",
            &quoted(text(&head, "profile_json").ok_or("head")?),
        ),
        ("max_fuel_regression_pct", r#""5""#),
    ]))?;
    assert!(is_ok(&diff), "{diff:?}");
    let body = diff.get("diff").ok_or("missing diff")?;
    let old = num(body, &["fuel", "old"]).ok_or("old")?;
    let new = num(body, &["fuel", "new"]).ok_or("new")?;
    assert!(new < old, "{old} -> {new}");
    assert_eq!(body.get("ok"), Some(&json::Json::Bool(true)));

    // The reverse direction regresses past the 5% budget.
    let worse = reply(&request(&[
        ("op", r#""profile_diff""#),
        (
            "base_json",
            &quoted(text(&head, "profile_json").ok_or("head")?),
        ),
        (
            "head_json",
            &quoted(text(&base, "profile_json").ok_or("base")?),
        ),
        ("max_fuel_regression_pct", r#""5""#),
    ]))?;
    let body = worse.get("diff").ok_or("missing diff")?;
    assert_eq!(body.get("fuel_regressed"), Some(&json::Json::Bool(true)));
    assert_eq!(body.get("ok"), Some(&json::Json::Bool(false)));
    Ok(())
}

#[test]
fn sealed_checkpoints_authenticate_before_restore() -> Result<(), String> {
    let handle = compile(
        r"
extern fn ask(n: Int) -> Int

pub fn main() -> Int {
    ask(1) + ask(2)
}
",
    )?;
    let start = reply(&format!(
        r#"{{"op":"start","handle":{handle},"export":"main"}}"#
    ))?;
    let session = id(&start, "session")?;
    let paused = reply(&format!(r#"{{"op":"step","session":{session}}}"#))?;
    assert_eq!(text(&paused, "state"), Some("host_call"));
    let sealed = reply(&format!(
        r#"{{"op":"checkpoint_seal","session":{session},"key":"s3cret","key_id":"k-2026","workflow_id":"wf-7","created_at_ms":1765000000000}}"#
    ))?;
    assert!(is_ok(&sealed), "{sealed:?}");
    assert_eq!(text(&sealed, "state"), Some("host_call"));
    let envelope = text(&sealed, "sealed").ok_or("missing sealed")?.to_owned();
    assert_eq!(text(&sealed, "tag_hex").map(str::len), Some(64));

    let inspected = reply(&format!(
        r#"{{"op":"checkpoint_inspect_sealed","sealed":"{envelope}"}}"#
    ))?;
    assert_eq!(text(&inspected, "key_id"), Some("k-2026"));
    assert_eq!(text(&inspected, "workflow_id"), Some("wf-7"));
    assert_eq!(num(&inspected, &["created_at_ms"]), Some(1_765_000_000_000));
    assert_eq!(
        inspected.get("authenticated"),
        Some(&json::Json::Bool(false))
    );

    let open = |sealed: &str, key: &str, extra: &str| {
        reply(&format!(
            r#"{{"op":"checkpoint_open","handle":{handle},"sealed":"{sealed}","key":"{key}"{extra}}}"#
        ))
    };
    let wrong_key = open(&envelope, "guess", "")?;
    assert!(
        text(&wrong_key, "error").is_some_and(|e| e.contains("authentication failed")),
        "{wrong_key:?}"
    );
    let mut bytes = crate::base64::decode(&envelope)?;
    let middle = bytes.len() / 2;
    if let Some(byte) = bytes.get_mut(middle) {
        *byte ^= 1;
    }
    let tampered = open(&crate::base64::encode(&bytes), "s3cret", "")?;
    assert!(
        text(&tampered, "error").is_some_and(|e| e.contains("authentication failed")),
        "{tampered:?}"
    );
    let other_workflow = open(&envelope, "s3cret", r#","expected_workflow_id":"wf-8""#)?;
    assert!(
        text(&other_workflow, "error").is_some_and(|e| e.contains("workflow mismatch")),
        "{other_workflow:?}"
    );

    let restored = open(&envelope, "s3cret", r#","expected_workflow_id":"wf-7""#)?;
    assert!(is_ok(&restored), "{restored:?}");
    assert_eq!(text(&restored, "state"), Some("host_call"));
    assert_eq!(restored.get("authenticated"), Some(&json::Json::Bool(true)));
    let thawed = id(&restored, "session")?;
    for value in [40, 2] {
        reply(&format!(
            r#"{{"op":"provide","session":{thawed},"value_json":{value}}}"#
        ))?;
        let next = reply(&format!(r#"{{"op":"step","session":{thawed}}}"#))?;
        if text(&next, "state") == Some("done") {
            assert_eq!(text(&next, "value_canonical"), Some("42"));
            return Ok(());
        }
    }
    Err("thawed run did not finish".to_owned())
}

#[test]
fn mcp_tools_become_a_typed_interface() -> Result<(), String> {
    let tools = r#"{"tools":[{"name":"read_ticket","inputSchema":{"type":"object","properties":{"ticket_id":{"type":"string"}},"required":["ticket_id"]},"outputSchema":{"type":"object","properties":{"subject":{"type":"string"}},"required":["subject"]}}]}"#;
    let generated = reply(&request(&[
        ("op", r#""interface_from_mcp""#),
        ("tools_json", &quoted(tools)),
        ("expect", r#""triage""#),
    ]))?;
    assert!(is_ok(&generated), "{generated:?}");
    let source = text(&generated, "source").ok_or("missing source")?;
    assert!(source.contains("pub extern fn read_ticket("), "{source}");
    assert!(
        source.contains("expect pub fn triage(task: String)"),
        "{source}"
    );

    let broken = reply(&request(&[
        ("op", r#""interface_from_mcp""#),
        ("tools_json", r#""{\"tools\": 3}""#),
    ]))?;
    assert!(!is_ok(&broken));
    assert!(text(&broken, "pointer").is_some(), "{broken:?}");
    Ok(())
}

struct PriceHost;

impl morrow::Host for PriceHost {
    fn call(
        &mut self,
        _extern_idx: u32,
        _args: &[morrow::HostValue],
        _ctx: &mut morrow::HostCtx<'_>,
    ) -> Result<morrow::HostValue, morrow::HostError> {
        Ok(morrow::HostValue::Int(21))
    }
}

const PRICED: &str = r#"
extern fn price(sku: String) -> Int

pub fn main() -> Int {
    price("kb") * 2
}
"#;

#[test]
fn replay_regression_flags_changed_output_and_divergence() -> Result<(), String> {
    let program = morrow::compile_single("main", PRICED).map_err(|err| err.to_string())?;
    let (outcome, transcript) = morrow::record_run(
        &program,
        &mut PriceHost,
        "main",
        &[],
        morrow::Limits::default(),
    )
    .map_err(|err| err.to_string())?;
    assert!(outcome.is_ok());
    let transcript = transcript.to_json();
    let run = |source: &str| {
        reply(&request(&[
            ("op", r#""replay_regression""#),
            ("root", r#""main""#),
            ("sources", &format!(r#"{{"main":{}}}"#, quoted(source))),
            ("transcript_json", &quoted(&transcript)),
        ]))
    };
    let status = |response: &json::Json| {
        response
            .get("report")
            .and_then(|report| text(report, "status"))
            .map(str::to_owned)
    };
    let same = run(PRICED)?;
    assert_eq!(status(&same).as_deref(), Some("pass"), "{same:?}");
    assert_eq!(same.get("divergence_text"), Some(&json::Json::Null));
    let changed = run(&PRICED.replace("* 2", "* 3"))?;
    assert_eq!(status(&changed).as_deref(), Some("changed"), "{changed:?}");
    let diverged = run(&PRICED.replace(r#""kb""#, r#""mouse""#))?;
    assert_eq!(
        status(&diverged).as_deref(),
        Some("mismatch"),
        "{diverged:?}"
    );
    assert!(text(&diverged, "divergence_text").is_some(), "{diverged:?}");
    Ok(())
}

fn priced_transcript() -> Result<String, String> {
    let program = morrow::compile_single("main", PRICED).map_err(|err| err.to_string())?;
    let (outcome, transcript) = morrow::record_run(
        &program,
        &mut PriceHost,
        "main",
        &[],
        morrow::Limits::default(),
    )
    .map_err(|err| err.to_string())?;
    assert!(outcome.is_ok());
    Ok(transcript.to_json())
}

#[test]
fn impact_groups_changes_and_reports_permissions_only_with_a_baseline() -> Result<(), String> {
    let transcript = priced_transcript()?;
    let traces = format!(r#"[{{"name":"kb.json","transcript":{transcript}}}]"#);
    let run = |source: &str, baseline: Option<&str>| {
        let mut fields = vec![
            ("op", String::from(r#""impact""#)),
            ("source", quoted(source)),
            ("traces_json", traces.clone()),
        ];
        if let Some(baseline) = baseline {
            fields.push(("baseline_source", quoted(baseline)));
        }
        let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        reply(&request(&fields))
    };
    let first_group = |response: &json::Json| {
        response
            .get("report")
            .and_then(|r| r.get("groups"))
            .and_then(json::Json::as_array)
            .and_then(|groups| groups.first())
            .cloned()
    };

    let changed = run(&PRICED.replace("* 2", "* 3"), Some(PRICED))?;
    assert!(is_ok(&changed), "{changed:?}");
    let report = changed.get("report").ok_or("missing report")?;
    assert_eq!(text(report, "format"), Some("morrow-impact"));
    assert_eq!(num(report, &["summary", "changed"]), Some(1));
    assert_eq!(
        report.get("permissions").and_then(|p| text(p, "status")),
        Some("known")
    );
    assert_eq!(
        changed.get("behavior_changed"),
        Some(&json::Json::Bool(true))
    );
    assert_eq!(
        changed.get("permissions_widened"),
        Some(&json::Json::Bool(false))
    );
    let group = first_group(&changed).ok_or("missing group")?;
    assert_eq!(text(&group, "id"), Some("g1"));
    assert_eq!(text(&group, "kind"), Some("outcome_changed"));
    assert_eq!(text(&group, "before_display"), Some("42"));
    assert_eq!(text(&group, "after_display"), Some("63"));

    // Changed arguments, no baseline: permissions stay unknown. Bare transcripts work too.
    let bare = format!("[{}]", quoted(&transcript));
    let response = reply(&request(&[
        ("op", r#""impact""#),
        ("source", &quoted(&PRICED.replace(r#""kb""#, r#""mouse""#))),
        ("traces_json", &quoted(&bare)),
    ]))?;
    assert!(is_ok(&response), "{response:?}");
    let report = response.get("report").ok_or("missing report")?;
    assert_eq!(
        report.get("permissions").and_then(|p| text(p, "status")),
        Some("unknown")
    );
    let group = first_group(&response).ok_or("missing group")?;
    assert_eq!(text(&group, "kind"), Some("host_argument_changed"));
    assert_eq!(text(&group, "extern"), Some("price"));
    assert_eq!(text(&group, "before_display"), Some("\"kb\""));
    let names = report
        .get("executions")
        .and_then(json::Json::as_array)
        .and_then(|e| e.first())
        .and_then(|e| text(e, "name"))
        .map(str::to_owned);
    assert_eq!(names.as_deref(), Some("trace-1"));

    // The unchanged program is clean; a compile error is a normal error response.
    let same = run(PRICED, Some(PRICED))?;
    assert_eq!(num(&same, &["report", "summary", "unchanged"]), Some(1));
    let broken = run("pub fn main() -> Int { nope }", None)?;
    assert!(!is_ok(&broken), "{broken:?}");
    Ok(())
}

#[test]
fn generate_test_returns_a_passing_regression_test() -> Result<(), String> {
    let transcript = priced_transcript()?;
    let response = reply(&request(&[
        ("op", r#""generate_test""#),
        ("source", &quoted(PRICED)),
        ("transcript_json", &quoted(&transcript)),
        ("test_name", r#""priced keyboard""#),
    ]))?;
    assert!(is_ok(&response), "{response:?}");
    assert_eq!(text(&response, "test_name"), Some("priced keyboard"));
    assert_eq!(
        response.get("uses_call_ordinals"),
        Some(&json::Json::Bool(false))
    );
    assert_eq!(
        response
            .get("warnings")
            .and_then(json::Json::as_array)
            .map(<[json::Json]>::len),
        Some(0)
    );
    let source = text(&response, "source").ok_or("missing source")?;
    assert!(source.contains("mock price = |a0|"), "{source}");
    assert!(source.contains("assert_eq(main(), 42)"), "{source}");

    // Appended to the module, the test compiles and passes; it fails once the price doubles.
    let check = |module: &str| -> Result<bool, String> {
        let mut sources = morrow::SourceSet::new();
        sources
            .add("main", format!("{module}\n{source}"))
            .map_err(|err| err.to_string())?;
        let options = morrow::CompileOptions {
            include_tests: true,
            ..morrow::CompileOptions::default()
        };
        let program = morrow::compile_with_options(&sources, "main", &options)
            .map_err(|err| err.to_string())?;
        Ok(morrow::run_tests(&program, morrow::Limits::default()).all_passed())
    };
    assert!(check(PRICED)?);
    assert!(!check(&PRICED.replace("* 2", "* 4"))?);

    // A trapped run cannot become a faithful test.
    let failing = reply(&request(&[
        ("op", r#""generate_test""#),
        ("source", &quoted(PRICED)),
        (
            "transcript_json",
            &quoted(&transcript.replace("\"export\":\"main\"", "\"export\":\"nope\"")),
        ),
    ]))?;
    assert!(!is_ok(&failing), "{failing:?}");
    assert!(text(&failing, "error").is_some(), "{failing:?}");
    Ok(())
}
