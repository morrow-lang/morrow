//! Standard deterministic conformance host stubs bound by `//! host: testhost`.
//!
//! The matching Morrow interface module lives in `conformance/host/testhost.mr`:
//!
//! ```morrow
//! pub extern fn echo_int(x: Int) -> Int
//! pub extern fn echo_str(s: String) -> String
//! pub extern fn fail_with(msg: String) -> Int
//! pub extern fn charge_fuel(amount: Int) -> Int
//! pub extern fn bad_type() -> Int
//! ```

use morrow::{HostCtx, HostError, HostValue, LinkError, Linker};

/// Module name every host stub is qualified with.
pub const TESTHOST_MODULE: &str = "testhost";

/// Canonical Morrow source of the `testhost` interface module.
pub const TESTHOST_SOURCE: &str = "pub extern fn echo_int(x: Int) -> Int

pub extern fn echo_str(s: String) -> String

pub extern fn fail_with(msg: String) -> Int

pub extern fn charge_fuel(amount: Int) -> Int

pub extern fn bad_type() -> Int
";

fn single_arg(args: &[HostValue]) -> Result<&HostValue, HostError> {
    match args {
        [one] => Ok(one),
        _ => Err(HostError::new(format!(
            "expected exactly 1 argument, got {}",
            args.len()
        ))),
    }
}

fn echo_int(args: &[HostValue]) -> Result<HostValue, HostError> {
    match single_arg(args)? {
        HostValue::Int(n) => Ok(HostValue::Int(*n)),
        other => Err(HostError::new(format!(
            "echo_int: expected Int, got {other:?}"
        ))),
    }
}

fn echo_str(args: &[HostValue]) -> Result<HostValue, HostError> {
    match single_arg(args)? {
        HostValue::String(s) => Ok(HostValue::String(s.clone())),
        other => Err(HostError::new(format!(
            "echo_str: expected String, got {other:?}"
        ))),
    }
}

fn fail_with(args: &[HostValue]) -> Result<HostValue, HostError> {
    match single_arg(args)? {
        HostValue::String(s) => Err(HostError::new(s.clone())),
        other => Err(HostError::new(format!(
            "fail_with: expected String, got {other:?}"
        ))),
    }
}

fn charge_fuel(ctx: &mut HostCtx<'_>, args: &[HostValue]) -> Result<HostValue, HostError> {
    let HostValue::Int(n) = single_arg(args)? else {
        return Err(HostError::new("charge_fuel: expected Int"));
    };
    let amount = u64::try_from(*n).map_err(|_| HostError::new("charge_fuel: negative amount"))?;
    ctx.charge_fuel(amount)
        .map_err(|kind| HostError::new(format!("charge_fuel: {kind}")))?;
    Ok(HostValue::Int(*n))
}

/// Bind all standard `testhost.*` stubs into `linker`.
pub fn bind_testhost<S: 'static>(linker: &mut Linker<S>) -> Result<(), LinkError> {
    linker.bind("testhost.echo_int", |_ctx, _state: &mut S, args| {
        echo_int(args)
    })?;
    linker.bind("testhost.echo_str", |_ctx, _state: &mut S, args| {
        echo_str(args)
    })?;
    linker.bind("testhost.fail_with", |_ctx, _state: &mut S, args| {
        fail_with(args)
    })?;
    linker.bind("testhost.charge_fuel", |ctx, _state: &mut S, args| {
        charge_fuel(ctx, args)
    })?;
    linker.bind("testhost.bad_type", |_ctx, _state: &mut S, _args| {
        Ok(HostValue::String(String::from("not an Int")))
    })?;
    Ok(())
}
