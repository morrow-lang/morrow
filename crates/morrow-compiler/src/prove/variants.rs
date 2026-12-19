//! Possible variants of an enum value, with facts about their payloads.
//!
//! The sets are bits, and only known payload facts take space (shared between copies), so
//! copying, narrowing and joining a value cost the same whatever the size of its enum.
use super::{AVal, Work, addr, join_in, memo};
use alloc::{collections::BTreeMap, rc::Rc, vec::Vec};

#[cfg(kani)]
mod proofs;

/// Facts about the payload values of variants, by variant.
pub(super) type Payloads = Rc<BTreeMap<u8, Vec<AVal>>>;

/// Identity of a pair of variant sets for [`Work`]'s memo: their shared payload facts and
/// the variants they hold.
pub(super) type PairKey = (usize, usize, [u64; 4], [u64; 4]);

/// A set of variant indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Bits([u64; 4]);

impl Bits {
    /// Variants `0..count`.
    fn below(count: u8) -> Self {
        let mut out = Self::default();
        for idx in 0..count {
            out.set(idx, true);
        }
        out
    }

    fn set(&mut self, idx: u8, on: bool) {
        let bit = 1_u64.checked_shl(u32::from(idx % 64)).unwrap_or(0);
        if let Some(word) = self.0.get_mut(usize::from(idx / 64)) {
            if on {
                *word |= bit;
            } else {
                *word &= !bit;
            }
        }
    }

    fn contains(self, idx: u8) -> bool {
        let bit = 1_u64.checked_shl(u32::from(idx % 64)).unwrap_or(0);
        self.0
            .get(usize::from(idx / 64))
            .is_some_and(|word| word & bit != 0)
    }

    fn zip(self, other: Self, f: impl Fn(u64, u64) -> u64) -> Self {
        let mut out = Self::default();
        for ((o, a), b) in out.0.iter_mut().zip(self.0).zip(other.0) {
            *o = f(a, b);
        }
        out
    }

    fn len(self) -> usize {
        let ones: u32 = self.0.iter().map(|w| w.count_ones()).sum();
        usize::try_from(ones).unwrap_or(usize::MAX)
    }

    fn is_empty(self) -> bool {
        self.0.iter().all(|w| *w == 0)
    }

    /// The indices in the set, ascending.
    fn indices(self) -> impl Iterator<Item = u8> {
        self.0.into_iter().zip(0_u8..).flat_map(|(word, w)| {
            let mut rest = word;
            core::iter::from_fn(move || {
                if rest == 0 {
                    return None;
                }
                let bit = rest.trailing_zeros();
                rest &= rest.wrapping_sub(1);
                u8::try_from(bit)
                    .ok()
                    .and_then(|b| w.checked_mul(64)?.checked_add(b))
            })
        })
    }
}

/// Possible variants (by index), each with facts about its payload: known payload values
/// (none for a payload-free variant) or nothing, when the variant was narrowed from an
/// unknown value. An unknown payload never compares equal to anything.
#[derive(Debug, Clone)]
pub(super) struct Variants {
    possible: Bits,
    /// Possible variants known to carry no payload.
    bare: Bits,
    /// Facts about the payload values of possible variants that carry some. A possible
    /// variant in neither `bare` nor here has an unknown payload.
    payloads: Payloads,
}

impl Variants {
    /// The identity of the pair `(a, b)` for a memo.
    pub(super) fn pair_key(a: &Self, b: &Self) -> PairKey {
        (
            addr(&a.payloads),
            addr(&b.payloads),
            a.possible.0,
            b.possible.0,
        )
    }

    /// One possible variant with payload facts `payload` (`None`: unknown).
    pub(super) fn one(idx: u8, payload: Option<Vec<AVal>>) -> Self {
        Self::from_pairs([(idx, payload)])
    }

    pub(super) fn from_pairs(pairs: impl IntoIterator<Item = (u8, Option<Vec<AVal>>)>) -> Self {
        let mut out = Self {
            possible: Bits::default(),
            bare: Bits::default(),
            payloads: Rc::default(),
        };
        let mut payloads = BTreeMap::new();
        for (idx, payload) in pairs {
            out.possible.set(idx, true);
            match payload {
                Some(values) if values.is_empty() => out.bare.set(idx, true),
                Some(values) => {
                    payloads.insert(idx, values);
                }
                None => {}
            }
        }
        out.payloads = Rc::new(payloads);
        out
    }

    /// Every variant `0..count`, each with an unknown payload.
    pub(super) fn any(count: u8) -> Self {
        Self {
            possible: Bits::below(count),
            bare: Bits::default(),
            payloads: Rc::default(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.possible.len()
    }

    pub(super) fn contains(&self, idx: u8) -> bool {
        self.possible.contains(idx)
    }

    /// `None` if `idx` is impossible, else its payload facts (`None`: unknown), as the map
    /// lookup this replaces.
    #[allow(clippy::option_option)]
    pub(super) fn get(&self, idx: u8) -> Option<Option<&[AVal]>> {
        if !self.possible.contains(idx) {
            None
        } else if self.bare.contains(idx) {
            Some(Some(&[]))
        } else {
            Some(self.payloads.get(&idx).map(Vec::as_slice))
        }
    }

    /// The possible variants with their payload facts, ascending.
    pub(super) fn iter(&self) -> impl Iterator<Item = (u8, Option<&[AVal]>)> {
        self.possible
            .indices()
            .filter_map(|idx| self.get(idx).map(|payload| (idx, payload)))
    }

    /// The only possible variant, if there is one.
    pub(super) fn single(&self) -> Option<(u8, Option<&[AVal]>)> {
        if self.len() == 1 {
            self.iter().next()
        } else {
            None
        }
    }

    /// Whether no variant is possible in both.
    pub(super) fn disjoint(&self, other: &Self) -> bool {
        self.possible.zip(other.possible, |a, b| a & b).is_empty()
    }

    /// Rule `idx` out.
    pub(super) fn remove(&mut self, idx: u8) {
        self.possible.set(idx, false);
        self.bare.set(idx, false);
        if self.payloads.contains_key(&idx) {
            Rc::make_mut(&mut self.payloads).remove(&idx);
        }
    }

    /// Only `idx`, if it is possible (otherwise nothing).
    pub(super) fn only(&self, idx: u8) -> Self {
        let pairs = self
            .get(idx)
            .map(|payload| (idx, payload.map(<[AVal]>::to_vec)));
        Self::from_pairs(pairs)
    }

    /// The payload facts of possible variant `idx`, filled in by `unknown` when they are
    /// unknown; `None` if `idx` is impossible or carries no payload.
    pub(super) fn payload_mut(
        &mut self,
        idx: u8,
        unknown: impl FnOnce() -> Vec<AVal>,
    ) -> Option<&mut Vec<AVal>> {
        if !self.possible.contains(idx) || self.bare.contains(idx) {
            return None;
        }
        let values = Rc::make_mut(&mut self.payloads)
            .entry(idx)
            .or_insert_with(unknown);
        if values.is_empty() {
            return None;
        }
        Some(values)
    }

    /// Whether `a` and `b` are the same facts, comparing payload facts by `same`.
    pub(super) fn same(a: &Self, b: &Self, same: &dyn Fn(&AVal, &AVal) -> bool) -> bool {
        a.possible == b.possible
            && a.bare == b.bare
            && (Rc::ptr_eq(&a.payloads, &b.payloads)
                || (a.payloads.len() == b.payloads.len()
                    && a.payloads
                        .iter()
                        .zip(b.payloads.iter())
                        .all(|((i, p), (j, q))| {
                            i == j && p.len() == q.len() && p.iter().zip(q).all(|(x, y)| same(x, y))
                        })))
    }

    /// Facts that hold for a value with facts `a` or `b`.
    pub(super) fn join(a: &Self, b: &Self, work: &Work) -> Self {
        let (possible, bare) = Self::join_bits(a, b);
        let payloads = if Rc::ptr_eq(&a.payloads, &b.payloads) {
            Rc::clone(&a.payloads)
        } else {
            memo(&work.variants, Self::pair_key(a, b), || {
                Self::join_payloads(a, b, work)
            })
        };
        Self {
            possible,
            bare,
            payloads,
        }
    }

    /// The possible and bare variants of the join of `a` and `b`.
    fn join_bits(a: &Self, b: &Self) -> (Bits, Bits) {
        let possible = a.possible.zip(b.possible, |x, y| x | y);
        // Bare where every side that may hold the variant knows it is bare.
        let bare = a
            .bare
            .zip(a.possible, |bare, possible| bare | !possible)
            .zip(
                b.bare.zip(b.possible, |bare, possible| bare | !possible),
                |x, y| x & y,
            )
            .zip(possible, |x, y| x & y);
        (possible, bare)
    }

    fn join_payloads(a: &Self, b: &Self, work: &Work) -> Payloads {
        let mut out = BTreeMap::new();
        for (idx, p) in a.payloads.iter() {
            match b.payloads.get(idx) {
                Some(q) if p.len() == q.len() => {
                    out.insert(
                        *idx,
                        p.iter().zip(q).map(|(x, y)| join_in(x, y, work)).collect(),
                    );
                }
                // Facts on one side only, or different shapes: unknown.
                Some(_) => {}
                None if b.possible.contains(*idx) => {}
                None => {
                    out.insert(*idx, p.clone());
                }
            }
        }
        for (idx, q) in b.payloads.iter() {
            if !a.possible.contains(*idx) {
                out.insert(*idx, q.clone());
            }
        }
        Rc::new(out)
    }
}
