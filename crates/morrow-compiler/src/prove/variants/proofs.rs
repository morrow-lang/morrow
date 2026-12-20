//! Kani proof harnesses for the 256-bit variant sets: `set`, `below`, `contains`, `len`,
//! `is_empty` and `disjoint` match set semantics for every set and index; `indices` is
//! checked on the empty set and on any set of up to two members (a whole symbolic
//! 64-bit word needed about 10 GB of memory); and a join keeps every possible variant.
//!
//! Harnesses leak `Variants` values with `core::mem::forget`: their drop glue reaches
//! `AVal`, whose recursive drop CBMC would otherwise unroll without bound (see
//! `prove/proofs.rs`). Code that reads or writes the payload map (`remove`, `only`,
//! `join_payloads`) is not covered: CBMC did not finish it within 200 seconds.

use super::{Bits, Variants};
use alloc::rc::Rc;

fn any_bits() -> Bits {
    Bits(kani::any())
}

/// Membership read straight from the words, as the model the operations are checked against.
fn model(bits: Bits, idx: u8) -> bool {
    let word = bits.0.get(usize::from(idx / 64)).copied().unwrap_or(0);
    (word >> (idx % 64)) & 1 == 1
}

/// Setting or clearing one index changes that index only.
#[kani::proof]
fn set_changes_one_index() {
    let before = any_bits();
    let idx: u8 = kani::any();
    let on: bool = kani::any();
    let mut after = before;
    after.set(idx, on);
    let other: u8 = kani::any();
    assert!(after.contains(idx) == on);
    if other != idx {
        assert!(after.contains(other) == before.contains(other));
    }
    assert!(before.contains(other) == model(before, other));
}

/// `below(count)` holds exactly the indices under `count`.
#[kani::proof]
#[kani::unwind(257)]
fn below_holds_indices_under_count() {
    let count: u8 = kani::any();
    let idx: u8 = kani::any();
    assert!(Bits::below(count).contains(idx) == (idx < count));
}

/// `len` counts members, and `is_empty` means no index is a member.
#[kani::proof]
#[kani::unwind(5)]
fn len_and_is_empty_match_members() {
    assert!(Bits::default().len() == 0 && Bits::default().is_empty());
    let bits = any_bits();
    let idx: u8 = kani::any();
    let [w0, w1, w2, w3] = bits.0;
    assert!(bits.is_empty() == (w0 == 0 && w1 == 0 && w2 == 0 && w3 == 0));
    if bits.is_empty() {
        assert!(!bits.contains(idx));
        assert!(bits.len() == 0);
    } else {
        assert!(bits.len() > 0);
    }
    if bits.contains(idx) {
        let mut without = bits;
        without.set(idx, false);
        assert!(without.len() + 1 == bits.len());
    }
}

/// `indices` yields every member exactly once, ascending, and nothing else. Checked on sets
/// with members in at most two words to keep the unrolled iterator small.
#[kani::proof]
#[kani::unwind(10)]
fn indices_yield_members_ascending() {
    let lo: u8 = kani::any();
    let hi: u8 = kani::any();
    let mut bits = Bits::default();
    bits.set(lo, true);
    bits.set(hi, true);
    let mut it = bits.indices();
    let first = it.next();
    let second = it.next();
    let third = it.next();
    assert!(third.is_none());
    if lo == hi {
        assert!(first == Some(lo) && second.is_none());
    } else {
        assert!(first == Some(lo.min(hi)) && second == Some(lo.max(hi)));
    }
    assert!(Bits::default().indices().next().is_none());
}

fn any_variants() -> Variants {
    let possible = any_bits();
    // `bare` only ever marks possible variants.
    let bare = possible.zip(any_bits(), |p, b| p & b);
    Variants {
        possible,
        bare,
        payloads: Rc::default(),
    }
}

/// The join of two variant sets keeps every variant either side may hold, marks a variant
/// bare only when each side that may hold it knows it is bare, and adds nothing else.
///
/// This checks `join_bits`, the set part of `Variants::join`. Joining payload facts calls
/// `join_in` recursively over `AVal`, which CBMC cannot bound here.
#[kani::proof]
#[kani::unwind(5)]
fn join_over_approximates() {
    let a = any_variants();
    let b = any_variants();
    let (possible, bare) = Variants::join_bits(&a, &b);
    let idx: u8 = kani::any();
    assert!(possible.contains(idx) == (a.contains(idx) || b.contains(idx)));
    if bare.contains(idx) {
        assert!(!a.contains(idx) || a.bare.contains(idx));
        assert!(!b.contains(idx) || b.bare.contains(idx));
        assert!(possible.contains(idx));
    }
    core::mem::forget((a, b));
}

/// `disjoint` holds exactly when no variant is possible in both, checked against the words.
#[kani::proof]
#[kani::unwind(5)]
fn disjoint_matches_intersection() {
    let a = any_variants();
    let b = any_variants();
    let idx: u8 = kani::any();
    let words_disjoint = (0..4).all(|i| a.possible.0[i] & b.possible.0[i] == 0);
    assert!(a.disjoint(&b) == words_disjoint);
    if a.contains(idx) && b.contains(idx) {
        assert!(!a.disjoint(&b));
    }
    core::mem::forget((a, b));
}
