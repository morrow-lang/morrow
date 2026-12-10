//! End-to-end tests for `MRSE` v1 sealed execution checkpoints and the durable approval workflow.

#![cfg(all(feature = "compiler", feature = "snapshot"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic,
    clippy::too_many_lines,
    clippy::assert_is_empty
)]

use std::collections::BTreeMap;

use morrow::{
    CheckpointError, HostValue, Limits, Linker, RestoredState, SealError, SealMeta,
    SealedCheckpointError, Step, Vm, compile_single, inspect_sealed_checkpoint,
    is_sealed_checkpoint, open_sealed_checkpoint, restore_sealed, seal_checkpoint, snapshot_sealed,
};

const DURABLE_APPROVAL_SOURCE: &str = include_str!("../../../examples/durable_approval.mr");

const LIMITS: Limits = Limits {
    fuel: 200_000,
    memory_bytes: 1 << 20,
    call_depth: 32,
};

#[derive(Default)]
struct WorkflowHost {
    audit: Vec<(String, String)>,
    rollouts: Vec<(String, String)>,
}

fn release_value(service: &str, version: &str, risk_score: i64) -> HostValue {
    HostValue::Record {
        type_name: String::from("Release"),
        fields: vec![
            HostValue::String(service.to_owned()),
            HostValue::String(version.to_owned()),
            HostValue::Int(risk_score),
        ],
    }
}

fn decision_approved(approver: &str) -> HostValue {
    HostValue::Variant {
        type_name: String::from("Decision"),
        variant_name: String::from("Approved"),
        fields: vec![HostValue::String(approver.to_owned())],
    }
}

fn decision_rejected(reason: &str) -> HostValue {
    HostValue::Variant {
        type_name: String::from("Decision"),
        variant_name: String::from("Rejected"),
        fields: vec![HostValue::String(reason.to_owned())],
    }
}

fn build_linker() -> Linker<WorkflowHost> {
    let mut linker = Linker::<WorkflowHost>::new();
    linker
        .bind("record_audit", |_ctx, state, args| {
            let (HostValue::String(step), HostValue::String(detail)) = (&args[0], &args[1]) else {
                panic!("unexpected record_audit args: {args:?}");
            };
            state.audit.push((step.clone(), detail.clone()));
            Ok(HostValue::Unit)
        })
        .unwrap();
    linker.defer("request_approval").unwrap();
    linker
        .bind("apply_rollout", |_ctx, state, args| {
            let (HostValue::String(svc), HostValue::String(ver)) = (&args[0], &args[1]) else {
                panic!("unexpected apply_rollout args: {args:?}");
            };
            state.rollouts.push((svc.clone(), ver.clone()));
            Ok(HostValue::String(format!("live:{svc}@{ver}")))
        })
        .unwrap();
    linker
}

#[test]
fn durable_approval_example_seals_rotates_and_resumes_bit_for_bit() {
    let program = compile_single("durable_approval", DURABLE_APPROVAL_SOURCE)
        .unwrap_or_else(|e| panic!("{e}"));
    let instance = build_linker().instantiate(&program).unwrap();
    let release = release_value("payments", "2.4.0", 85);

    // Baseline uninterrupted stepped run (no checkpoint).
    let mut baseline_vm = Vm::new();
    let mut baseline_host = WorkflowHost::default();
    instance
        .start(
            &mut baseline_vm,
            "deploy",
            std::slice::from_ref(&release),
            LIMITS,
        )
        .unwrap();
    let Step::HostCall(call) = instance
        .resume(&mut baseline_vm, &mut baseline_host, u64::MAX)
        .unwrap()
    else {
        panic!("expected deferred request_approval");
    };
    assert_eq!(
        instance.extern_name(call.extern_idx),
        Some("request_approval")
    );
    instance
        .provide(&mut baseline_vm, Ok(decision_approved("alice")), 5)
        .unwrap();
    let Step::Done(baseline) = instance
        .resume(&mut baseline_vm, &mut baseline_host, u64::MAX)
        .unwrap()
    else {
        panic!("expected baseline run to finish");
    };

    // Process 1: start, pause on deferred approval, seal with key k1 into MRSE v1.
    let mut keyring: BTreeMap<&str, &[u8]> = BTreeMap::new();
    keyring.insert("k-2026-01", b"old-rotated-hmac-key-material");
    keyring.insert("k-2026-02", b"active-hmac-key-material-32bytes!");

    let mut worker_a = Vm::new();
    let mut host_a = WorkflowHost::default();
    instance
        .start(
            &mut worker_a,
            "deploy",
            std::slice::from_ref(&release),
            LIMITS,
        )
        .unwrap();
    let Step::HostCall(pending) = instance
        .resume(&mut worker_a, &mut host_a, u64::MAX)
        .unwrap()
    else {
        panic!("expected deferred request_approval");
    };
    assert_eq!(
        host_a.audit,
        vec![(String::from("prepare"), String::from("payments@2.4.0"))]
    );
    assert!(host_a.rollouts.is_empty());

    let meta = SealMeta::new("k-2026-01", "deploy:payments:2.4.0", 1_765_357_500_000);
    let sealed = instance
        .snapshot_sealed(&worker_a, Some(&pending), keyring["k-2026-01"], &meta)
        .unwrap();
    assert!(is_sealed_checkpoint(&sealed));
    worker_a.cancel();

    // Process 2: inspect unauthenticated metadata first to pick the rotated key.
    let inspected = inspect_sealed_checkpoint(&sealed).unwrap();
    assert_eq!(inspected, meta);
    let lookup_key = keyring[inspected.key_id.as_str()];

    // Hostile inputs are rejected BEFORE touching the VM.
    let mut worker_b = Vm::new();
    assert_eq!(
        instance.restore_sealed(
            &mut worker_b,
            &sealed,
            keyring["k-2026-02"],
            Some("deploy:payments:2.4.0"),
            LIMITS,
        ),
        Err(SealedCheckpointError::Seal(SealError::AuthenticationFailed))
    );
    assert_eq!(
        instance.restore_sealed(
            &mut worker_b,
            &sealed,
            lookup_key,
            Some("deploy:billing:1.0.0"),
            LIMITS,
        ),
        Err(SealedCheckpointError::Seal(SealError::WorkflowMismatch {
            expected: String::from("deploy:billing:1.0.0"),
            actual: String::from("deploy:payments:2.4.0"),
        }))
    );

    // Tampering header, metadata, or inner MRCK payload is rejected before VM restore.
    let mut tampered_payload = sealed.clone();
    let payload_byte = tampered_payload.len() - 40;
    tampered_payload[payload_byte] ^= 0x80;
    assert_eq!(
        instance.restore_sealed(
            &mut worker_b,
            &tampered_payload,
            lookup_key,
            Some("deploy:payments:2.4.0"),
            LIMITS,
        ),
        Err(SealedCheckpointError::Seal(SealError::AuthenticationFailed))
    );

    // Valid restore with matching workflow ID and rotated key succeeds and matches baseline bit for bit.
    let (restored_meta, restored_state) = instance
        .restore_sealed(
            &mut worker_b,
            &sealed,
            lookup_key,
            Some("deploy:payments:2.4.0"),
            LIMITS,
        )
        .unwrap();
    assert_eq!(restored_meta, meta);
    let RestoredState::HostCall(restored_call) = restored_state else {
        panic!("expected restored HostCall");
    };
    assert_eq!(
        instance.extern_name(restored_call.extern_idx),
        Some("request_approval")
    );
    assert_eq!(
        restored_call.args,
        vec![
            HostValue::String(String::from("payments")),
            HostValue::String(String::from("2.4.0")),
            HostValue::Int(85),
        ]
    );

    let mut host_b = WorkflowHost::default();
    instance
        .provide(&mut worker_b, Ok(decision_approved("alice")), 5)
        .unwrap();
    let Step::Done(resumed) = instance
        .resume(&mut worker_b, &mut host_b, u64::MAX)
        .unwrap()
    else {
        panic!("expected resumed run to finish");
    };
    assert_eq!(resumed.value, baseline.value);
    assert_eq!(resumed.stats, baseline.stats);
    assert_eq!(
        host_b.rollouts,
        vec![(String::from("payments"), String::from("2.4.0"))]
    );
    assert_eq!(
        host_b.audit,
        vec![
            (String::from("approved"), String::from("alice")),
            (
                String::from("deployed"),
                String::from("live:payments@2.4.0")
            ),
        ]
    );

    // Re-restoring the same sealed checkpoint and providing Rejected stops without rollout.
    let mut worker_c = Vm::new();
    let mut host_c = WorkflowHost::default();
    let (_, RestoredState::HostCall(_)) = instance
        .restore_sealed(
            &mut worker_c,
            &sealed,
            lookup_key,
            Some("deploy:payments:2.4.0"),
            LIMITS,
        )
        .unwrap()
    else {
        panic!("expected HostCall");
    };
    instance
        .provide(&mut worker_c, Ok(decision_rejected("freeze window")), 0)
        .unwrap();
    let Step::Done(denied) = instance
        .resume(&mut worker_c, &mut host_c, u64::MAX)
        .unwrap()
    else {
        panic!("expected denied run to finish");
    };
    assert_eq!(
        denied.value.format_canonical(),
        "Err(\"blocked: freeze window\")"
    );
    assert!(host_c.rollouts.is_empty());
}

#[test]
fn sealed_rejection_leaves_busy_vm_untouched() {
    let program = compile_single(
        "spin",
        "
pub fn count(n: Int) -> Int {
    let mut i = 0
    let mut acc = 0
    while i < n {
        acc += i
        i += 1
    }
    acc
}
",
    )
    .unwrap();
    let (export_idx, _) = program.find_export("count").unwrap();
    let mut host = morrow::NoopHost;
    let key = b"yield-seal-key";
    let meta = SealMeta::new("k1", "wf-spin", 42);

    let mut vm = Vm::new();
    vm.start(&program, export_idx, &[HostValue::Int(20)], LIMITS)
        .unwrap();
    assert!(matches!(
        vm.resume(&program, &mut host, 30).unwrap(),
        Step::Yielded
    ));
    let sealed = snapshot_sealed(&vm, &program, None, key, &meta).unwrap();

    // Passing a tampered envelope to a VM that already has an active run fails on authentication
    // before touching the VM (and does NOT disturb or cancel the active run).
    let mut tampered = sealed.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    assert_eq!(
        restore_sealed(&mut vm, &program, &tampered, key, Some("wf-spin"), LIMITS),
        Err(SealedCheckpointError::Seal(SealError::AuthenticationFailed))
    );

    // A valid envelope against a busy VM reports CheckpointError::Busy without losing state.
    assert_eq!(
        restore_sealed(&mut vm, &program, &sealed, key, Some("wf-spin"), LIMITS),
        Err(SealedCheckpointError::Checkpoint(CheckpointError::Busy))
    );

    // The active run on `vm` still finishes cleanly.
    let Step::Done(orig) = vm.resume(&program, &mut host, u64::MAX).unwrap() else {
        panic!("expected orig to finish");
    };

    // Restoring into an idle VM finishes with identical output and stats.
    let mut vm2 = Vm::new();
    let (got_meta, state) =
        restore_sealed(&mut vm2, &program, &sealed, key, Some("wf-spin"), LIMITS).unwrap();
    assert_eq!(got_meta, meta);
    assert!(matches!(state, RestoredState::Yielded));
    let Step::Done(thawed) = vm2.resume(&program, &mut host, u64::MAX).unwrap() else {
        panic!("expected thawed to finish");
    };
    assert_eq!(thawed.value, orig.value);
    assert_eq!(thawed.stats, orig.stats);

    // An authentic envelope wrapping truncated inner MRCK bytes is rejected by VM restore.
    let bad_inner = seal_checkpoint(b"MRCK\x01\x00", key, &meta).unwrap();
    let (_, raw_inner) = open_sealed_checkpoint(&bad_inner, key, Some("wf-spin")).unwrap();
    assert_eq!(raw_inner, b"MRCK\x01\x00");
    assert!(matches!(
        restore_sealed(&mut vm2, &program, &bad_inner, key, Some("wf-spin"), LIMITS),
        Err(SealedCheckpointError::Checkpoint(
            CheckpointError::Truncated
        ))
    ));
}
