//! Footprint probe: full Morrow (default `compiler` feature). Compiles `.mr` source, calls
//! `fib(22)`, and optionally writes the MRBC image to the second argument.
use morrow::{HostValue, Limits, Linker, Vm, compile_single, encode};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().unwrap_or_default();
    let source = std::fs::read_to_string(&path).unwrap_or_default();
    let limits = Limits {
        fuel: 100_000_000,
        ..Limits::default()
    };
    let program = match compile_single("fib", &source) {
        Ok(program) => program,
        Err(diags) => {
            println!("error: {diags:?}");
            return;
        }
    };
    if let Some(out) = args.next() {
        if let Err(err) = std::fs::write(&out, encode(&program)) {
            println!("error: {err}");
            return;
        }
    }
    let result = Linker::<()>::new()
        .instantiate(&program)
        .map_err(|e| e.to_string())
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
