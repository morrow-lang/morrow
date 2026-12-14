//! Shared configuration fixture, separate from the bytecode corpus.
#![allow(clippy::unwrap_used)]

use morrow::{
    CompileOptions, Limits, SourceSet, TypeRef, compile_single,
    config::{ComposeErrorKind, ComposeOptions, ConfigLayer, ConfigProgram},
    encode, eval_pure_value, value_to_typed_json,
};

#[test]
fn named_layers_match_the_shared_fixture() {
    let source = include_str!("../../../conformance/config/settings.mr");
    let mut files = SourceSet::new();
    files.add("settings", source).unwrap();
    let cfg = ConfigProgram::compile(&files, "settings", &CompileOptions::default()).unwrap();
    let regular = compile_single("settings", source).unwrap();
    assert_eq!(encode(cfg.program()), encode(&regular));
    let base = ConfigLayer {
        name: "base.json",
        json: include_str!("../../../conformance/config/base.json"),
    };
    let local = ConfigLayer {
        name: "local.json",
        json: include_str!("../../../conformance/config/local.json"),
    };
    let invalid = ConfigLayer {
        name: "invalid.json",
        json: include_str!("../../../conformance/config/invalid.json"),
    };
    let options = ComposeOptions::default().explain("settings.web.port");
    let input = cfg.compose("main", &[base, local], options).unwrap();
    let out = eval_pure_value(&regular, "main", &input.args, Limits::default()).unwrap();
    let ty: &TypeRef = &regular.find_export("main").unwrap().1.sig.ret;
    assert_eq!(
        value_to_typed_json(&regular, ty, &out.value).unwrap(),
        include_str!("../../../conformance/config/expected.json").trim_end()
    );
    let explanation = input.explanation.unwrap().to_json();
    assert!(
        explanation.contains(r#""value":8000"#)
            && explanation.contains(r#""source":"base.json","value":80}"#)
    );
    let error = cfg
        .compose("main", &[invalid, base, local], options)
        .unwrap_err();
    assert_eq!(error.kind, ComposeErrorKind::OutOfRange);
    assert_eq!(error.path.as_deref(), Some("settings.web.port"));
    assert_eq!(error.layer.as_deref(), Some("invalid.json"));
}

#[test]
fn strict_edits_are_lossless_in_both_directions() {
    let source = include_str!("../../../conformance/config/edits.mr");
    let expected = include_str!("../../../conformance/config/edits.json").trim_end();
    let mut files = SourceSet::new();
    files.add("edits", source).unwrap();
    let cfg = ConfigProgram::compile(&files, "edits", &CompileOptions::default()).unwrap();
    let layer = ConfigLayer {
        name: "edits",
        json: &format!(r#"{{"changes":{expected}}}"#),
    };
    let args = cfg
        .compose("main", &[layer], ComposeOptions::default())
        .unwrap();
    let out = eval_pure_value(cfg.program(), "main", &args.args, Limits::default()).unwrap();
    let ty = &cfg.program().find_export("main").unwrap().1.sig.ret;
    assert_eq!(cfg.value_json(ty, &out.value).unwrap(), expected);
}
