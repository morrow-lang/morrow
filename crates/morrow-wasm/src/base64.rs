//! Standard padded base64 (RFC 4648 §4) for checkpoint bytes in JSON.
//!
//! Decoding is strict: it rejects whitespace, missing padding, padding before the
//! last group, and non-zero bits left over in a padded group, so every byte string
//! has exactly one accepted encoding.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3).saturating_mul(4));
    for chunk in bytes.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let group = byte(0).wrapping_shl(16) | byte(1).wrapping_shl(8) | byte(2);
        let sextets = [
            group.wrapping_shr(18),
            group.wrapping_shr(12),
            group.wrapping_shr(6),
            group,
        ];
        for (i, sextet) in sextets.into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(symbol(sextet));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn symbol(sextet: u32) -> char {
    usize::try_from(sextet & 0x3f)
        .ok()
        .and_then(|i| ALPHABET.get(i))
        .map_or('A', |&b| char::from(b))
}

fn value(c: u8) -> Option<u32> {
    let index = ALPHABET.iter().position(|&a| a == c)?;
    u32::try_from(index).ok()
}

pub fn decode(text: &str) -> Result<Vec<u8>, String> {
    const ERROR: &str = "checkpoint must be standard padded base64";
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err(ERROR.to_owned());
    }
    let groups = bytes.len().checked_div(4).unwrap_or(0);
    let mut out = Vec::with_capacity(groups.saturating_mul(3));
    for (index, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let last = index.saturating_add(1) == groups;
        let mut group = 0u32;
        let mut pad = 0u8;
        for &c in chunk {
            let sextet = if c == b'=' {
                pad = pad.saturating_add(1);
                0
            } else if pad > 0 {
                return Err(ERROR.to_owned());
            } else {
                value(c).ok_or(ERROR)?
            };
            group = group.wrapping_shl(6) | sextet;
        }
        let [_, a, b, c] = group.to_be_bytes();
        let canonical = match pad {
            0 => true,
            1 => last && c == 0,
            2 => last && b == 0 && c == 0,
            _ => false,
        };
        if !canonical {
            return Err(ERROR.to_owned());
        }
        out.push(a);
        if pad < 2 {
            out.push(b);
        }
        if pad < 1 {
            out.push(c);
        }
    }
    Ok(out)
}
