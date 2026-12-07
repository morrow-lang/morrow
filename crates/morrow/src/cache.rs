//! Bytecode cache envelope: a compiled `MRBC` image tagged with the fingerprint of the
//! sources it was compiled from, so hosts can skip recompiling unchanged scripts.
//!
//! # Layout
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0 | 8 | magic `MRBCACHE` |
//! | 8 | 2 | envelope version, little-endian (`1`) |
//! | 10 | 2 | `MRBC` format version of the embedded image, little-endian |
//! | 12 | 32 | source fingerprint ([`source_fingerprint`]) |
//! | 44 | .. | the `MRBC` image ([`crate::encode`]) |
//!
//! Decoding checks the magic, both versions, and the fingerprint before the image itself is
//! fully validated by [`crate::load_program`]. Storing and loading the bytes is the host's job.

use std::fmt;
use std::sync::Arc;

use morrow_bytecode::{DecodeError, FORMAT_VERSION, Program, encode, required_versions};
use morrow_core::sha256::sha256;
use morrow_core::{SourceSet, is_reserved_std_module};

use crate::load_program;

/// First eight bytes of every cache envelope.
pub const CACHE_MAGIC: [u8; 8] = *b"MRBCACHE";

/// Version of the envelope layout written by [`CacheEnvelope::encode`].
pub const CACHE_ENVELOPE_VERSION: u16 = 1;

/// Length of the fixed envelope header in bytes.
pub const CACHE_HEADER_LEN: usize = 44;

/// Domain separator mixed into every fingerprint.
const FINGERPRINT_TAG: &[u8] = b"morrow-cache-fingerprint-v1";

fn push_len_prefixed(buf: &mut Vec<u8>, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(bytes);
}

/// Deterministic SHA-256 fingerprint of a compilation input.
///
/// Covers the Morrow crate version (which pins the bundled standard library and compiler),
/// the bytecode format version, the root module name, and every user module's name and text
/// in name order. Bundled `std.*` modules are skipped, since the version covers them, so the
/// fingerprint is the same before and after the standard library is installed. Editing any
/// script or interface module, renaming one, or changing the root changes the fingerprint.
pub fn source_fingerprint(sources: &SourceSet, root: &str) -> [u8; 32] {
    let mut files: Vec<(&str, &str)> = sources
        .files()
        .iter()
        .filter(|f| !is_reserved_std_module(&f.name))
        .map(|f| (f.name.as_str(), f.text.as_str()))
        .collect();
    files.sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut buf = Vec::new();
    push_len_prefixed(&mut buf, FINGERPRINT_TAG);
    push_len_prefixed(&mut buf, env!("CARGO_PKG_VERSION").as_bytes());
    buf.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    push_len_prefixed(&mut buf, root.as_bytes());
    let count = u64::try_from(files.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&count.to_le_bytes());
    for (name, text) in files {
        push_len_prefixed(&mut buf, name.as_bytes());
        push_len_prefixed(&mut buf, text.as_bytes());
    }
    sha256(&buf)
}

/// Why a cache envelope could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheError {
    /// Shorter than the fixed header.
    Truncated,
    /// Does not start with `MRBCACHE`.
    BadMagic,
    /// Written by an unknown envelope layout.
    UnsupportedEnvelope(u16),
    /// The embedded image uses a bytecode format this build cannot load.
    UnsupportedFormat(u16),
    /// Compiled from different sources (or a different Morrow version); recompile.
    Stale,
    /// The embedded image failed bytecode validation.
    Decode(DecodeError),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(
                f,
                "cache entry is shorter than its {CACHE_HEADER_LEN}-byte header"
            ),
            Self::BadMagic => f.write_str("cache entry does not start with `MRBCACHE`"),
            Self::UnsupportedEnvelope(v) => write!(
                f,
                "unsupported cache envelope version {v} (expected {CACHE_ENVELOPE_VERSION})"
            ),
            Self::UnsupportedFormat(v) => write!(
                f,
                "cache entry holds MRBC format version {v}, but this build reads up to {FORMAT_VERSION}"
            ),
            Self::Stale => f.write_str("cache entry was compiled from different sources"),
            Self::Decode(err) => write!(f, "cache entry holds invalid bytecode: {err}"),
        }
    }
}

impl std::error::Error for CacheError {}

/// A parsed cache envelope (see the module docs for the layout).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEnvelope {
    /// `MRBC` format version of [`CacheEnvelope::image`].
    pub mrbc_version: u16,
    /// Fingerprint of the sources the image was compiled from.
    pub fingerprint: [u8; 32],
    /// The `MRBC` image, not yet validated.
    pub image: Vec<u8>,
}

impl CacheEnvelope {
    /// Wrap `program`'s `MRBC` encoding with `fingerprint` (from [`source_fingerprint`]).
    pub fn encode(program: &Program, fingerprint: [u8; 32]) -> Vec<u8> {
        let image = encode(program);
        let (mrbc_version, _) = required_versions(program);
        let mut out = Vec::with_capacity(CACHE_HEADER_LEN.saturating_add(image.len()));
        out.extend_from_slice(&CACHE_MAGIC);
        out.extend_from_slice(&CACHE_ENVELOPE_VERSION.to_le_bytes());
        out.extend_from_slice(&mrbc_version.to_le_bytes());
        out.extend_from_slice(&fingerprint);
        out.extend_from_slice(&image);
        out
    }

    /// Split `bytes` into header fields and image, checking magic and versions only.
    pub fn parse(bytes: &[u8]) -> Result<Self, CacheError> {
        let (magic, rest) = bytes
            .split_first_chunk::<8>()
            .ok_or(CacheError::Truncated)?;
        let (envelope, rest) = rest.split_first_chunk::<2>().ok_or(CacheError::Truncated)?;
        let (mrbc, rest) = rest.split_first_chunk::<2>().ok_or(CacheError::Truncated)?;
        let (fingerprint, image) = rest
            .split_first_chunk::<32>()
            .ok_or(CacheError::Truncated)?;
        if *magic != CACHE_MAGIC {
            return Err(CacheError::BadMagic);
        }
        let envelope = u16::from_le_bytes(*envelope);
        if envelope != CACHE_ENVELOPE_VERSION {
            return Err(CacheError::UnsupportedEnvelope(envelope));
        }
        let mrbc_version = u16::from_le_bytes(*mrbc);
        if mrbc_version == 0 || mrbc_version > FORMAT_VERSION {
            return Err(CacheError::UnsupportedFormat(mrbc_version));
        }
        Ok(Self {
            mrbc_version,
            fingerprint: *fingerprint,
            image: image.to_vec(),
        })
    }

    /// Load the program in `bytes` if it was compiled from sources with `expected_fingerprint`.
    ///
    /// Returns [`CacheError::Stale`] on a fingerprint mismatch, before the image is decoded.
    pub fn decode(
        bytes: &[u8],
        expected_fingerprint: [u8; 32],
    ) -> Result<Arc<Program>, CacheError> {
        let envelope = Self::parse(bytes)?;
        if envelope.fingerprint != expected_fingerprint {
            return Err(CacheError::Stale);
        }
        let program = load_program(&envelope.image).map_err(CacheError::Decode)?;
        let (actual, _) = required_versions(&program);
        if actual != envelope.mrbc_version {
            return Err(CacheError::Decode(DecodeError::new(format!(
                "envelope declares MRBC format version {}, but the image is version {actual}",
                envelope.mrbc_version
            ))));
        }
        Ok(program)
    }
}

#[cfg(all(test, feature = "compiler"))]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects
    )]

    use super::*;
    use crate::{CompileLimits, compile};

    fn sources(text: &str) -> SourceSet {
        let mut set = SourceSet::new();
        set.add("main", text).unwrap();
        set
    }

    #[test]
    fn round_trips_and_detects_staleness() {
        let set = sources("pub fn main() -> Int { 41 + 1 }");
        let fp = source_fingerprint(&set, "main");
        let program = compile(&set, "main", &CompileLimits::default()).unwrap();
        let bytes = CacheEnvelope::encode(&program, fp);
        assert!(bytes.starts_with(b"MRBCACHE\x01\x00"));
        let loaded = CacheEnvelope::decode(&bytes, fp).unwrap();
        assert_eq!(encode(&loaded), encode(&program));

        let edited = source_fingerprint(&sources("pub fn main() -> Int { 43 }"), "main");
        assert_ne!(edited, fp);
        assert_eq!(
            CacheEnvelope::decode(&bytes, edited).err(),
            Some(CacheError::Stale)
        );
        assert_ne!(source_fingerprint(&set, "other"), fp);

        assert_eq!(
            CacheEnvelope::decode(&bytes[..10], fp).err(),
            Some(CacheError::Truncated)
        );
        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert_eq!(
            CacheEnvelope::decode(&bad, fp).err(),
            Some(CacheError::BadMagic)
        );
        let mut bad = bytes.clone();
        bad[8] = 9;
        assert_eq!(
            CacheEnvelope::decode(&bad, fp).err(),
            Some(CacheError::UnsupportedEnvelope(9))
        );
        let mut bad = bytes;
        bad.truncate(bad.len() - 1);
        assert!(matches!(
            CacheEnvelope::decode(&bad, fp),
            Err(CacheError::Decode(_))
        ));
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn fingerprint_ignores_installed_std_modules() {
        let set = sources("pub fn main() -> Int { 1 }");
        let mut augmented = set.clone();
        crate::install_std(&mut augmented).unwrap();
        assert!(augmented.files().len() > set.files().len());
        assert_eq!(
            source_fingerprint(&set, "main"),
            source_fingerprint(&augmented, "main")
        );
    }
}
