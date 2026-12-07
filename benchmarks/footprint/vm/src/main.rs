//! Footprint probe: Morrow VM only (`default-features = false`). Loads precompiled MRBC,
//! links it, and calls `fib(22)`.
use morrow::{HostValue, Limits, Linker, Vm, load_program};

fn main() {
    let path = std::env::args().nth(1).unwrap_or_default();
    let bytes = std::fs::read(&path).unwrap_or_default();
    let limits = Limits {
        fuel: 100_000_000,
        ..Limits::default()
    };
    let result = load_program(&bytes)
        .map_err(|e| e.to_string())
        .and_then(|program| {
            Linker::<()>::new()
                .instantiate(&program)
                .map_err(|e| e.to_string())
        })
        .and_then(|inst| {
            inst.call(
                &mut Vm::new(),
                &mut (),
                "fib",
                &[HostValue::Int(22)],
                limits,
            )
            .map_err(|e| e.to_string())
        });
    match result {
        Ok(outcome) => println!("{:?}", outcome.value),
        Err(err) => println!("error: {err}"),
    }
}
