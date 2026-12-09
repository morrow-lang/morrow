//! Static capability snapshots and diffs between two programs.
//!
//! A [`ReachSnapshot`] records, per export, the host functions it may reach plus the
//! canonical structural signature of every extern. It is exactly what `morrow reach --json`
//! prints, so a committed snapshot works as the old side of a diff without rebuilding the old
//! revision. [`reach_diff`] compares two snapshots by qualified name, never by index.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use morrow_bytecode::Program;
use morrow_core::json::JsonWriter;

use super::{
    CanonicalSignature, Obj, program_sha256, push_canonical_item, push_str_list, reachable_names,
    read_canonical_item, string_list,
};
use crate::json_read::{self, Json};

/// Version of the documents produced by [`ReachSnapshot::to_json`] and [`ReachDiff::to_json`].
pub const REACH_VERSION: u32 = 1;

/// Caveat carried by every diff: reachability is a static over-approximation.
pub const REACH_DIFF_NOTE: &str = "static upper bound: lists every extern an export may reach \
     through any call path, whether or not a run takes it; argument values are not tracked";

/// The host functions one export may reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachExport {
    pub name: String,
    /// Qualified extern names, sorted and unique.
    pub may_call: Vec<String>,
}

/// Static reachability of a program, comparable across builds by qualified name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReachSnapshot {
    /// SHA-256 of the program's `MRBC` image (absent in hand-written snapshots).
    pub program_sha256: Option<String>,
    /// Exports in program order.
    pub exports: Vec<ReachExport>,
    /// Canonical signature of every extern, by qualified name. Empty for legacy snapshots
    /// written before signatures were recorded; signature changes are then not reported.
    pub externs: BTreeMap<String, CanonicalSignature>,
}

impl ReachSnapshot {
    /// Snapshot `program` without running it.
    pub fn from_program(program: &Program) -> Self {
        let exports = program
            .funcs
            .iter()
            .enumerate()
            .filter(|(_, f)| f.is_export)
            .filter_map(|(i, f)| {
                let idx = u32::try_from(i).ok()?;
                Some(ReachExport {
                    name: f.name.clone(),
                    may_call: reachable_names(program, idx),
                })
            })
            .collect();
        let externs = program
            .externs
            .iter()
            .map(|ext| {
                (
                    ext.qualified_name.clone(),
                    CanonicalSignature::of(&program.types, &ext.sig),
                )
            })
            .collect();
        Self {
            program_sha256: Some(program_sha256(program)),
            exports,
            externs,
        }
    }

    /// The export named `name`.
    pub fn export(&self, name: &str) -> Option<&ReachExport> {
        self.exports.iter().find(|e| e.name == name)
    }

    /// The `morrow reach --json` document:
    ///
    /// ```json
    /// {"exports":[{"export":"main","may_call":["host.log"]}],
    ///  "externs":[{"name":"host.log","signature":"(String) -> Unit","types":{}}],
    ///  "program_sha256":"<hex>","schema_version":1}
    /// ```
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"exports\":[");
        for (i, export) in self.exports.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"export\":");
            w.push_str(&export.name);
            w.push_raw(",\"may_call\":");
            push_str_list(&mut w, &export.may_call);
            w.push_char('}');
        }
        w.push_raw("],\"externs\":[");
        for (i, (name, sig)) in self.externs.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            push_canonical_item(&mut w, name, sig);
        }
        w.push_raw("],\"program_sha256\":");
        match &self.program_sha256 {
            Some(sha) => w.push_str(sha),
            None => w.push_null(),
        }
        w.push_raw(",\"schema_version\":");
        w.push_u32(REACH_VERSION);
        w.push_char('}');
        w.into_string()
    }

    /// Parse a `morrow reach --json` document, including the single-export form
    /// `{"export":"main","may_call":[..]}` and legacy snapshots without `externs`.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let root = json_read::parse(text)?;
        let obj = Obj::new(&root, "reach")?;
        obj.version(REACH_VERSION)?;
        let exports = if obj.get("export").is_some() {
            vec![read_export(&root, "reach")?]
        } else {
            obj.array("exports")?
                .iter()
                .enumerate()
                .map(|(i, raw)| read_export(raw, &format!("reach.exports[{i}]")))
                .collect::<Result<Vec<_>, _>>()?
        };
        let mut seen = BTreeSet::new();
        for export in &exports {
            if !seen.insert(export.name.as_str()) {
                return Err(format!("reach lists export `{}` twice", export.name));
            }
        }
        let mut externs = BTreeMap::new();
        for (i, raw) in obj.opt_array("externs")?.iter().enumerate() {
            let (name, sig) = read_canonical_item(raw, &format!("reach.externs[{i}]"))?;
            if externs.insert(name.clone(), sig).is_some() {
                return Err(format!("reach lists extern `{name}` twice"));
            }
        }
        Ok(Self {
            program_sha256: obj.opt_string("program_sha256")?.map(str::to_owned),
            exports,
            externs,
        })
    }
}

fn read_export(raw: &Json, path: &str) -> Result<ReachExport, String> {
    let obj = Obj::new(raw, path)?;
    let name = match obj.opt_string("export")? {
        Some(name) => name,
        None => obj.string("name")?,
    };
    let mut may_call = string_list(obj.array("may_call")?, &obj.sub("may_call"))?;
    may_call.sort_unstable();
    may_call.dedup();
    Ok(ReachExport {
        name: name.to_owned(),
        may_call,
    })
}

/// One `(export, extern)` capability edge.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReachEdge {
    pub export: String,
    /// Qualified extern name.
    pub extern_name: String,
}

/// An extern whose canonical structural signature differs between the two programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureChange {
    /// Qualified extern name.
    pub extern_name: String,
    /// Old signature in [`CanonicalSignature::full`] form.
    pub old: String,
    /// New signature in [`CanonicalSignature::full`] form.
    pub new: String,
}

/// Capability changes between two snapshots. Every list is sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReachDiff {
    pub old_program_sha256: Option<String>,
    pub new_program_sha256: Option<String>,
    /// The single export compared, when the diff was filtered.
    pub export: Option<String>,
    pub added_exports: Vec<String>,
    pub removed_exports: Vec<String>,
    /// Edges reachable now but not before; a new export contributes all of its edges.
    pub added_edges: Vec<ReachEdge>,
    /// Edges reachable before but not now; a removed export contributes all of its edges.
    pub removed_edges: Vec<ReachEdge>,
    /// Externs reachable in the new program whose structural signature changed.
    pub signature_changes: Vec<SignatureChange>,
}

impl ReachDiff {
    /// `true` when a new capability edge appeared or a reachable extern's signature changed.
    pub const fn widens(&self) -> bool {
        !self.added_edges.is_empty() || !self.signature_changes.is_empty()
    }

    /// `true` when anything differs, including removals and pure exports.
    pub const fn has_any_change(&self) -> bool {
        self.widens()
            || !self.added_exports.is_empty()
            || !self.removed_exports.is_empty()
            || !self.removed_edges.is_empty()
    }

    /// Versioned JSON report:
    ///
    /// ```json
    /// {"schema_version":1,"widened":true,"changed":true,
    ///  "old_program_sha256":"..","new_program_sha256":"..","export":null,
    ///  "added_exports":[],"removed_exports":[],
    ///  "added_edges":[{"export":"main","extern":"host.read"}],"removed_edges":[],
    ///  "signature_changes":[{"extern":"host.read","old":"..","new":".."}],
    ///  "note":"static upper bound: .."}
    /// ```
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"schema_version\":");
        w.push_u32(REACH_VERSION);
        w.push_raw(",\"widened\":");
        w.push_bool(self.widens());
        w.push_raw(",\"changed\":");
        w.push_bool(self.has_any_change());
        for (key, value) in [
            ("old_program_sha256", &self.old_program_sha256),
            ("new_program_sha256", &self.new_program_sha256),
            ("export", &self.export),
        ] {
            w.push_raw(",\"");
            w.push_raw(key);
            w.push_raw("\":");
            match value {
                Some(text) => w.push_str(text),
                None => w.push_null(),
            }
        }
        w.push_raw(",\"added_exports\":");
        push_str_list(&mut w, &self.added_exports);
        w.push_raw(",\"removed_exports\":");
        push_str_list(&mut w, &self.removed_exports);
        for (key, edges) in [
            ("added_edges", &self.added_edges),
            ("removed_edges", &self.removed_edges),
        ] {
            w.push_raw(",\"");
            w.push_raw(key);
            w.push_raw("\":[");
            for (i, edge) in edges.iter().enumerate() {
                if i > 0 {
                    w.push_char(',');
                }
                w.push_raw("{\"export\":");
                w.push_str(&edge.export);
                w.push_raw(",\"extern\":");
                w.push_str(&edge.extern_name);
                w.push_char('}');
            }
            w.push_char(']');
        }
        w.push_raw(",\"signature_changes\":[");
        for (i, change) in self.signature_changes.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"extern\":");
            w.push_str(&change.extern_name);
            w.push_raw(",\"old\":");
            w.push_str(&change.old);
            w.push_raw(",\"new\":");
            w.push_str(&change.new);
            w.push_char('}');
        }
        w.push_raw("],\"note\":");
        w.push_str(REACH_DIFF_NOTE);
        w.push_char('}');
        w.into_string()
    }

    /// Human-readable report, one change per line:
    ///
    /// ```text
    /// + export audit
    /// + main -> host.read
    /// - main -> host.log
    /// ~ host.read: `(String) -> Int` -> `(String) -> Option<Int>`
    /// ```
    ///
    /// followed by a summary line saying whether capabilities widened.
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        for name in &self.added_exports {
            let _ = writeln!(out, "+ export {name}");
        }
        for name in &self.removed_exports {
            let _ = writeln!(out, "- export {name}");
        }
        for edge in &self.added_edges {
            let _ = writeln!(out, "+ {} -> {}", edge.export, edge.extern_name);
        }
        for edge in &self.removed_edges {
            let _ = writeln!(out, "- {} -> {}", edge.export, edge.extern_name);
        }
        for change in &self.signature_changes {
            let _ = writeln!(
                out,
                "~ {}: `{}` -> `{}`",
                change.extern_name, change.old, change.new
            );
        }
        if self.widens() {
            let _ = writeln!(
                out,
                "capabilities widened: {} new edge(s), {} signature change(s)",
                self.added_edges.len(),
                self.signature_changes.len()
            );
        } else if self.has_any_change() {
            out.push_str("capabilities not widened (only removals or pure exports changed)\n");
        } else {
            out.push_str("no capability changes\n");
        }
        out
    }
}

/// Edges of every export that passes `filter`.
fn edges(snapshot: &ReachSnapshot, filter: Option<&str>) -> BTreeSet<ReachEdge> {
    snapshot
        .exports
        .iter()
        .filter(|e| filter.is_none_or(|f| e.name == f))
        .flat_map(|e| {
            e.may_call.iter().map(|ext| ReachEdge {
                export: e.name.clone(),
                extern_name: ext.clone(),
            })
        })
        .collect()
}

/// Compare `old` with `new` by qualified names, optionally restricted to one export.
///
/// A newly added export counts all of its reachable externs as added edges; a removed export
/// counts all of its edges as removed. A signature change is reported for an extern that the
/// compared exports of `new` may reach and whose canonical structural signature (including
/// the fields and variants of every type it reaches) differs from `old`.
pub fn reach_diff(old: &ReachSnapshot, new: &ReachSnapshot, export: Option<&str>) -> ReachDiff {
    let names = |s: &ReachSnapshot| -> BTreeSet<String> {
        s.exports
            .iter()
            .filter(|e| export.is_none_or(|f| e.name == f))
            .map(|e| e.name.clone())
            .collect()
    };
    let (old_names, new_names) = (names(old), names(new));
    let (old_edges, new_edges) = (edges(old, export), edges(new, export));
    let reachable_now: BTreeSet<&str> = new_edges.iter().map(|e| e.extern_name.as_str()).collect();
    let signature_changes = reachable_now
        .into_iter()
        .filter_map(|name| {
            let (before, after) = (old.externs.get(name)?, new.externs.get(name)?);
            (before != after).then(|| SignatureChange {
                extern_name: name.to_owned(),
                old: before.full(),
                new: after.full(),
            })
        })
        .collect();
    ReachDiff {
        old_program_sha256: old.program_sha256.clone(),
        new_program_sha256: new.program_sha256.clone(),
        export: export.map(str::to_owned),
        added_exports: new_names.difference(&old_names).cloned().collect(),
        removed_exports: old_names.difference(&new_names).cloned().collect(),
        added_edges: new_edges.difference(&old_edges).cloned().collect(),
        removed_edges: old_edges.difference(&new_edges).cloned().collect(),
        signature_changes,
    }
}

#[cfg(all(test, feature = "compiler"))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{SourceSet, compile};

    const HOST: &str = "\
pub record Req { url: String }
pub extern fn log(msg: String) -> Unit
pub extern fn fetch(req: Req) -> Int
pub extern fn now() -> Int
";

    fn snap(root: &str, host: &str) -> ReachSnapshot {
        let mut sources = SourceSet::new();
        sources.add("app", root).unwrap();
        sources.add("host", host).unwrap();
        let program = compile(&sources, "app", &morrow_core::CompileLimits::default())
            .map_err(|e| e.to_string())
            .unwrap();
        ReachSnapshot::from_program(&program)
    }

    const BASE: &str = "import host\n\
        pub fn main() -> Int { host.log(\"a\")\n host.now() }\n\
        pub fn pure() -> Int { 1 }\n";

    fn edge(export: &str, ext: &str) -> ReachEdge {
        ReachEdge {
            export: export.to_owned(),
            extern_name: ext.to_owned(),
        }
    }

    #[test]
    fn identical_programs_are_clean() {
        let diff = reach_diff(&snap(BASE, HOST), &snap(BASE, HOST), None);
        assert!(!diff.widens());
        assert!(!diff.has_any_change());
        assert!(
            diff.to_json()
                .contains("\"widened\":false,\"changed\":false")
        );
        assert_eq!(diff.render_text(), "no capability changes\n");
    }

    #[test]
    fn added_call_widens_and_removed_call_does_not() {
        let widened = "import host\n\
            pub fn main() -> Int { host.log(\"a\")\n host.fetch(host.Req(url: \"x\")) + host.now() }\n\
            pub fn pure() -> Int { 1 }\n";
        let diff = reach_diff(&snap(BASE, HOST), &snap(widened, HOST), None);
        assert!(diff.widens());
        assert_eq!(diff.added_edges, vec![edge("main", "host.fetch")]);
        assert_eq!(diff.removed_edges, Vec::new());
        assert_eq!(
            diff.render_text().lines().next(),
            Some("+ main -> host.fetch")
        );

        let narrowed =
            "import host\npub fn main() -> Int { host.now() }\npub fn pure() -> Int { 1 }\n";
        let diff = reach_diff(&snap(BASE, HOST), &snap(narrowed, HOST), None);
        assert!(!diff.widens());
        assert!(diff.has_any_change());
        assert_eq!(diff.removed_edges, vec![edge("main", "host.log")]);
        assert!(
            diff.to_json()
                .contains("\"widened\":false,\"changed\":true")
        );
    }

    #[test]
    fn new_export_contributes_all_edges() {
        let more = format!("{BASE}pub fn audit() -> Int {{ host.log(\"b\")\n host.now() }}\n");
        let diff = reach_diff(&snap(BASE, HOST), &snap(&more, HOST), None);
        assert_eq!(diff.added_exports, vec!["audit".to_owned()]);
        assert_eq!(
            diff.added_edges,
            vec![edge("audit", "host.log"), edge("audit", "host.now")]
        );
        assert!(diff.widens());
        // Filtering to an unchanged export hides the new one.
        let only_main = reach_diff(&snap(BASE, HOST), &snap(&more, HOST), Some("main"));
        assert!(!only_main.has_any_change());
        assert_eq!(only_main.export.as_deref(), Some("main"));
    }

    #[test]
    fn structural_signature_changes_are_detected() {
        let caller = "import host\npub fn main() -> Int { host.fetch(host.Req(url: \"x\")) }\n";
        let host2 = HOST.replace("{ url: String }", "{ url: String, body: String }");
        let caller2 =
            "import host\npub fn main() -> Int { host.fetch(host.Req(url: \"x\", body: \"\")) }\n";
        let diff = reach_diff(&snap(caller, HOST), &snap(caller2, &host2), None);
        assert!(diff.widens());
        assert_eq!(diff.added_edges, Vec::new());
        assert_eq!(
            diff.signature_changes,
            vec![SignatureChange {
                extern_name: "host.fetch".to_owned(),
                old: "(host.Req) -> Int where host.Req = record { url: String }".to_owned(),
                new: "(host.Req) -> Int where host.Req = record { url: String, body: String }"
                    .to_owned(),
            }]
        );
        assert!(diff.render_text().starts_with(
            "~ host.fetch: `(host.Req) -> Int where host.Req = record { url: String }` -> "
        ));
    }

    #[test]
    fn snapshot_json_round_trips_and_serves_as_old_side() {
        let old = snap(BASE, HOST);
        let json = old.to_json();
        assert!(json.starts_with(
            "{\"exports\":[{\"export\":\"main\",\"may_call\":[\"host.log\",\"host.now\"]},{\"export\":\"pure\",\"may_call\":[]}],\"externs\":["
        ));
        assert!(json.ends_with(",\"schema_version\":1}"));
        let parsed = ReachSnapshot::from_json(&json).unwrap();
        assert_eq!(parsed, old);
        assert!(!reach_diff(&parsed, &old, None).has_any_change());

        // Legacy and single-export documents parse too.
        let legacy = ReachSnapshot::from_json(
            "{\"exports\":[{\"export\":\"main\",\"may_call\":[\"host.log\"]}]}",
        )
        .unwrap();
        let diff = reach_diff(&legacy, &old, None);
        assert_eq!(diff.added_edges, vec![edge("main", "host.now")]);
        assert_eq!(diff.added_exports, vec!["pure".to_owned()]);
        let single =
            ReachSnapshot::from_json("{\"export\":\"main\",\"may_call\":[\"host.now\"]}").unwrap();
        assert_eq!(single.exports.len(), 1);
        assert!(ReachSnapshot::from_json("{\"exports\":3}").is_err());
        assert!(ReachSnapshot::from_json("{\"exports\":[],\"schema_version\":9}").is_err());
    }
}
