//! The prover's environment: a persistent map from local slots to abstract values.
//!
//! The prover saves the environment before every branch, peek and predicate evaluation and
//! joins the environments of branches afterwards. With a plain map each of those costs time
//! proportional to the number of live slots, so a function with `n` locals and `n` branches
//! took `O(n²)`. This map is a treap whose shape depends only on its key set (each key's
//! priority is a fixed hash of the key), with shared, reference-counted nodes:
//!
//! - cloning is `O(1)`;
//! - `insert` and `remove` copy one root-to-node path, `O(log n)` expected;
//! - [`Env::join`] skips every subtree the two sides still share, so joining the states
//!   after a branch costs time proportional to what the branch changed.
//!
//! Values are compared by identity only to skip work: [`Env::join`] gives exactly the
//! result of joining every common key, because joining a value with itself returns it.

use alloc::rc::Rc;
use core::cmp::Ordering;

type Link<V> = Option<Rc<Node<V>>>;

struct Node<V> {
    key: u32,
    val: Rc<V>,
    left: Link<V>,
    right: Link<V>,
}

/// Heap order of the treap: a node outranks every key below it. Distinct keys never tie.
const fn rank(key: u32) -> (u32, u32) {
    // A fixed bijective mix (the 32-bit MurmurHash3 finalizer), so slot numbers handed out
    // in order still give a balanced tree.
    let mut hash = key;
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85EB_CA6B);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xC2B2_AE35);
    hash ^= hash >> 16;
    (hash, key)
}

fn node<V>(key: u32, val: Rc<V>, left: Link<V>, right: Link<V>) -> Rc<Node<V>> {
    Rc::new(Node {
        key,
        val,
        left,
        right,
    })
}

/// `(keys below key, value at key, keys above key)`.
fn split<V>(link: Option<&Rc<Node<V>>>, key: u32) -> (Link<V>, Option<Rc<V>>, Link<V>) {
    let Some(n) = link else {
        return (None, None, None);
    };
    match key.cmp(&n.key) {
        Ordering::Equal => (n.left.clone(), Some(n.val.clone()), n.right.clone()),
        Ordering::Less => {
            let (below, found, above) = split(n.left.as_ref(), key);
            let rest = node(n.key, n.val.clone(), above, n.right.clone());
            (below, found, Some(rest))
        }
        Ordering::Greater => {
            let (below, found, above) = split(n.right.as_ref(), key);
            let rest = node(n.key, n.val.clone(), n.left.clone(), below);
            (Some(rest), found, above)
        }
    }
}

/// Concatenate two treaps whose keys are all below / all above each other.
fn concat<V>(low: Option<&Rc<Node<V>>>, high: Option<&Rc<Node<V>>>) -> Link<V> {
    match (low, high) {
        (None, other) | (other, None) => other.cloned(),
        (Some(x), Some(y)) => Some(if rank(x.key) > rank(y.key) {
            let right = concat(x.right.as_ref(), high);
            node(x.key, x.val.clone(), x.left.clone(), right)
        } else {
            let left = concat(low, y.left.as_ref());
            node(y.key, y.val.clone(), left, y.right.clone())
        }),
    }
}

fn insert<V>(link: Option<&Rc<Node<V>>>, key: u32, val: Rc<V>) -> Rc<Node<V>> {
    let Some(n) = link else {
        return node(key, val, None, None);
    };
    if key != n.key && rank(key) > rank(n.key) {
        // `key` is absent below `n` (it would outrank `n`), so it becomes this subtree's root.
        let (below, _, above) = split(link, key);
        return node(key, val, below, above);
    }
    match key.cmp(&n.key) {
        Ordering::Equal => node(key, val, n.left.clone(), n.right.clone()),
        Ordering::Less => {
            let left = insert(n.left.as_ref(), key, val);
            node(n.key, n.val.clone(), Some(left), n.right.clone())
        }
        Ordering::Greater => {
            let right = insert(n.right.as_ref(), key, val);
            node(n.key, n.val.clone(), n.left.clone(), Some(right))
        }
    }
}

/// `link` without `key`, and the removed value; `None` (nothing changes) when `key` is
/// absent.
fn remove<V>(link: Option<&Rc<Node<V>>>, key: u32) -> Option<(Link<V>, Rc<V>)> {
    let n = link?;
    match key.cmp(&n.key) {
        Ordering::Equal => Some((concat(n.left.as_ref(), n.right.as_ref()), n.val.clone())),
        Ordering::Less => {
            let (left, val) = remove(n.left.as_ref(), key)?;
            let rest = node(n.key, n.val.clone(), left, n.right.clone());
            Some((Some(rest), val))
        }
        Ordering::Greater => {
            let (right, val) = remove(n.right.as_ref(), key)?;
            let rest = node(n.key, n.val.clone(), n.left.clone(), right);
            Some((Some(rest), val))
        }
    }
}

fn same<V>(ours: Option<&Rc<Node<V>>>, theirs: Option<&Rc<Node<V>>>) -> bool {
    match (ours, theirs) {
        (None, None) => true,
        (Some(x), Some(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

/// Keys present on both sides, each with `merge` of its two values.
fn join<V>(
    ours: Option<&Rc<Node<V>>>,
    theirs: Option<&Rc<Node<V>>>,
    merge: &dyn Fn(&V, &V) -> V,
) -> Link<V> {
    let (Some(n), Some(_)) = (ours, theirs) else {
        return None;
    };
    if same(ours, theirs) {
        return ours.cloned();
    }
    let (below, found, above) = split(theirs, n.key);
    let left = join(n.left.as_ref(), below.as_ref(), merge);
    let right = join(n.right.as_ref(), above.as_ref(), merge);
    let Some(other) = found else {
        return concat(left.as_ref(), right.as_ref());
    };
    let val = if Rc::ptr_eq(&n.val, &other) {
        n.val.clone()
    } else {
        Rc::new(merge(&n.val, &other))
    };
    if Rc::ptr_eq(&val, &n.val)
        && same(left.as_ref(), n.left.as_ref())
        && same(right.as_ref(), n.right.as_ref())
    {
        return ours.cloned();
    }
    Some(node(n.key, val, left, right))
}

/// Persistent slot map; see the module documentation.
pub(super) struct Env<V> {
    root: Link<V>,
}

impl<V> Clone for Env<V> {
    fn clone(&self) -> Self {
        Self {
            root: self.root.clone(),
        }
    }
}

impl<V> Default for Env<V> {
    fn default() -> Self {
        Self { root: None }
    }
}

impl<V: Clone> Env<V> {
    pub(super) fn clear(&mut self) {
        self.root = None;
    }

    pub(super) fn get(&self, key: u32) -> Option<&V> {
        let mut cur = self.root.as_ref();
        while let Some(n) = cur {
            cur = match key.cmp(&n.key) {
                Ordering::Equal => return Some(&n.val),
                Ordering::Less => n.left.as_ref(),
                Ordering::Greater => n.right.as_ref(),
            };
        }
        None
    }

    pub(super) fn insert(&mut self, key: u32, val: V) {
        self.root = Some(insert(self.root.as_ref(), key, Rc::new(val)));
    }

    pub(super) fn remove(&mut self, key: u32) -> Option<V> {
        let (root, val) = remove(self.root.as_ref(), key)?;
        self.root = root;
        Some(Rc::try_unwrap(val).unwrap_or_else(|shared| (*shared).clone()))
    }

    /// The keys present in both maps, each with `merge` of its two values.
    pub(super) fn join(ours: &Self, theirs: &Self, merge: &dyn Fn(&V, &V) -> V) -> Self {
        Self {
            root: join(ours.root.as_ref(), theirs.root.as_ref(), merge),
        }
    }
}

/// Whether two treaps hold the same keys with equal values. Treaps with the same key set
/// have the same shape, so the walk is node by node, skipping shared subtrees.
fn equal<V>(
    ours: Option<&Rc<Node<V>>>,
    theirs: Option<&Rc<Node<V>>>,
    eq: &dyn Fn(&V, &V) -> bool,
) -> bool {
    match (ours, theirs) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            Rc::ptr_eq(x, y)
                || (x.key == y.key
                    && (Rc::ptr_eq(&x.val, &y.val) || eq(&x.val, &y.val))
                    && equal(x.left.as_ref(), y.left.as_ref(), eq)
                    && equal(x.right.as_ref(), y.right.as_ref(), eq))
        }
        _ => false,
    }
}

fn values<'v, V>(link: Option<&'v Rc<Node<V>>>, out: &mut alloc::vec::Vec<&'v V>) {
    if let Some(n) = link {
        values(n.left.as_ref(), out);
        out.push(&n.val);
        values(n.right.as_ref(), out);
    }
}

/// Persistent vector of a fixed length (the fields of a record value): `O(1)` copies,
/// `O(log n)` updates, and a pointwise [`PVec::join`] that skips what both sides share.
pub(super) struct PVec<V> {
    map: Env<V>,
    len: usize,
}

impl<V> Clone for PVec<V> {
    fn clone(&self) -> Self {
        Self {
            map: self.map.clone(),
            len: self.len,
        }
    }
}

impl<V: Clone> PVec<V> {
    pub(super) fn from_vec(items: alloc::vec::Vec<V>) -> Self {
        let mut map = Env::default();
        let len = items.len();
        for (i, v) in items.into_iter().enumerate() {
            if let Ok(key) = u32::try_from(i) {
                map.insert(key, v);
            }
        }
        Self { map, len }
    }

    pub(super) const fn len(&self) -> usize {
        self.len
    }

    /// The address of the shared contents (0 when empty): equal for copies.
    pub(super) fn id(&self) -> usize {
        self.map
            .root
            .as_ref()
            .map_or(0, |root| Rc::as_ptr(root).addr())
    }

    pub(super) fn get(&self, i: usize) -> Option<&V> {
        self.map.get(u32::try_from(i).ok()?)
    }

    /// Apply `f` to item `i`; `None` (nothing changes) when `i` is out of range.
    pub(super) fn update<T>(&mut self, i: usize, f: impl FnOnce(&mut V) -> T) -> Option<T> {
        let key = u32::try_from(i).ok()?;
        let mut v = self.map.get(key)?.clone();
        let out = f(&mut v);
        self.map.insert(key, v);
        Some(out)
    }

    /// Pointwise `merge` of two vectors of the same length.
    pub(super) fn join(ours: &Self, theirs: &Self, merge: &dyn Fn(&V, &V) -> V) -> Self {
        Self {
            map: Env::join(&ours.map, &theirs.map, merge),
            len: ours.len,
        }
    }

    pub(super) fn to_vec(&self) -> alloc::vec::Vec<&V> {
        let mut out = alloc::vec::Vec::with_capacity(self.len);
        values(self.map.root.as_ref(), &mut out);
        out
    }
}

impl<V: Clone> PVec<V> {
    /// Whether `a` and `b` have the same items by `eq`, skipping what they share.
    pub(super) fn equal_by(a: &Self, b: &Self, eq: &dyn Fn(&V, &V) -> bool) -> bool {
        a.len == b.len && equal(a.map.root.as_ref(), b.map.root.as_ref(), eq)
    }
}

impl<V: Clone + PartialEq> PartialEq for PVec<V> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && equal(self.map.root.as_ref(), other.map.root.as_ref(), &|a, b| {
                a == b
            })
    }
}

impl<V: Clone + core::fmt::Debug> core::fmt::Debug for PVec<V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.to_vec()).finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing
    )]

    use super::{Env, Node, PVec, same};
    use alloc::collections::BTreeMap;
    use alloc::rc::Rc;
    use alloc::vec::Vec;

    fn entries(env: &Env<u64>) -> Vec<(u32, u64)> {
        fn walk(link: Option<&Rc<Node<u64>>>, out: &mut Vec<(u32, u64)>) {
            if let Some(n) = link {
                walk(n.left.as_ref(), out);
                out.push((n.key, *n.val));
                walk(n.right.as_ref(), out);
            }
        }
        let mut out = Vec::new();
        walk(env.root.as_ref(), &mut out);
        out
    }

    fn depth(link: Option<&Rc<Node<u64>>>) -> usize {
        link.map_or(0, |n| {
            1 + depth(n.left.as_ref()).max(depth(n.right.as_ref()))
        })
    }

    /// A deterministic pseudo-random sequence for the model test.
    fn lcg(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *state >> 33
    }

    fn model_entries(model: &BTreeMap<u32, u64>) -> Vec<(u32, u64)> {
        model.iter().map(|(k, v)| (*k, *v)).collect()
    }

    #[test]
    fn matches_a_btree_map_model() {
        let mut state = 7;
        let mut env: Env<u64> = Env::default();
        let mut model: BTreeMap<u32, u64> = BTreeMap::new();
        let mut snapshots: Vec<(Env<u64>, BTreeMap<u32, u64>)> = Vec::new();
        let merge = |a: &u64, b: &u64| *a.max(b) + u64::from(a != b);
        for step in 0..4_000_u64 {
            let key = u32::try_from(lcg(&mut state) % 300).unwrap();
            match lcg(&mut state) % 5 {
                0 => assert_eq!(env.remove(key), model.remove(&key)),
                1 => snapshots.push((env.clone(), model.clone())),
                2 if !snapshots.is_empty() => {
                    let i = usize::try_from(lcg(&mut state)).unwrap() % snapshots.len();
                    let (other, other_model) = &snapshots[i];
                    env = Env::join(&env, other, &merge);
                    model = model
                        .iter()
                        .filter_map(|(k, a)| other_model.get(k).map(|b| (*k, merge(a, b))))
                        .collect();
                }
                _ => {
                    env.insert(key, step);
                    model.insert(key, step);
                }
            }
            assert_eq!(env.get(key).copied(), model.get(&key).copied());
            assert_eq!(entries(&env), model_entries(&model));
        }
        // Later writes never changed a saved state.
        for (snap, snap_model) in &snapshots {
            assert_eq!(entries(snap), model_entries(snap_model));
        }
    }

    #[test]
    fn persistent_vectors_update_join_and_compare() {
        let a = PVec::from_vec((0..1_000_u64).collect());
        let mut b = a.clone();
        assert_eq!(b.update(7, |v| *v = 70), Some(()));
        assert_eq!(b.update(1_000, |v| *v = 0), None);
        assert_eq!(
            (a.get(7), b.get(7), b.get(8), b.len()),
            (Some(&7), Some(&70), Some(&8), 1_000)
        );
        assert!(a != b && a == a.clone());
        let joined = PVec::join(&a, &b, &|x: &u64, y: &u64| *x.max(y));
        assert_eq!(joined.get(7), Some(&70));
        assert_eq!(joined.to_vec().len(), 1_000);
        assert_eq!(joined, b);
    }

    #[test]
    fn sequential_slots_stay_balanced_and_joins_share_untouched_subtrees() {
        let mut env: Env<u64> = Env::default();
        for k in 0..100_000 {
            env.insert(k, u64::from(k));
        }
        let depth = depth(env.root.as_ref());
        assert!(depth < 60, "depth {depth}");
        let mut branch = env.clone();
        branch.insert(5, 0);
        let joined = Env::join(&env, &branch, &|a: &u64, b: &u64| *a.min(b));
        assert_eq!(joined.get(5), Some(&0));
        assert_eq!(joined.get(99_999), Some(&99_999));
        // The side of the root the branch did not touch is the very same subtree.
        let (Some(a), Some(b)) = (&env.root, &joined.root) else {
            panic!("empty map");
        };
        assert!(same(a.left.as_ref(), b.left.as_ref()) || same(a.right.as_ref(), b.right.as_ref()));
        let unchanged = Env::join(&env, &env.clone(), &|a: &u64, _: &u64| *a);
        assert!(same(unchanged.root.as_ref(), env.root.as_ref()));
    }
}
