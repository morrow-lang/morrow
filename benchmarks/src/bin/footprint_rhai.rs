//! Match the full Morrow footprint probe by compiling a file and calling fib(22).
use rhai::{Engine, Scope, module_resolvers::DummyModuleResolver};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).unwrap_or_default();
    let source = std::fs::read_to_string(path)?;
    let mut engine = Engine::new();
    engine.set_module_resolver(DummyModuleResolver::new());
    let ast = engine.compile(&source)?;
    let result: i64 = engine.call_fn(&mut Scope::new(), &ast, "fib", (22_i64,))?;
    println!("Int({result})");
    Ok(())
}
