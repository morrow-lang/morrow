//! Deterministic seeded mutation tests: malformed input must never panic.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

mod common;

use common::{SplitMix64, fix_total_len, pub_const_program, rich_program, single_func};
use morrow_bytecode::{Op, decode, disassemble, encode, encode_inst, validate};

const SEEDS: u64 = 500;

fn mutate(rng: &mut SplitMix64, image: &[u8]) -> Vec<u8> {
    let mut bytes = image.to_vec();
    let rounds = 1 + rng.below(4);
    for _ in 0..rounds {
        if bytes.is_empty() {
            bytes.push(rng.byte());
            continue;
        }
        let at = rng.below(bytes.len());
        match rng.below(6) {
            0 => bytes[at] ^= 1 << rng.below(8),
            1 => bytes[at] = rng.byte(),
            2 => bytes.truncate(at),
            3 => bytes.insert(at, rng.byte()),
            4 => {
                let end = (at + 1 + rng.below(8)).min(bytes.len());
                bytes.drain(at..end);
            }
            _ => {
                // Overwrite a little-endian u32 with an extreme value, which
                // targets counts, lengths, and indices.
                let v = [0u32, 1, 0x7F, 0xFFFF, 0x00FF_FFFF, u32::MAX][rng.below(6)];
                for (i, b) in v.to_le_bytes().into_iter().enumerate() {
                    if let Some(slot) = bytes.get_mut(at + i) {
                        *slot = b;
                    }
                }
            }
        }
    }
    // Usually repair `total_len` so mutations reach the section decoders.
    if rng.below(4) != 0 && bytes.len() >= 16 {
        fix_total_len(&mut bytes);
    }
    bytes
}

#[test]
fn byte_mutations_never_panic() {
    let images = [
        encode(&rich_program()),
        encode(&pub_const_program()),
        encode(&single_func(
            1,
            2,
            &[(Op::Load, 0), (Op::Dup, 0), (Op::AddI, 0), (Op::Ret, 0)],
        )),
    ];
    let mut accepted = 0u32;
    for seed in 0..SEEDS {
        let mut rng = SplitMix64(seed);
        for image in &images {
            let mutated = mutate(&mut rng, image);
            if let Ok(program) = decode(&mutated) {
                accepted += 1;
                // Anything accepted must be valid, canonical, and printable.
                validate(&program).unwrap();
                assert_eq!(
                    encode(&program),
                    mutated,
                    "seed {seed}: non-canonical image"
                );
                let _ = disassemble(&program);
            }
        }
    }
    // Sanity check that the fuzzer is not trivially rejecting everything at
    // the header; some single-byte changes (e.g. debug line numbers) are valid.
    assert!(accepted > 0, "no mutated image was accepted");
}

#[test]
fn random_instruction_words_never_panic_validator() {
    let base = rich_program();
    let ops: Vec<Op> = (0u8..=0xFF).filter_map(Op::from_byte).collect();
    for seed in 0..SEEDS {
        let mut rng = SplitMix64(seed ^ 0xC0DE);
        let mut program = base.clone();
        for _ in 0..=rng.below(3) {
            let at = rng.below(program.code.len());
            let word = if rng.below(8) == 0 {
                u32::try_from(rng.next_u64() & 0xFFFF_FFFF).unwrap()
            } else {
                let op = ops[rng.below(ops.len())];
                let operand = u32::try_from(rng.below(16)).unwrap();
                encode_inst(op, operand).unwrap()
            };
            program.code[at] = word;
        }
        let verdict = validate(&program);
        let _ = disassemble(&program);
        let decoded = decode(&encode(&program));
        assert_eq!(verdict.is_ok(), decoded.is_ok(), "seed {seed}");
    }
}
