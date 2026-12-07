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

use morrow::{Host, HostCtx, HostError, HostReply, HostValue, LinkError, Linker, Program};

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

/// Reply a deferred host would deliver for `testhost.<name>(args)` through `Vm::provide`:
/// the callback result plus the fuel a synchronous callback would have charged through
/// `HostCtx::charge_fuel`.
pub fn deferred_reply(
    qualified_name: &str,
    args: &[HostValue],
) -> (Result<HostValue, HostError>, u64) {
    match qualified_name {
        "testhost.echo_int" => (echo_int(args), 0),
        "testhost.echo_str" => (echo_str(args), 0),
        "testhost.fail_with" => (fail_with(args), 0),
        "testhost.bad_type" => (Ok(HostValue::String(String::from("not an Int"))), 0),
        "testhost.charge_fuel" => match single_arg(args) {
            Ok(HostValue::Int(n)) => u64::try_from(*n).map_or_else(
                |_| (Err(HostError::new("charge_fuel: negative amount")), 0),
                |amount| (Ok(HostValue::Int(*n)), amount),
            ),
            Ok(_) => (Err(HostError::new("charge_fuel: expected Int")), 0),
            Err(e) => (Err(e), 0),
        },
        other => (Err(HostError::new(format!("unbound extern `{other}`"))), 0),
    }
}

/// `Host` implementation of the standard stubs for driving stepped runs directly on a `Vm`.
///
/// Externs are resolved by their qualified name in `program`. In deferred mode every call
/// returns `HostReply::Pending`; the driver answers it with [`deferred_reply`] through
/// `Vm::provide`, which must behave exactly like the synchronous callback.
pub struct TesthostDispatch<'p> {
    program: &'p Program,
    deferred: bool,
}

impl<'p> TesthostDispatch<'p> {
    pub const fn new(program: &'p Program, deferred: bool) -> Self {
        Self { program, deferred }
    }

    /// Qualified name of extern `extern_idx`, if it exists.
    pub fn extern_name(&self, extern_idx: u32) -> Option<&'p str> {
        let program: &'p Program = self.program;
        let idx = usize::try_from(extern_idx).ok()?;
        program.externs.get(idx).map(|e| e.qualified_name.as_str())
    }
}

impl Host for TesthostDispatch<'_> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        match self.extern_name(extern_idx) {
            Some("testhost.charge_fuel") => charge_fuel(ctx, args),
            Some(name) => deferred_reply(name, args).0,
            None => Err(HostError::new(format!("unbound extern index {extern_idx}"))),
        }
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        if self.deferred {
            Ok(HostReply::Pending)
        } else {
            self.call(extern_idx, args, ctx).map(HostReply::Value)
        }
    }
}
