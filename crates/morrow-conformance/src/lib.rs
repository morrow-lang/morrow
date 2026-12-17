//! Shared conformance corpus runner and deterministic simulation testing (DST) harness.
//!
//! - [`corpus`] runs the declarative `conformance/**` cases shared by every Morrow port.
//! - [`oracle`] is an independent naive AST interpreter used for differential testing.
//! - [`dst`] generates seeded well-typed programs, compares the VM against the oracle,
//!   injects exact resource-boundary faults, and fuzzes encoded bytecode images.
//! - [`refine`] generates programs around refined types and contracts and checks that the
//!   static prover never accepts a program whose internal refinements fail at runtime.
//! - [`checkpoint`] freezes stepped runs to `MRCK` bytes at random suspension points, thaws
//!   them into fresh VMs, and requires bit-for-bit agreement with the uninterrupted run.
//! - [`testhost`] holds the standard deterministic host stubs bound by `//! host: testhost`.

pub mod checkpoint;
pub mod checkpoint_fuzz;
pub mod corpus;
pub mod dst;
pub mod json;
pub mod oracle;
pub mod refine;
pub mod testhost;
pub mod workload;

pub const CONFORMANCE_SCHEMA_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use morrow_core::{Limits, canonicalize_float};

    #[test]
    fn wave0_smoke() {
        let _ = morrow::Vm::new();
        let _ = morrow_bytecode::MAGIC;
        let _ = morrow_syntax::lex(morrow_core::SourceId(0), "", &mut Vec::new());
        assert_eq!(morrow_ffi::morrow_abi_version(), 1);
        assert_eq!(
            canonicalize_float(-0.0).unwrap().to_bits(),
            0.0_f64.to_bits()
        );
        assert!(Limits::default().fuel > 0);
    }
}
