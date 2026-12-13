#![cfg(feature = "compiler")]
#![allow(clippy::unwrap_used)]
use morrow::{HostValue, Limits, Linker, Vm, compile_single};

#[test]
fn returning_from_slice_loop_needs_only_the_input_list() {
    let program = compile_single(
        "main",
        "
pub fn first(xs: List<Int>) -> Int {
    for i, x in xs.slice(1, xs.len()) { return i + x }
    -1
}
",
    )
    .unwrap();
    let instance = Linker::<()>::new().instantiate(&program).unwrap();
    let input = [HostValue::List((0..32_768).map(HostValue::Int).collect())];
    let limits = Limits {
        fuel: 17_000,
        memory_bytes: 530_000,
        ..Limits::default()
    };
    let result = instance
        .call(&mut Vm::new(), &mut (), "first", &input, limits)
        .unwrap();
    assert_eq!(result.value, HostValue::Int(1));
}
