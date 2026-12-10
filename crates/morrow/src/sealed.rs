//! Sealed execution checkpoints (`MRSE` v1): a versioned, HMAC-SHA256 authenticated outer
//! binary envelope around unchanged `MRCK` v1 execution checkpoints.
//!
//! `MRCK` v1 validates structural integrity, program digest, and limit ceilings, but cannot
//! distinguish a well-formed forgery from a genuine checkpoint. `MRSE` v1 authenticates the
//! envelope header, key/workflow metadata, and raw `MRCK` payload together before the VM is
//! ever touched.
//!
//! # Layout (little-endian, fixed-width integers only)
//!
//! | Field | Size | Description |
//! | --- | --- | --- |
//! | `magic` | 4 | ASCII `"MRSE"` ([`SEALED_MAGIC`]) |
//! | `version` | 2 | `u16` format version (`1`, [`SEALED_FORMAT_VERSION`]) |
//! | `flags` | 2 | `u16` reserved flags (must be `0`) |
//! | `key_id_len` | 2 | `u16` UTF-8 byte length of `key_id` |
//! | `key_id` | `key_id_len` | UTF-8 key identifier for host key rotation |
//! | `workflow_id_len` | 2 | `u16` UTF-8 byte length of `workflow_id` |
//! | `workflow_id` | `workflow_id_len` | UTF-8 workflow identifier bound to the checkpoint |
//! | `created_at_ms` | 8 | `u64` caller-supplied timestamp in milliseconds |
//! | `payload_len` | 4 | `u32` byte length of `payload` |
//! | `payload` | `payload_len` | unchanged `MRCK` v1 checkpoint bytes |
//! | `tag` | 32 | HMAC-SHA256 over all preceding bytes (header + metadata + payload) |
//!
//! `created_at_ms` is always supplied by the host; Morrow never reads a wall clock inside
//! its core library or VM. Hosts remain responsible for key management, rotation, replay
//! protection, and external side-effect deduplication.

use std::fmt;

#[cfg(feature = "snapshot")]
use morrow_bytecode::Program;
#[cfg(feature = "snapshot")]
use morrow_core::Limits;
use morrow_core::sha256::sha256;
#[cfg(feature = "snapshot")]
use morrow_vm::{CheckpointError, PendingCall, RestoredState, Vm};

/// Magic bytes opening every sealed checkpoint envelope.
pub const SEALED_MAGIC: [u8; 4] = *b"MRSE";

/// Envelope format version written and accepted by this build.
pub const SEALED_FORMAT_VERSION: u16 = 1;

/// Length in bytes of the trailing HMAC-SHA256 authentication tag.
pub const SEALED_TAG_LEN: usize = 32;

/// Minimum length of a valid `MRSE` v1 envelope (empty metadata and empty payload).
pub const SEALED_MIN_LEN: usize = 4 + 2 + 2 + 2 + 2 + 8 + 4 + SEALED_TAG_LEN;

const HMAC_BLOCK_SIZE: usize = 64;
const HMAC_IPAD: u8 = 0x36;
const HMAC_OPAD: u8 = 0x5c;

/// Envelope metadata authenticated alongside the `MRCK` checkpoint payload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SealMeta {
    /// Key identifier used by hosts to look up the right verification key during rotation.
    pub key_id: String,
    /// Logical workflow or execution instance identifier bound into the MAC.
    pub workflow_id: String,
    /// Caller-supplied creation timestamp in milliseconds (never read from a wall clock here).
    pub created_at_ms: u64,
}

impl SealMeta {
    /// Construct metadata with the given key identifier, workflow identifier, and timestamp.
    pub fn new(
        key_id: impl Into<String>,
        workflow_id: impl Into<String>,
        created_at_ms: u64,
    ) -> Self {
        Self {
            key_id: key_id.into(),
            workflow_id: workflow_id.into(),
            created_at_ms,
        }
    }
}

/// Borrowed view of [`SealMeta`] pointing directly into a sealed envelope buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SealMetaRef<'a> {
    pub key_id: &'a str,
    pub workflow_id: &'a str,
    pub created_at_ms: u64,
}

impl SealMetaRef<'_> {
    /// Clone the borrowed strings into an owned [`SealMeta`].
    pub fn to_owned_meta(self) -> SealMeta {
        SealMeta {
            key_id: self.key_id.to_owned(),
            workflow_id: self.workflow_id.to_owned(),
            created_at_ms: self.created_at_ms,
        }
    }
}

/// Why a sealed checkpoint envelope could not be sealed, inspected, or opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SealError {
    /// The signing or verification key is empty.
    EmptyKey,
    /// A metadata string (`key_id` or `workflow_id`) exceeds `u16::MAX` bytes.
    MetadataTooLong(&'static str),
    /// The checkpoint payload exceeds `u32::MAX` bytes.
    PayloadTooLarge,
    /// The bytes do not start with `MRSE`.
    BadMagic,
    /// The envelope format version is not supported by this build.
    UnsupportedVersion(u16),
    /// Reserved flag bits are non-zero.
    UnsupportedFlags(u16),
    /// The input ends before the declared header, metadata, payload, or HMAC tag.
    Truncated,
    /// Unexpected bytes appear after the 32-byte HMAC tag.
    TrailingBytes,
    /// A metadata field is not valid UTF-8.
    InvalidUtf8(&'static str),
    /// The HMAC-SHA256 tag did not match (wrong key or tampered envelope).
    AuthenticationFailed,
    /// The authenticated envelope belongs to a different workflow than expected.
    WorkflowMismatch { expected: String, actual: String },
}

impl fmt::Display for SealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyKey => f.write_str("seal key must not be empty"),
            Self::MetadataTooLong(field) => {
                write!(f, "sealed checkpoint `{field}` exceeds 65535 bytes")
            }
            Self::PayloadTooLarge => f.write_str("checkpoint payload exceeds 4 GiB MRSE v1 limit"),
            Self::BadMagic => f.write_str("not an MRSE sealed checkpoint"),
            Self::UnsupportedVersion(v) => write!(
                f,
                "unsupported sealed checkpoint format v{v} (expected v{SEALED_FORMAT_VERSION})"
            ),
            Self::UnsupportedFlags(flags) => {
                write!(f, "unsupported sealed checkpoint flags 0x{flags:04x}")
            }
            Self::Truncated => f.write_str("sealed checkpoint is truncated"),
            Self::TrailingBytes => f.write_str("sealed checkpoint has trailing bytes"),
            Self::InvalidUtf8(field) => {
                write!(f, "sealed checkpoint `{field}` is not valid UTF-8")
            }
            Self::AuthenticationFailed => {
                f.write_str("sealed checkpoint authentication failed (wrong key or tampered bytes)")
            }
            Self::WorkflowMismatch { expected, actual } => write!(
                f,
                "sealed checkpoint workflow mismatch: expected `{expected}`, got `{actual}`"
            ),
        }
    }
}

impl std::error::Error for SealError {}

/// Error returned by [`snapshot_sealed`] and [`restore_sealed`].
#[cfg(feature = "snapshot")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SealedCheckpointError {
    /// Envelope sealing, parsing, authentication, or workflow check failed.
    Seal(SealError),
    /// Inner `MRCK` snapshot or restore failed.
    Checkpoint(CheckpointError),
}

#[cfg(feature = "snapshot")]
impl From<SealError> for SealedCheckpointError {
    fn from(err: SealError) -> Self {
        Self::Seal(err)
    }
}

#[cfg(feature = "snapshot")]
impl From<CheckpointError> for SealedCheckpointError {
    fn from(err: CheckpointError) -> Self {
        Self::Checkpoint(err)
    }
}

#[cfg(feature = "snapshot")]
impl fmt::Display for SealedCheckpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Seal(err) => fmt::Display::fmt(err, f),
            Self::Checkpoint(err) => fmt::Display::fmt(err, f),
        }
    }
}

#[cfg(feature = "snapshot")]
impl std::error::Error for SealedCheckpointError {}

/// Compute RFC 2104 HMAC-SHA256 using Morrow's zero-dependency SHA-256 implementation.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; HMAC_BLOCK_SIZE];
    if key.len() > HMAC_BLOCK_SIZE {
        let hashed = sha256(key);
        if let Some(dst) = key_block.get_mut(..32) {
            dst.copy_from_slice(&hashed);
        }
    } else if let Some(dst) = key_block.get_mut(..key.len()) {
        dst.copy_from_slice(key);
    }

    let mut ipad = [HMAC_IPAD; HMAC_BLOCK_SIZE];
    let mut opad = [HMAC_OPAD; HMAC_BLOCK_SIZE];
    for ((i, o), &k) in ipad.iter_mut().zip(opad.iter_mut()).zip(key_block.iter()) {
        *i ^= k;
        *o ^= k;
    }

    let mut inner_buf = Vec::with_capacity(HMAC_BLOCK_SIZE.saturating_add(data.len()));
    inner_buf.extend_from_slice(&ipad);
    inner_buf.extend_from_slice(data);
    let inner_digest = sha256(&inner_buf);

    let mut outer_buf = [0u8; HMAC_BLOCK_SIZE + 32];
    if let Some((prefix, suffix)) = outer_buf.split_at_mut_checked(HMAC_BLOCK_SIZE) {
        prefix.copy_from_slice(&opad);
        suffix.copy_from_slice(&inner_digest);
    }
    sha256(&outer_buf)
}

/// Constant-time equality comparison for two 32-byte MAC tags.
fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    core::hint::black_box(diff) == 0
}

/// Returns `true` when `bytes` begins with the `MRSE` sealed checkpoint magic.
pub fn is_sealed_checkpoint(bytes: &[u8]) -> bool {
    bytes.starts_with(&SEALED_MAGIC)
}

struct ParsedEnvelope<'a> {
    meta: SealMetaRef<'a>,
    payload: &'a [u8],
    signed_bytes: &'a [u8],
    tag: &'a [u8; 32],
}

fn parse_envelope(bytes: &[u8]) -> Result<ParsedEnvelope<'_>, SealError> {
    let (magic, rest) = bytes.split_first_chunk::<4>().ok_or(SealError::Truncated)?;
    if *magic != SEALED_MAGIC {
        return Err(SealError::BadMagic);
    }
    let (version_bytes, rest) = rest.split_first_chunk::<2>().ok_or(SealError::Truncated)?;
    let version = u16::from_le_bytes(*version_bytes);
    if version != SEALED_FORMAT_VERSION {
        return Err(SealError::UnsupportedVersion(version));
    }
    let (flags_bytes, rest) = rest.split_first_chunk::<2>().ok_or(SealError::Truncated)?;
    let flags = u16::from_le_bytes(*flags_bytes);
    if flags != 0 {
        return Err(SealError::UnsupportedFlags(flags));
    }

    let (key_id_len_bytes, rest) = rest.split_first_chunk::<2>().ok_or(SealError::Truncated)?;
    let key_id_len = usize::from(u16::from_le_bytes(*key_id_len_bytes));
    let (key_id_bytes, rest) = rest
        .split_at_checked(key_id_len)
        .ok_or(SealError::Truncated)?;
    let key_id =
        core::str::from_utf8(key_id_bytes).map_err(|_| SealError::InvalidUtf8("key_id"))?;

    let (workflow_id_len_bytes, rest) =
        rest.split_first_chunk::<2>().ok_or(SealError::Truncated)?;
    let workflow_id_len = usize::from(u16::from_le_bytes(*workflow_id_len_bytes));
    let (workflow_id_bytes, rest) = rest
        .split_at_checked(workflow_id_len)
        .ok_or(SealError::Truncated)?;
    let workflow_id = core::str::from_utf8(workflow_id_bytes)
        .map_err(|_| SealError::InvalidUtf8("workflow_id"))?;

    let (created_bytes, rest) = rest.split_first_chunk::<8>().ok_or(SealError::Truncated)?;
    let created_at_ms = u64::from_le_bytes(*created_bytes);

    let (payload_len_bytes, rest) = rest.split_first_chunk::<4>().ok_or(SealError::Truncated)?;
    let payload_len = usize::try_from(u32::from_le_bytes(*payload_len_bytes))
        .map_err(|_| SealError::Truncated)?;

    let (payload, tag_rest) = rest
        .split_at_checked(payload_len)
        .ok_or(SealError::Truncated)?;
    let (tag, trailing) = tag_rest
        .split_first_chunk::<32>()
        .ok_or(SealError::Truncated)?;
    if !trailing.is_empty() {
        return Err(SealError::TrailingBytes);
    }

    let signed_len = bytes
        .len()
        .checked_sub(SEALED_TAG_LEN)
        .ok_or(SealError::Truncated)?;
    let signed_bytes = bytes.get(..signed_len).ok_or(SealError::Truncated)?;

    Ok(ParsedEnvelope {
        meta: SealMetaRef {
            key_id,
            workflow_id,
            created_at_ms,
        },
        payload,
        signed_bytes,
        tag,
    })
}

/// Wrap `mrck_bytes` in an `MRSE` v1 envelope authenticated with HMAC-SHA256 using `key`.
pub fn seal_checkpoint(
    mrck_bytes: &[u8],
    key: &[u8],
    meta: &SealMeta,
) -> Result<Vec<u8>, SealError> {
    if key.is_empty() {
        return Err(SealError::EmptyKey);
    }
    let key_id_bytes = meta.key_id.as_bytes();
    let key_id_len =
        u16::try_from(key_id_bytes.len()).map_err(|_| SealError::MetadataTooLong("key_id"))?;
    let workflow_id_bytes = meta.workflow_id.as_bytes();
    let workflow_id_len = u16::try_from(workflow_id_bytes.len())
        .map_err(|_| SealError::MetadataTooLong("workflow_id"))?;
    let payload_len = u32::try_from(mrck_bytes.len()).map_err(|_| SealError::PayloadTooLarge)?;

    let total_len = SEALED_MIN_LEN
        .checked_add(key_id_bytes.len())
        .and_then(|n| n.checked_add(workflow_id_bytes.len()))
        .and_then(|n| n.checked_add(mrck_bytes.len()))
        .ok_or(SealError::PayloadTooLarge)?;

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&SEALED_MAGIC);
    out.extend_from_slice(&SEALED_FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&key_id_len.to_le_bytes());
    out.extend_from_slice(key_id_bytes);
    out.extend_from_slice(&workflow_id_len.to_le_bytes());
    out.extend_from_slice(workflow_id_bytes);
    out.extend_from_slice(&meta.created_at_ms.to_le_bytes());
    out.extend_from_slice(&payload_len.to_le_bytes());
    out.extend_from_slice(mrck_bytes);

    let tag = hmac_sha256(key, &out);
    out.extend_from_slice(&tag);
    Ok(out)
}

/// Inspect unauthenticated `MRSE` v1 header metadata without verifying the HMAC tag.
///
/// Hosts use this before key lookup to read `key_id` (for key rotation) or `workflow_id`.
/// The returned metadata MUST NOT be trusted until [`open_sealed_checkpoint`] succeeds.
pub fn inspect_sealed_checkpoint(sealed_bytes: &[u8]) -> Result<SealMeta, SealError> {
    parse_envelope(sealed_bytes).map(|parsed| parsed.meta.to_owned_meta())
}

/// Zero-copy variant of [`inspect_sealed_checkpoint`] borrowing `key_id` and `workflow_id`
/// directly from `sealed_bytes`.
pub fn inspect_sealed_checkpoint_borrowed(
    sealed_bytes: &[u8],
) -> Result<SealMetaRef<'_>, SealError> {
    parse_envelope(sealed_bytes).map(|parsed| parsed.meta)
}

/// Verify an `MRSE` v1 envelope's structure, HMAC-SHA256 tag, and optional expected workflow ID,
/// returning the authenticated metadata and inner `MRCK` checkpoint bytes.
///
/// Constant-time MAC verification runs before `expected_workflow_id` is compared so tampered
/// envelopes always report [`SealError::AuthenticationFailed`].
pub fn open_sealed_checkpoint(
    sealed_bytes: &[u8],
    key: &[u8],
    expected_workflow_id: Option<&str>,
) -> Result<(SealMeta, Vec<u8>), SealError> {
    if key.is_empty() {
        return Err(SealError::EmptyKey);
    }
    let parsed = parse_envelope(sealed_bytes)?;
    let expected_tag = hmac_sha256(key, parsed.signed_bytes);
    if !ct_eq_32(&expected_tag, parsed.tag) {
        return Err(SealError::AuthenticationFailed);
    }
    if let Some(expected) = expected_workflow_id
        && parsed.meta.workflow_id != expected
    {
        return Err(SealError::WorkflowMismatch {
            expected: expected.to_owned(),
            actual: parsed.meta.workflow_id.to_owned(),
        });
    }
    Ok((parsed.meta.to_owned_meta(), parsed.payload.to_vec()))
}

/// Snapshot a suspended VM run to `MRCK` v1 bytes and immediately wrap it in an `MRSE` v1
/// sealed envelope.
///
/// The VM run is untouched on both success and error.
#[cfg(feature = "snapshot")]
pub fn snapshot_sealed(
    vm: &Vm,
    program: &Program,
    pending: Option<&PendingCall>,
    key: &[u8],
    meta: &SealMeta,
) -> Result<Vec<u8>, SealedCheckpointError> {
    if key.is_empty() {
        return Err(SealedCheckpointError::Seal(SealError::EmptyKey));
    }
    let mrck = vm.snapshot(program, pending)?;
    let sealed = seal_checkpoint(&mrck, key, meta)?;
    Ok(sealed)
}

/// Authenticate and open an `MRSE` v1 envelope, then restore its inner `MRCK` v1 checkpoint
/// into the idle `vm`.
///
/// Envelope framing, HMAC-SHA256 authentication, and workflow ID matching are verified
/// completely BEFORE [`Vm::restore`] is called; on any error `vm` is untouched.
#[cfg(feature = "snapshot")]
pub fn restore_sealed(
    vm: &mut Vm,
    program: &Program,
    sealed_bytes: &[u8],
    key: &[u8],
    expected_workflow_id: Option<&str>,
    max_limits: Limits,
) -> Result<(SealMeta, RestoredState), SealedCheckpointError> {
    let (meta, mrck) = open_sealed_checkpoint(sealed_bytes, key, expected_workflow_id)?;
    let restored = vm.restore(program, &mrck, max_limits)?;
    Ok((meta, restored))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects
    )]

    use morrow_core::sha256::digest_hex;

    use super::*;

    #[test]
    fn rfc_4231_hmac_sha256_vectors() {
        // Test Case 1
        assert_eq!(
            digest_hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // Test Case 2
        assert_eq!(
            digest_hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test Case 3
        assert_eq!(
            digest_hex(&hmac_sha256(&[0xaa; 20], &[0xdd; 50])),
            "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
        );
        // Test Case 4
        let key4: Vec<u8> = (1u8..=25).collect();
        assert_eq!(
            digest_hex(&hmac_sha256(&key4, &[0xcd; 50])),
            "82558a389a443c0ea4cc819899f2083a85f0faa3e578f8077a2e3ff46729665b"
        );
        // Test Case 5 (full 32-byte digest; RFC 4231 truncates to first 16 bytes)
        assert_eq!(
            digest_hex(&hmac_sha256(&[0x0c; 20], b"Test With Truncation")),
            "a3b6167473100ee06e0c796c2955552bfa6f7c0a6a8aef8b93f860aab0cd20c5"
        );
        // Test Case 6 (key larger than 64-byte block size)
        assert_eq!(
            digest_hex(&hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
        // Test Case 7 (both key and data larger than block size)
        assert_eq!(
            digest_hex(&hmac_sha256(
                &[0xaa; 131],
                b"This is a test using a larger than block-size key and a larger than block-size \
                  data. The key needs to be hashed before being used by the HMAC algorithm."
            )),
            "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2"
        );
    }

    #[test]
    fn seal_inspect_open_roundtrip_and_rejections() {
        let key = b"super-secret-hmac-key";
        let payload = b"MRCK-example-payload-bytes";
        let meta = SealMeta::new("key-2026-q4", "deploy/prod-42", 1_765_357_500_000);

        let sealed = seal_checkpoint(payload, key, &meta).unwrap();
        assert!(is_sealed_checkpoint(&sealed));
        assert_eq!(
            sealed.len(),
            SEALED_MIN_LEN + meta.key_id.len() + meta.workflow_id.len() + payload.len()
        );

        let inspected = inspect_sealed_checkpoint(&sealed).unwrap();
        assert_eq!(inspected, meta);

        let (opened_meta, opened_payload) =
            open_sealed_checkpoint(&sealed, key, Some("deploy/prod-42")).unwrap();
        assert_eq!(opened_meta, meta);
        assert_eq!(opened_payload, payload);

        // None skips workflow ID constraint.
        let (opened_any, _) = open_sealed_checkpoint(&sealed, key, None).unwrap();
        assert_eq!(opened_any, meta);

        // Workflow mismatch rejected after authentication.
        assert_eq!(
            open_sealed_checkpoint(&sealed, key, Some("deploy/other")),
            Err(SealError::WorkflowMismatch {
                expected: String::from("deploy/other"),
                actual: String::from("deploy/prod-42"),
            })
        );

        // Wrong key rejected.
        assert_eq!(
            open_sealed_checkpoint(&sealed, b"wrong-key", Some("deploy/prod-42")),
            Err(SealError::AuthenticationFailed)
        );

        // Empty key rejected.
        assert_eq!(
            seal_checkpoint(payload, b"", &meta),
            Err(SealError::EmptyKey)
        );
        assert_eq!(
            open_sealed_checkpoint(&sealed, b"", None),
            Err(SealError::EmptyKey)
        );

        // Bit flip anywhere in metadata, timestamp, payload, or tag is rejected.
        for offset in [10, 20, 35, sealed.len() - 40, sealed.len() - 1] {
            let mut tampered = sealed.clone();
            tampered[offset] ^= 0x01;
            let err = open_sealed_checkpoint(&tampered, key, Some("deploy/prod-42")).unwrap_err();
            assert!(
                matches!(
                    err,
                    SealError::AuthenticationFailed
                        | SealError::InvalidUtf8(_)
                        | SealError::Truncated
                        | SealError::TrailingBytes
                ),
                "unexpected error at offset {offset}: {err:?}"
            );
        }

        // Magic, version, flags, truncation, and trailing bytes rejected.
        let mut bad_magic = sealed.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            inspect_sealed_checkpoint(&bad_magic),
            Err(SealError::BadMagic)
        );

        let mut bad_ver = sealed.clone();
        bad_ver[4] = 2;
        assert_eq!(
            inspect_sealed_checkpoint(&bad_ver),
            Err(SealError::UnsupportedVersion(2))
        );

        let mut bad_flags = sealed.clone();
        bad_flags[6] = 1;
        assert_eq!(
            inspect_sealed_checkpoint(&bad_flags),
            Err(SealError::UnsupportedFlags(1))
        );

        let mut truncated = sealed.clone();
        truncated.pop();
        assert_eq!(
            open_sealed_checkpoint(&truncated, key, None),
            Err(SealError::Truncated)
        );

        let mut trailing = sealed;
        trailing.push(0);
        assert_eq!(
            open_sealed_checkpoint(&trailing, key, None),
            Err(SealError::TrailingBytes)
        );
    }

    #[test]
    fn rejects_invalid_utf8_in_metadata_and_oversized_metadata() {
        let key = b"k";
        let too_long = "a".repeat(usize::from(u16::MAX) + 1);
        assert_eq!(
            seal_checkpoint(b"x", key, &SealMeta::new(too_long.clone(), "", 0)),
            Err(SealError::MetadataTooLong("key_id"))
        );
        assert_eq!(
            seal_checkpoint(b"x", key, &SealMeta::new("", too_long, 0)),
            Err(SealError::MetadataTooLong("workflow_id"))
        );

        let mut sealed = seal_checkpoint(b"x", key, &SealMeta::new("ab", "cd", 0)).unwrap();
        sealed[10] = 0xff;
        assert_eq!(
            inspect_sealed_checkpoint(&sealed),
            Err(SealError::InvalidUtf8("key_id"))
        );

        let mut sealed = seal_checkpoint(b"x", key, &SealMeta::new("ab", "cd", 0)).unwrap();
        sealed[14] = 0xff;
        assert_eq!(
            inspect_sealed_checkpoint(&sealed),
            Err(SealError::InvalidUtf8("workflow_id"))
        );
    }
}
