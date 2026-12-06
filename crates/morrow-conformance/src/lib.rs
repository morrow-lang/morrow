//! Shared conformance corpus runner and deterministic simulation testing (DST) harness.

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
