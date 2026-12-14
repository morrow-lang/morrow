//! Reuse a prepared pure program, optionally keeping a small number of results.

use super::{
    CallError, ConfigError, HostValue, Limits, Outcome, Program, TypeRef, export_reaches,
    unwrap_result,
};
use crate::{NoopHost, Session};
use std::{
    collections::{BTreeMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

/// Whether the call ran or returned a previously successful outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Lookup {
    Hit,
    Miss,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub refused: u64,
    /// Successful calls too large to retain.
    pub oversized: u64,
}

const DEFAULT_BYTES: usize = 16 << 20;

// A deterministic retention budget, independent of platform layout. Hashing
// only filters candidates in this process. Equality remains authoritative.
fn visit(
    value: &HostValue,
    depth: u32,
    left: &mut usize,
    mut hash: Option<&mut DefaultHasher>,
) -> Option<()> {
    if depth > super::MAX_DEPTH {
        return None;
    }
    *left = left.checked_sub(128)?;
    if let Some(h) = &mut hash {
        std::mem::discriminant(value).hash(*h);
    }
    let next = depth.saturating_add(1);
    match value {
        HostValue::String(text) => {
            *left = left.checked_sub(text.len())?;
            if let Some(h) = hash {
                text.hash(h);
            }
        }
        HostValue::Map(entries) => {
            for (key, child) in entries {
                if let super::MapKey::String(name) = key {
                    *left = left.checked_sub(name.len())?;
                }
                if let Some(h) = &mut hash {
                    key.hash(*h);
                }
                visit(child, next, left, hash.as_deref_mut())?;
            }
        }
        HostValue::List(items)
        | HostValue::Record { fields: items, .. }
        | HostValue::Variant { fields: items, .. } => {
            if let HostValue::Record { type_name, .. } | HostValue::Variant { type_name, .. } =
                value
            {
                *left = left.checked_sub(type_name.len())?;
                if let Some(h) = &mut hash {
                    type_name.hash(*h);
                }
            }
            if let HostValue::Variant { variant_name, .. } = value {
                *left = left.checked_sub(variant_name.len())?;
                if let Some(h) = &mut hash {
                    variant_name.hash(*h);
                }
            }
            if let Some(h) = &mut hash {
                items.len().hash(*h);
            }
            for item in items {
                visit(item, next, left, hash.as_deref_mut())?;
            }
        }
        _ => {
            if let Some(h) = hash {
                match value {
                    HostValue::Int(n) => n.hash(h),
                    HostValue::Float(f) => f.to_bits().hash(h),
                    HostValue::Bool(b) => b.hash(h),
                    _ => {}
                }
            }
        }
    }
    Some(())
}

pub(super) fn charge(value: &HostValue, depth: u32, left: &mut usize) -> Option<()> {
    visit(value, depth, left, None)
}

fn key(args: &[HostValue], budget: usize) -> Option<(u64, usize)> {
    let mut left = budget.checked_sub(128)?;
    let mut hash = DefaultHasher::new();
    for arg in args {
        visit(arg, 0, &mut left, Some(&mut hash))?;
    }
    Some((hash.finish(), left))
}

struct Entry {
    hash: u64,
    bytes: usize,
    export: u32,
    args: Vec<HostValue>,
    limits: Limits,
    outcome: Outcome,
}

/// Reuses one program's execution plan and VM. Each call gets fresh limits and
/// cannot reach host functions. Capacity zero disables result caching.
///
/// Use a small capacity. Lookup compares typed arguments directly in most-recent
/// order. A hit returns a copy with the original fuel and memory stats. The caller
/// must charge those stats to any aggregate budget. Drop the session to forget
/// all inputs and outputs. Use [`Session::record`] for a real transcript.
pub struct ConfigSession {
    session: Session,
    pure: BTreeMap<String, (u32, usize, bool)>,
    capacity: usize,
    budget: usize,
    retained: usize,
    entries: VecDeque<Entry>,
    stats: CacheStats,
}

impl ConfigSession {
    pub fn new(program: Arc<Program>, capacity: usize) -> Self {
        Self::with_budget(program, capacity, DEFAULT_BYTES)
    }

    /// Limit both the entry count and retained value weight. Charge 128 bytes
    /// per entry and per value plus the UTF-8 bytes of strings, keys and names.
    /// This is separate from VM logical memory and allocator overhead.
    pub fn with_budget(program: Arc<Program>, capacity: usize, bytes: usize) -> Self {
        Self {
            session: Session::new(program),
            budget: bytes,
            retained: 0,
            pure: BTreeMap::new(),
            capacity,
            entries: VecDeque::new(),
            stats: CacheStats::default(),
        }
    }

    pub const fn program(&self) -> &Arc<Program> {
        self.session.program()
    }
    pub fn program_sha256(&self) -> &str {
        self.session.program_sha256()
    }
    pub const fn stats(&self) -> CacheStats {
        self.stats
    }
    pub fn cached_results(&self) -> usize {
        self.entries.len()
    }
    pub const fn retained_bytes(&self) -> usize {
        self.retained
    }

    pub fn clear(&mut self) {
        self.retained = 0;
        self.entries.clear();
    }

    fn signature(&mut self, export: &str) -> Result<(u32, usize, bool), ConfigError> {
        if let Some(sig) = self.pure.get(export) {
            return Ok(*sig);
        }
        let program = self.session.program();
        let (id, func) = program
            .find_export(export)
            .ok_or_else(|| ConfigError::ExportNotFound(export.to_owned()))?;
        let reaches = export_reaches(program, export)
            .ok_or_else(|| ConfigError::ExportNotFound(export.to_owned()))?;
        if !reaches.is_empty() {
            self.stats.refused = self.stats.refused.saturating_add(1);
            return Err(ConfigError::ImpureExport {
                export: export.to_owned(),
                reaches,
            });
        }
        let sig = (
            id,
            func.sig.params.len(),
            matches!(func.sig.ret, TypeRef::Result(..)),
        );
        self.pure.insert(export.to_owned(), sig);
        Ok(sig)
    }

    /// Like [`super::eval_pure_value`]. Only successful values are cached. Every
    /// limit participates in equality, including call depth. No text encoding or
    /// digest can conflate distinct values such as `Some(None)` and `None`.
    pub fn eval(
        &mut self,
        export: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<(Outcome, Lookup), ConfigError> {
        let (id, expected, returns_result) = self.signature(export)?;
        if expected != args.len() {
            return Err(ConfigError::ArityMismatch {
                export: export.to_owned(),
                expected,
                got: args.len(),
            });
        }
        let mut candidate = None;
        if self.capacity > 0 {
            // Consecutive hits only compare the argument once. For the rest,
            // hash once per lookup to skip long common prefixes on misses.
            if let Some(entry) = self.entries.front()
                && entry.export == id
                && entry.limits == limits
                && entry.args == args
            {
                // Already most recent. Do not remove and reinsert the same entry.
                self.stats.hits = self.stats.hits.saturating_add(1);
                return Ok((entry.outcome.clone(), Lookup::Hit));
            }
            candidate = key(args, self.budget);
            let index = candidate.and_then(|(hash, _)| {
                self.entries
                    .iter()
                    .enumerate()
                    .skip(1)
                    .find(|(_, e)| {
                        e.export == id && e.limits == limits && e.hash == hash && e.args == args
                    })
                    .map(|(i, _)| i)
            });
            if let Some(entry) = index.and_then(|i| self.entries.remove(i)) {
                let outcome = entry.outcome.clone();
                self.entries.push_front(entry);
                self.stats.hits = self.stats.hits.saturating_add(1);
                return Ok((outcome, Lookup::Hit));
            }
        }
        self.stats.misses = self.stats.misses.saturating_add(1);
        let outcome = self
            .session
            .call(&mut NoopHost, export, args, limits)
            .map_err(|e| match e {
                CallError::ExportNotFound(name) => ConfigError::ExportNotFound(name),
                CallError::Trap(t) => ConfigError::Trap(t),
            })?;
        let outcome = if returns_result {
            unwrap_result(outcome)?
        } else {
            outcome
        };
        if self.capacity > 0 {
            let Some((hash, left)) = candidate.and_then(|(hash, mut left)| {
                charge(&outcome.value, 0, &mut left)?;
                Some((hash, left))
            }) else {
                self.stats.oversized = self.stats.oversized.saturating_add(1);
                return Ok((outcome, Lookup::Miss));
            };
            while self.entries.len() >= self.capacity || self.retained > left {
                let Some(evicted) = self.entries.pop_back() else {
                    break;
                };
                self.retained = self.retained.saturating_sub(evicted.bytes);
                self.stats.evictions = self.stats.evictions.saturating_add(1);
            }
            let bytes = self.budget.saturating_sub(left);
            self.retained = self.retained.saturating_add(bytes);
            self.entries.push_front(Entry {
                hash,
                bytes,
                export: id,
                args: args.to_vec(),
                limits,
                outcome: outcome.clone(),
            });
        }
        Ok((outcome, Lookup::Miss))
    }
}
