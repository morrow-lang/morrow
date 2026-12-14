//! Minimal strict RFC 8259 JSON reader used to load transcripts (zero dependencies).

use std::collections::BTreeSet;

/// Maximum nesting of arrays and objects accepted by [`parse`].
const MAX_DEPTH: u32 = 512;

/// Maximum object size checked with a linear scan before allocating a lookup index.
/// Keeps small objects free of extra allocations.
const LINEAR_KEY_LIMIT: usize = 16;

/// Maximum open-addressing probes before switching a hostile object to a `BTreeSet`.
const MAX_HASH_PROBES: usize = 64;

/// Parsed JSON value. Numbers keep their source text so integers stay exact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Self>),
    Object(Vec<(String, Self)>),
}

impl Json {
    /// Value of `key` when `self` is an object.
    #[cfg(test)]
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Short name of this value's JSON type, for error messages.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "a boolean",
            Self::Number(_) => "a number",
            Self::String(_) => "a string",
            Self::Array(_) => "an array",
            Self::Object(_) => "an object",
        }
    }
}

/// Handle to a parsed value stored inside a [`JsonArena`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeId(u32);

impl NodeId {
    #[inline]
    fn idx(self) -> usize {
        usize::try_from(self.0).unwrap_or(usize::MAX)
    }
}

/// A borrowed source string slice or an index into [`JsonArena::owned_strings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrRef<'a> {
    Borrowed(&'a str),
    Owned(u32),
}

impl<'a> StrRef<'a> {
    #[inline]
    fn resolve(self, owned: &'a [String]) -> &'a str {
        match self {
            StrRef::Borrowed(text) => text,
            StrRef::Owned(i) => usize::try_from(i)
                .ok()
                .and_then(|idx| owned.get(idx))
                .map_or("", String::as_str),
        }
    }
}

/// Arena-backed JSON node. `Copy` so arena teardown needs no per-node drop pass.
#[derive(Debug, Clone, Copy)]
pub enum ArenaNode<'a> {
    Null,
    Bool(bool),
    Number(&'a str),
    String(StrRef<'a>),
    Array { start: u32, len: u32 },
    Object { start: u32, len: u32 },
}

impl ArenaNode<'_> {
    /// Short name of this value's JSON type, matching [`Json::kind`].
    pub const fn kind(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "a boolean",
            Self::Number(_) => "a number",
            Self::String(_) => "a string",
            Self::Array { .. } => "an array",
            Self::Object { .. } => "an object",
        }
    }
}

/// Flat arena holding one or more parsed JSON documents without per-node heap allocations.
#[derive(Debug, Default)]
pub struct JsonArena<'a> {
    nodes: Vec<ArenaNode<'a>>,
    items: Vec<NodeId>,
    entries: Vec<(StrRef<'a>, NodeId)>,
    owned_strings: Vec<String>,
    item_scratch: Vec<NodeId>,
    entry_scratch: Vec<(StrRef<'a>, NodeId)>,
}

impl<'a> JsonArena<'a> {
    pub const fn new() -> Self {
        Self {
            nodes: Vec::new(),
            items: Vec::new(),
            entries: Vec::new(),
            owned_strings: Vec::new(),
            item_scratch: Vec::new(),
            entry_scratch: Vec::new(),
        }
    }

    /// Parse `text` into this arena with depth and shared value-count budgets.
    pub fn parse_limited(
        &mut self,
        text: &'a str,
        max_depth: u32,
        remaining: &mut usize,
    ) -> Result<NodeId, String> {
        self.item_scratch.clear();
        self.entry_scratch.clear();
        let mut p = Parser {
            text,
            pos: 0,
            max_depth,
            remaining: *remaining,
            arena: self,
        };
        p.skip_ws();
        let root = p.value(0)?;
        p.skip_ws();
        if p.pos < p.bytes().len() {
            return Err(p.error("trailing characters after JSON value"));
        }
        *remaining = p.remaining;
        Ok(root)
    }

    #[inline]
    pub fn node(&self, id: NodeId) -> ArenaNode<'a> {
        self.nodes.get(id.idx()).copied().unwrap_or(ArenaNode::Null)
    }

    #[inline]
    #[cfg(feature = "strict-config")]
    pub fn kind(&self, id: NodeId) -> &'static str {
        self.node(id).kind()
    }

    #[inline]
    pub fn str_ref(&self, s: StrRef<'a>) -> &str {
        s.resolve(&self.owned_strings)
    }

    // Only the consuming DOM conversion may move a decoded escape out of
    // the arena. Typed decoding and provenance share the same immutable data.
    fn take_string(&mut self, s: StrRef<'a>) -> String {
        match s {
            StrRef::Borrowed(text) => text.to_owned(),
            StrRef::Owned(i) => {
                let Some(slot) = usize::try_from(i)
                    .ok()
                    .and_then(|idx| self.owned_strings.get_mut(idx))
                else {
                    return String::new();
                };
                std::mem::take(slot)
            }
        }
    }

    #[inline]
    pub fn items_slice(&self, start: u32, len: u32) -> &[NodeId] {
        let Some(start) = usize::try_from(start).ok() else {
            return &[];
        };
        let Some(len) = usize::try_from(len).ok() else {
            return &[];
        };
        let Some(end) = start.checked_add(len) else {
            return &[];
        };
        self.items.get(start..end).unwrap_or(&[])
    }

    #[inline]
    pub fn item_at(&self, start: u32, offset: u32) -> Option<NodeId> {
        let idx = usize::try_from(start)
            .ok()?
            .checked_add(usize::try_from(offset).ok()?)?;
        self.items.get(idx).copied()
    }

    #[inline]
    pub fn entry_at(&self, start: u32, offset: u32) -> Option<(StrRef<'a>, NodeId)> {
        let idx = usize::try_from(start)
            .ok()?
            .checked_add(usize::try_from(offset).ok()?)?;
        self.entries.get(idx).copied()
    }

    #[inline]
    pub fn entries_slice(&self, start: u32, len: u32) -> &[(StrRef<'a>, NodeId)] {
        let Some(start) = usize::try_from(start).ok() else {
            return &[];
        };
        let Some(len) = usize::try_from(len).ok() else {
            return &[];
        };
        let Some(end) = start.checked_add(len) else {
            return &[];
        };
        self.entries.get(start..end).unwrap_or(&[])
    }

    /// Materialize the subtree at `id` as an owned [`Json`] value without mutating the arena.
    #[cfg(feature = "strict-config")]
    pub fn to_json(&self, id: NodeId) -> Json {
        match self.node(id) {
            ArenaNode::Null => Json::Null,
            ArenaNode::Bool(b) => Json::Bool(b),
            ArenaNode::Number(text) => Json::Number(text.to_owned()),
            ArenaNode::String(s) => Json::String(self.str_ref(s).to_owned()),
            ArenaNode::Array { start, len } => Json::Array(
                self.items_slice(start, len)
                    .iter()
                    .map(|&child| self.to_json(child))
                    .collect(),
            ),
            ArenaNode::Object { start, len } => Json::Object(
                self.entries_slice(start, len)
                    .iter()
                    .map(|&(k, child)| (self.str_ref(k).to_owned(), self.to_json(child)))
                    .collect(),
            ),
        }
    }

    /// Consume the arena and materialize `root` as an owned [`Json`], moving owned strings.
    pub fn into_json(mut self, root: NodeId) -> Json {
        self.take_json(root)
    }

    fn take_json(&mut self, id: NodeId) -> Json {
        match self.node(id) {
            ArenaNode::Null => Json::Null,
            ArenaNode::Bool(b) => Json::Bool(b),
            ArenaNode::Number(text) => Json::Number(text.to_owned()),
            ArenaNode::String(s) => Json::String(self.take_string(s)),
            ArenaNode::Array { start, len } => {
                let count = usize::try_from(len).unwrap_or(0);
                let mut out = Vec::with_capacity(count);
                for offset in 0..len {
                    if let Some(child) = self.item_at(start, offset) {
                        out.push(self.take_json(child));
                    }
                }
                Json::Array(out)
            }
            ArenaNode::Object { start, len } => {
                let count = usize::try_from(len).unwrap_or(0);
                let mut out = Vec::with_capacity(count);
                for offset in 0..len {
                    if let Some((k, child)) = self.entry_at(start, offset) {
                        let key = self.take_string(k);
                        let value = self.take_json(child);
                        out.push((key, value));
                    }
                }
                Json::Object(out)
            }
        }
    }

    #[inline]
    fn push_node(&mut self, node: ArenaNode<'a>) -> Option<NodeId> {
        let id = u32::try_from(self.nodes.len()).ok()?;
        self.nodes.push(node);
        Some(NodeId(id))
    }

    #[inline]
    fn push_owned_string(&mut self, s: String) -> Option<StrRef<'a>> {
        let idx = u32::try_from(self.owned_strings.len()).ok()?;
        self.owned_strings.push(s);
        Some(StrRef::Owned(idx))
    }
}

/// Parse `text` as exactly one JSON value into a flat arena.
pub fn parse_doc(text: &str) -> Result<(JsonArena<'_>, NodeId), String> {
    let mut arena = JsonArena::new();
    let mut remaining = usize::MAX;
    let root = arena.parse_limited(text, MAX_DEPTH, &mut remaining)?;
    Ok((arena, root))
}

/// Parse `text` as exactly one JSON value (surrounding whitespace allowed).
pub fn parse(text: &str) -> Result<Json, String> {
    parse_bounded(text, MAX_DEPTH)
}

/// Parse `text` as exactly one JSON value with an explicit maximum nesting depth.
pub fn parse_bounded(text: &str, max_depth: u32) -> Result<Json, String> {
    let mut remaining = usize::MAX;
    parse_limited(text, max_depth, &mut remaining)
}

/// Count values before allocating them. Strict layers share one document budget.
pub fn parse_limited(text: &str, max_depth: u32, remaining: &mut usize) -> Result<Json, String> {
    let mut arena = JsonArena::new();
    let root = arena.parse_limited(text, max_depth, remaining)?;
    Ok(arena.into_json(root))
}

/// Deterministic 64-bit hash over UTF-8 bytes (no OS randomness).
#[inline]
fn hash_bytes(bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut h = u64::try_from(bytes.len()).unwrap_or(0).wrapping_mul(K);
    let (chunks, remainder) = bytes.as_chunks::<8>();
    for &arr in chunks {
        h = (h.rotate_left(5) ^ u64::from_le_bytes(arr)).wrapping_mul(K);
    }
    for &b in remainder {
        h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
    }
    h ^ (h >> 32)
}

#[inline]
fn hash_low32(h: u64) -> u32 {
    u32::try_from(h & 0xFFFF_FFFF).unwrap_or(0)
}

#[derive(Clone, Copy)]
struct HashSlot {
    hash: u32,
    /// 1-based offset from `mark` into `entry_scratch`; 0 means empty.
    idx_plus_one: u32,
}

/// Deterministic duplicate-key index for wide objects. Uses open addressing for O(1)
/// lookups without cloning keys, falling back to a `BTreeSet` if probe chains grow long.
enum KeyIndex {
    Hash { slots: Vec<HashSlot>, len: usize },
    Tree(BTreeSet<String>),
}

impl KeyIndex {
    fn from_scratch(entries: &[(StrRef<'_>, NodeId)], owned: &[String]) -> Self {
        let mut table = Self::Hash {
            slots: vec![
                HashSlot {
                    hash: 0,
                    idx_plus_one: 0,
                };
                64
            ],
            len: 0,
        };
        for (i, &(k, _)) in entries.iter().enumerate() {
            let key = k.resolve(owned);
            let _ = table.insert(key, i, entries, owned);
        }
        table
    }

    fn switch_to_tree(&mut self, entries: &[(StrRef<'_>, NodeId)], owned: &[String]) {
        let mut tree = BTreeSet::new();
        for &(k, _) in entries {
            let key = k.resolve(owned);
            tree.insert(key.to_owned());
        }
        *self = Self::Tree(tree);
    }

    /// Returns `true` if `key` is already present; otherwise records `entry_offset`.
    fn insert(
        &mut self,
        key: &str,
        entry_offset: usize,
        entries: &[(StrRef<'_>, NodeId)],
        owned: &[String],
    ) -> bool {
        match self {
            Self::Tree(tree) => !tree.insert(key.to_owned()),
            Self::Hash { slots, len } => {
                if len.saturating_mul(2) >= slots.len()
                    && !Self::rehash(slots, entries, owned, entry_offset)
                {
                    self.switch_to_tree(entries.get(..entry_offset).unwrap_or(entries), owned);
                    return self.insert(key, entry_offset, entries, owned);
                }
                let Ok(idx_plus_one) = u32::try_from(entry_offset.saturating_add(1)) else {
                    self.switch_to_tree(entries.get(..entry_offset).unwrap_or(entries), owned);
                    return self.insert(key, entry_offset, entries, owned);
                };
                let h = hash_low32(hash_bytes(key.as_bytes()));
                let mask = slots.len().saturating_sub(1);
                let mut pos = usize::try_from(h).unwrap_or(0) & mask;
                for _ in 0..MAX_HASH_PROBES {
                    let Some(slot) = slots.get_mut(pos) else {
                        break;
                    };
                    if slot.idx_plus_one == 0 {
                        *slot = HashSlot {
                            hash: h,
                            idx_plus_one,
                        };
                        *len = len.saturating_add(1);
                        return false;
                    }
                    if slot.hash == h {
                        let existing_idx =
                            usize::try_from(slot.idx_plus_one.saturating_sub(1)).unwrap_or(0);
                        if let Some(&(existing_ref, _)) = entries.get(existing_idx) {
                            let existing = existing_ref.resolve(owned);
                            if existing == key {
                                return true;
                            }
                        }
                    }
                    pos = pos.wrapping_add(1) & mask;
                }
                self.switch_to_tree(entries.get(..entry_offset).unwrap_or(entries), owned);
                self.insert(key, entry_offset, entries, owned)
            }
        }
    }

    fn rehash(
        slots: &mut Vec<HashSlot>,
        entries: &[(StrRef<'_>, NodeId)],
        owned: &[String],
        count: usize,
    ) -> bool {
        let Some(new_cap) = slots.len().checked_mul(2) else {
            return false;
        };
        let mut next = vec![
            HashSlot {
                hash: 0,
                idx_plus_one: 0,
            };
            new_cap
        ];
        let mask = new_cap.saturating_sub(1);
        for (i, &(k, _)) in entries.iter().take(count).enumerate() {
            let key = k.resolve(owned);
            let Ok(idx_plus_one) = u32::try_from(i.saturating_add(1)) else {
                return false;
            };
            let h = hash_low32(hash_bytes(key.as_bytes()));
            let mut pos = usize::try_from(h).unwrap_or(0) & mask;
            let mut placed = false;
            for _ in 0..MAX_HASH_PROBES {
                if let Some(slot) = next.get_mut(pos)
                    && slot.idx_plus_one == 0
                {
                    *slot = HashSlot {
                        hash: h,
                        idx_plus_one,
                    };
                    placed = true;
                    break;
                }
                pos = pos.wrapping_add(1) & mask;
            }
            if !placed {
                return false;
            }
        }
        *slots = next;
        true
    }
}

/// Scan leading bytes that are valid unescaped JSON string bytes (`>= 0x20`, `!= '"'`, `!= '\\'`).
#[inline]
fn scan_plain_bytes(rest: &[u8]) -> usize {
    const LO_20: u64 = 0x2020_2020_2020_2020;
    const LO_01: u64 = 0x0101_0101_0101_0101;
    const HI_80: u64 = 0x8080_8080_8080_8080;
    const QUOTE: u64 = 0x2222_2222_2222_2222;
    const BSLASH: u64 = 0x5C5C_5C5C_5C5C_5C5C;

    let mut offset = 0usize;
    let (chunks, _) = rest.as_chunks::<8>();
    for &arr in chunks {
        let w = u64::from_ne_bytes(arr);
        let lt20 = w.wrapping_sub(LO_20) & !w & HI_80;
        let q = w ^ QUOTE;
        let eq_quote = q.wrapping_sub(LO_01) & !q & HI_80;
        let b = w ^ BSLASH;
        let eq_bslash = b.wrapping_sub(LO_01) & !b & HI_80;
        if (lt20 | eq_quote | eq_bslash) != 0 {
            break;
        }
        offset = offset.saturating_add(8);
    }
    if let Some(tail) = rest.get(offset..) {
        for &byte in tail {
            if byte >= 0x20 && byte != b'"' && byte != b'\\' {
                offset = offset.saturating_add(1);
            } else {
                break;
            }
        }
    }
    offset
}

struct Parser<'a, 'b> {
    text: &'a str,
    pos: usize,
    max_depth: u32,
    remaining: usize,
    arena: &'b mut JsonArena<'a>,
}

impl<'a> Parser<'a, '_> {
    const fn bytes(&self) -> &'a [u8] {
        self.text.as_bytes()
    }

    #[cold]
    #[inline(never)]
    fn error(&self, message: &str) -> String {
        format!("invalid JSON at byte {}: {message}", self.pos)
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes().get(self.pos).copied()
    }

    #[inline]
    const fn bump(&mut self) {
        self.pos = self.pos.saturating_add(1);
    }

    #[inline]
    fn next(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.bump();
        Some(b)
    }

    #[inline]
    fn skip_ws(&mut self) {
        if !matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            return;
        }
        self.bump();
        if let Some(rest) = self.bytes().get(self.pos..) {
            let mut n = 0usize;
            for &b in rest {
                if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                    n = n.saturating_add(1);
                } else {
                    break;
                }
            }
            self.pos = self.pos.saturating_add(n);
        }
    }

    #[inline]
    fn expect(&mut self, byte: u8) -> Result<(), String> {
        if self.next() == Some(byte) {
            Ok(())
        } else {
            Err(self.error(&format!("expected `{}`", char::from(byte))))
        }
    }

    #[inline]
    fn push_node(&mut self, node: ArenaNode<'a>) -> Result<NodeId, String> {
        self.arena
            .push_node(node)
            .ok_or_else(|| self.error("too many JSON values"))
    }

    fn literal(&mut self, word: &str, node: ArenaNode<'a>) -> Result<NodeId, String> {
        if self
            .bytes()
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(word.as_bytes()))
        {
            self.pos = self.pos.saturating_add(word.len());
            return self.push_node(node);
        }
        for &b in word.as_bytes() {
            if self.next() != Some(b) {
                return Err(self.error(&format!("expected `{word}`")));
            }
        }
        self.push_node(node)
    }

    fn value(&mut self, depth: u32) -> Result<NodeId, String> {
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or_else(|| self.error("too many JSON values"))?;
        if depth > self.max_depth {
            return Err(self.error("nesting too deep"));
        }
        match self.peek() {
            Some(b'n') => self.literal("null", ArenaNode::Null),
            Some(b't') => self.literal("true", ArenaNode::Bool(true)),
            Some(b'f') => self.literal("false", ArenaNode::Bool(false)),
            Some(b'"') => {
                let s = self.string()?;
                self.push_node(ArenaNode::String(s))
            }
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.error("unexpected character")),
            None => Err(self.error("unexpected end of input")),
        }
    }

    fn child_depth(&self, depth: u32) -> Result<u32, String> {
        depth
            .checked_add(1)
            .ok_or_else(|| self.error("nesting too deep"))
    }

    fn array(&mut self, depth: u32) -> Result<NodeId, String> {
        self.bump();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.bump();
            return self.push_node(ArenaNode::Array { start: 0, len: 0 });
        }
        let next_depth = self.child_depth(depth)?;
        let mark = self.arena.item_scratch.len();
        loop {
            self.skip_ws();
            let item = self.value(next_depth)?;
            self.arena.item_scratch.push(item);
            self.skip_ws();
            match self.next() {
                Some(b',') => {}
                Some(b']') => {
                    let start = u32::try_from(self.arena.items.len())
                        .map_err(|_| self.error("too many JSON values"))?;
                    let slice = self.arena.item_scratch.get(mark..).unwrap_or(&[]);
                    let len = u32::try_from(slice.len())
                        .map_err(|_| self.error("too many JSON values"))?;
                    if start == 0 && mark == 0 && len > 16 {
                        core::mem::swap(&mut self.arena.items, &mut self.arena.item_scratch);
                    } else {
                        self.arena.items.extend_from_slice(slice);
                        self.arena.item_scratch.truncate(mark);
                    }
                    return self.push_node(ArenaNode::Array { start, len });
                }
                _ => return Err(self.error("expected `,` or `]`")),
            }
        }
    }

    fn object(&mut self, depth: u32) -> Result<NodeId, String> {
        self.bump();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.bump();
            return self.push_node(ArenaNode::Object { start: 0, len: 0 });
        }
        let next_depth = self.child_depth(depth)?;
        let mark = self.arena.entry_scratch.len();
        let mut seen: Option<KeyIndex> = None;
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.error("expected a string key"));
            }
            let key = self.string()?;
            // Reject duplicates before reading the value, including escaped spellings.
            // Switch once to a deterministic index, retaining source order in entries.
            let count = self.arena.entry_scratch.len().saturating_sub(mark);
            if count == LINEAR_KEY_LIMIT {
                let existing = self.arena.entry_scratch.get(mark..).unwrap_or(&[]);
                seen = Some(KeyIndex::from_scratch(existing, &self.arena.owned_strings));
            }
            let duplicate = {
                let key_str = self.arena.str_ref(key);
                let existing = self.arena.entry_scratch.get(mark..).unwrap_or(&[]);
                seen.as_mut().map_or_else(
                    || {
                        existing
                            .iter()
                            .any(|&(k, _)| self.arena.str_ref(k) == key_str)
                    },
                    |index| index.insert(key_str, count, existing, &self.arena.owned_strings),
                )
            };
            if duplicate {
                let key_str = self.arena.str_ref(key);
                return Err(self.error(&format!("duplicate key `{key_str}`")));
            }
            self.skip_ws();
            self.expect(b':')?;
            self.skip_ws();
            // Keep the key on this frame until its value is complete. A
            // malformed chain of nested objects needs no scratch entries.
            let value = self.value(next_depth)?;
            self.arena.entry_scratch.push((key, value));
            self.skip_ws();
            match self.next() {
                Some(b',') => {}
                Some(b'}') => {
                    let start = u32::try_from(self.arena.entries.len())
                        .map_err(|_| self.error("too many JSON values"))?;
                    let slice = self.arena.entry_scratch.get(mark..).unwrap_or(&[]);
                    let len = u32::try_from(slice.len())
                        .map_err(|_| self.error("too many JSON values"))?;
                    if start == 0 && mark == 0 && len > 16 {
                        core::mem::swap(&mut self.arena.entries, &mut self.arena.entry_scratch);
                    } else {
                        self.arena.entries.extend_from_slice(slice);
                        self.arena.entry_scratch.truncate(mark);
                    }
                    return self.push_node(ArenaNode::Object { start, len });
                }
                _ => return Err(self.error("expected `,` or `}`")),
            }
        }
    }

    #[inline]
    fn digits(&mut self) -> usize {
        let Some(rest) = self.bytes().get(self.pos..) else {
            return 0;
        };
        let mut count = 0usize;
        for &b in rest {
            if b.is_ascii_digit() {
                count = count.saturating_add(1);
            } else {
                break;
            }
        }
        self.pos = self.pos.saturating_add(count);
        count
    }

    fn number(&mut self) -> Result<NodeId, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.bump();
        }
        match self.peek() {
            Some(b'0') => self.bump(),
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.error("expected a digit")),
        }
        if self.peek() == Some(b'.') {
            self.bump();
            if self.digits() == 0 {
                return Err(self.error("expected a digit after `.`"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.bump();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.bump();
            }
            if self.digits() == 0 {
                return Err(self.error("expected a digit in exponent"));
            }
        }
        let text = self
            .text
            .get(start..self.pos)
            .ok_or_else(|| self.error("invalid number"))?;
        self.push_node(ArenaNode::Number(text))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut code = 0u32;
        for _ in 0..4 {
            let digit = match self.next() {
                Some(b @ b'0'..=b'9') => u32::from(b.saturating_sub(b'0')),
                Some(b @ b'a'..=b'f') => u32::from(b.saturating_sub(b'a')).saturating_add(10),
                Some(b @ b'A'..=b'F') => u32::from(b.saturating_sub(b'A')).saturating_add(10),
                _ => return Err(self.error("expected four hex digits")),
            };
            code = code.wrapping_shl(4) | digit;
        }
        Ok(code)
    }

    fn escape(&mut self, out: &mut String) -> Result<(), String> {
        let ch = match self.next() {
            Some(b'"') => '"',
            Some(b'\\') => '\\',
            Some(b'/') => '/',
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                let hi = self.hex4()?;
                let code = if (0xD800..0xDC00).contains(&hi) {
                    if self.next() != Some(b'\\') || self.next() != Some(b'u') {
                        return Err(self.error("unpaired surrogate"));
                    }
                    let lo = self.hex4()?;
                    if !(0xDC00..0xE000).contains(&lo) {
                        return Err(self.error("unpaired surrogate"));
                    }
                    let high = hi.saturating_sub(0xD800).checked_shl(10).unwrap_or(0);
                    0x1_0000u32
                        .saturating_add(high)
                        .saturating_add(lo.saturating_sub(0xDC00))
                } else {
                    hi
                };
                char::from_u32(code).ok_or_else(|| self.error("invalid code point"))?
            }
            _ => return Err(self.error("invalid escape")),
        };
        out.push(ch);
        Ok(())
    }

    fn string(&mut self) -> Result<StrRef<'a>, String> {
        self.bump();
        let start = self.pos;
        let rest = self.bytes().get(start..).unwrap_or(&[]);
        let offset = scan_plain_bytes(rest);
        let Some(&b) = rest.get(offset) else {
            self.pos = self.bytes().len();
            return Err(self.error("unterminated string"));
        };
        let end = start.saturating_add(offset);
        match b {
            b'"' => {
                self.pos = end.saturating_add(1);
                let slice = self
                    .text
                    .get(start..end)
                    .ok_or_else(|| self.error("invalid UTF-8 in string"))?;
                Ok(StrRef::Borrowed(slice))
            }
            b'\\' => {
                let prefix = self
                    .text
                    .get(start..end)
                    .ok_or_else(|| self.error("invalid UTF-8 in string"))?;
                let cap = offset.saturating_add(offset.min(64)).saturating_add(16);
                let mut out = String::with_capacity(cap);
                out.push_str(prefix);
                self.pos = end.saturating_add(1);
                let s = self.string_escaped(out)?;
                self.arena
                    .push_owned_string(s)
                    .ok_or_else(|| self.error("too many JSON values"))
            }
            _ => {
                self.pos = end.saturating_add(1);
                Err(self.error("control character in string"))
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn string_escaped(&mut self, mut out: String) -> Result<String, String> {
        self.escape(&mut out)?;
        loop {
            let start = self.pos;
            let rest = self.bytes().get(start..).unwrap_or(&[]);
            let offset = scan_plain_bytes(rest);
            let Some(&b) = rest.get(offset) else {
                self.pos = self.bytes().len();
                return Err(self.error("unterminated string"));
            };
            let end = start.saturating_add(offset);
            if offset > 0 {
                let chunk = self
                    .text
                    .get(start..end)
                    .ok_or_else(|| self.error("invalid UTF-8 in string"))?;
                out.push_str(chunk);
            }
            self.pos = end.saturating_add(1);
            match b {
                b'"' => return Ok(out),
                b'\\' => self.escape(&mut out)?,
                _ => return Err(self.error("control character in string")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

    use std::fmt::Write as _;

    use super::*;

    #[test]
    fn collision_fallback_keeps_the_original_keys() {
        // Keep the low eight bits equal through both table doublings.
        let bucket = hash_bytes(b"name10000") & 255;
        let keys: Vec<_> = (10_000..100_000)
            .map(|i| format!("name{i}"))
            .filter(|s| hash_bytes(s.as_bytes()) & 255 == bucket)
            .take(MAX_HASH_PROBES + 2)
            .collect();
        assert_eq!(keys.len(), MAX_HASH_PROBES + 2);
        let mut object = String::from("{");
        for key in &keys {
            write!(object, "\"{key}\":0,").unwrap();
        }
        let first = keys.first().unwrap();
        write!(object, "\"{first}\":1}}").unwrap();
        assert!(
            parse(&object)
                .unwrap_err()
                .contains(&format!("duplicate key `{first}`"))
        );
    }

    #[test]
    fn parses_nested_values() {
        let v = parse(r#" {"a": [1, -2.5e3, true, null], "b": "x\u00e9\ud83d\ude00\n"} "#).unwrap();
        assert_eq!(
            v.get("a"),
            Some(&Json::Array(vec![
                Json::Number("1".into()),
                Json::Number("-2.5e3".into()),
                Json::Bool(true),
                Json::Null,
            ]))
        );
        assert_eq!(v.get("b"), Some(&Json::String("x\u{e9}\u{1F600}\n".into())));
    }

    #[test]
    fn rejects_malformed_input() {
        for bad in [
            "",
            "{",
            "[1,]",
            "{\"a\":1,}",
            "01",
            "1.",
            "-",
            "\"\\x\"",
            "\"a",
            "[1] 2",
            "{\"a\":1,\"a\":2}",
            "\"\\ud800\"",
            "\"\\udc00\"",
            "\"\\ud800\\u0041\"",
            "tru",
            "trux",
            "\"\u{1}\"",
            "\"a\\nb\u{1}\"",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        let deep = "[".repeat(600) + &"]".repeat(600);
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn preserves_exact_error_offsets() {
        assert_eq!(
            parse("\"a\u{1}\"").unwrap_err(),
            "invalid JSON at byte 3: control character in string"
        );
        assert_eq!(
            parse("\"a\\nb\u{1}\"").unwrap_err(),
            "invalid JSON at byte 6: control character in string"
        );
        assert_eq!(
            parse("\"a\\n").unwrap_err(),
            "invalid JSON at byte 4: unterminated string"
        );
        assert_eq!(
            parse("tru").unwrap_err(),
            "invalid JSON at byte 3: expected `true`"
        );
        assert_eq!(
            parse("trux").unwrap_err(),
            "invalid JSON at byte 4: expected `true`"
        );
        assert_eq!(
            parse(r#"{"a":1,"a":INVALID}"#).unwrap_err(),
            "invalid JSON at byte 10: duplicate key `a`"
        );
    }

    #[test]
    fn parse_bounded_enforces_exact_depth() {
        // max_depth = 0: top-level scalar and empty containers pass; children fail.
        assert_eq!(parse_bounded("42", 0).unwrap(), Json::Number("42".into()));
        assert_eq!(parse_bounded("[]", 0).unwrap(), Json::Array(vec![]));
        assert_eq!(parse_bounded("{}", 0).unwrap(), Json::Object(vec![]));
        assert!(
            parse_bounded("[1]", 0)
                .unwrap_err()
                .contains("nesting too deep")
        );
        assert!(
            parse_bounded(r#"{"a":1}"#, 0)
                .unwrap_err()
                .contains("nesting too deep")
        );

        // max_depth = 64 (strict SDK depth).
        let ok_arr = "[".repeat(64) + "1" + &"]".repeat(64);
        assert!(parse_bounded(&ok_arr, 64).is_ok());
        let bad_arr = "[".repeat(65) + "1" + &"]".repeat(65);
        assert!(
            parse_bounded(&bad_arr, 64)
                .unwrap_err()
                .contains("nesting too deep")
        );

        let ok_obj = r#"{"a":"#.repeat(64) + "1" + &"}".repeat(64);
        assert!(parse_bounded(&ok_obj, 64).is_ok());
        let bad_obj = r#"{"a":"#.repeat(65) + "1" + &"}".repeat(65);
        assert!(
            parse_bounded(&bad_obj, 64)
                .unwrap_err()
                .contains("nesting too deep")
        );

        // Default parse still allows 512 and rejects 513.
        let ok_default = "[".repeat(512) + "1" + &"]".repeat(512);
        assert!(parse(&ok_default).is_ok());
        let bad_default = "[".repeat(513) + "1" + &"]".repeat(513);
        assert!(
            parse(&bad_default)
                .unwrap_err()
                .contains("nesting too deep")
        );

        // Hostile unclosed deep inputs fail fast.
        assert!(parse_bounded(&"[".repeat(10_000), 64).is_err());
        assert!(parse_bounded(&r#"{"a":"#.repeat(10_000), 64).is_err());
    }

    #[test]
    fn wide_object_preserves_order_and_rejects_duplicates() {
        for count in [16usize, 17, 32, 64, 512, 2048] {
            let mut json = String::from("{");
            for i in 0..count {
                if i > 0 {
                    json.push(',');
                }
                let _ = write!(json, r#""k{i}":{i}"#);
            }
            json.push('}');
            let Json::Object(entries) = parse(&json).unwrap() else {
                panic!("expected object");
            };
            assert_eq!(entries.len(), count);
            for (i, (k, v)) in entries.iter().enumerate() {
                assert_eq!(*k, format!("k{i}"));
                assert_eq!(*v, Json::Number(i.to_string()));
            }
        }

        // Duplicate right at threshold boundary (17th key matches 1st or 16th),
        // trailing comma at boundary, and duplicate via unicode escape.
        let mut at_limit = String::from("{");
        for i in 0..LINEAR_KEY_LIMIT {
            if i > 0 {
                at_limit.push(',');
            }
            let _ = write!(at_limit, r#""k{i}":{i}"#);
        }
        assert!(
            parse(&format!("{at_limit},}}"))
                .unwrap_err()
                .contains("expected a string key")
        );
        assert!(
            parse(&format!(r#"{at_limit},"k0":INVALID}}"#))
                .unwrap_err()
                .contains("duplicate key `k0`")
        );
        assert!(
            parse(&format!(r#"{at_limit},"k{}":99}}"#, LINEAR_KEY_LIMIT - 1))
                .unwrap_err()
                .contains(&format!("duplicate key `k{}`", LINEAR_KEY_LIMIT - 1))
        );

        let mut base = String::from("{");
        for i in 0..20 {
            if i > 0 {
                base.push(',');
            }
            let _ = write!(base, r#""k{i}":{i}"#);
        }
        // Duplicate of k0 with invalid value after it: must fail on duplicate key, not value.
        let dup_first = format!(r#"{base},"k0":INVALID}}"#);
        assert!(
            parse(&dup_first)
                .unwrap_err()
                .contains("duplicate key `k0`")
        );
        // Duplicate of k19 via unicode escape (\u006b == 'k').
        let dup_escaped = format!(r#"{base},"\u006b19":99}}"#);
        assert!(
            parse(&dup_escaped)
                .unwrap_err()
                .contains("duplicate key `k19`")
        );

        // Nested wide objects preserve order independently.
        let inner = format!("{base}}}");
        let mut outer = String::from("{");
        for i in 0..20 {
            if i > 0 {
                outer.push(',');
            }
            let _ = write!(outer, r#""o{i}":{inner}"#);
        }
        outer.push('}');
        let Json::Object(outer_entries) = parse(&outer).unwrap() else {
            panic!("expected outer object");
        };
        assert_eq!(outer_entries.len(), 20);
        assert_eq!(parse_bounded("[1,2]", u32::MAX).unwrap().kind(), "an array");
    }

    #[test]
    fn strings_handle_plain_utf8_and_escapes() {
        let v = parse(
            r#"["", "hello", "héllo 🌍", "\n", "a\nb", "\"\\\/\b\f\n\r\t", "hé\n🌍\u00e9!"]"#,
        )
        .unwrap();
        assert_eq!(
            v,
            Json::Array(vec![
                Json::String(String::new()),
                Json::String("hello".into()),
                Json::String("héllo 🌍".into()),
                Json::String("\n".into()),
                Json::String("a\nb".into()),
                Json::String("\"\\/\u{8}\u{c}\n\r\t".into()),
                Json::String("hé\n🌍é!".into()),
            ])
        );
    }

    #[test]
    fn swar_scanner_handles_every_lane_position() {
        for len in 0..=24 {
            let prefix = "a".repeat(len);
            let ok = format!("\"{prefix}\"");
            assert_eq!(parse(&ok).unwrap(), Json::String(prefix.clone()));
            let esc = format!("\"{prefix}\\n{prefix}\"");
            assert_eq!(
                parse(&esc).unwrap(),
                Json::String(format!("{prefix}\n{prefix}"))
            );
            let ctrl = format!("\"{prefix}\u{1F}\"");
            let err = parse(&ctrl).unwrap_err();
            assert_eq!(
                err,
                format!(
                    "invalid JSON at byte {}: control character in string",
                    len + 2
                )
            );
        }
    }

    #[test]
    fn arena_parses_multiple_docs_sharing_budget() {
        let mut arena = JsonArena::new();
        let mut remaining = 5;
        let a = arena.parse_limited("[1, 2]", 16, &mut remaining).unwrap();
        assert_eq!(remaining, 2);
        assert_eq!(arena.node(a).kind(), "an array");
        let b = arena
            .parse_limited(r#"{"x":3}"#, 16, &mut remaining)
            .unwrap();
        assert_eq!(remaining, 0);
        assert_eq!(arena.node(b).kind(), "an object");
        assert!(arena.parse_limited("0", 16, &mut remaining).is_err());
    }
}
