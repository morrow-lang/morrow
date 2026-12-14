//! Optional, bounded `DebugSidecar` source-span tracing for derived output explanations.
//!
//! Runs lazily only when explaining a derived output with `include_source_spans = true`.
//! Zero overhead on `ConfigProgram::compile`, `compose`, or baseline `eval`.
//! When the `debug` crate feature is disabled, degrades gracefully to `SourceTraceStatus::Unavailable`.

#[cfg(feature = "debug")]
mod inner {
    use std::collections::BTreeMap;

    use morrow_bytecode::{ConstructionSite, DebugSidecar};
    use morrow_core::{HostValue, Limits, MapKey, compute_line_col};
    use morrow_vm::{DebugValue, NoopHost, Step, Vm};

    use super::super::pointer::{EnclosingRecord, OutputPointer, enclosing_records};
    use super::super::{BranchEvidence, OutputConstruction, SourceTraceStatus};
    use crate::config::strict::ConfigProgram;
    use crate::impact::SourceSite;
    use crate::schema::program_sha256;

    const MAX_TRACKED_CONSTRUCTIONS: usize = 256;
    const CONSTRUCTION_INSPECT_NODES: usize = 4096;
    const MAX_BRANCHES_PER_EFFECT: usize = 16;

    pub(in super::super) struct BaselineTrace {
        sidecar: DebugSidecar,
        pub(in super::super) construction: Option<OutputConstruction>,
        branches: BTreeMap<(u32, u32), (u32, u32)>,
    }

    fn build_sidecar(cfg: &ConfigProgram) -> Option<DebugSidecar> {
        let (_, sidecar) = morrow_compiler::compile_with_debug_sidecar(
            &cfg.sources,
            &cfg.root,
            &cfg.compile_options,
        )
        .ok()?;
        if sidecar.program_sha256 != program_sha256(&cfg.program) {
            return None;
        }
        Some(sidecar)
    }

    fn sidecar_site(cfg: &ConfigProgram, source_idx: u16, span: (u32, u32)) -> Option<SourceSite> {
        let source_name = cfg.program.debug_sources.get(usize::from(source_idx))?;
        if let Some(file) = cfg.sources.get_by_name(source_name) {
            let pos = compute_line_col(&file.text, span.0);
            return Some(SourceSite {
                source: file.origin.clone().unwrap_or_else(|| file.name.clone()),
                line: pos.line,
                col: pos.col,
                span,
            });
        }
        let (line, col) = cfg
            .program
            .debug_entries
            .iter()
            .find(|e| e.source_id == u32::from(source_idx) && e.byte_start == span.0)
            .map_or((0, 0), |e| (e.line, e.col));
        Some(SourceSite {
            source: source_name.clone(),
            line,
            col,
            span,
        })
    }

    fn incomplete(value: &DebugValue) -> bool {
        match value {
            DebugValue::Truncated { .. } => true,
            DebugValue::String(s) => s.len() > morrow_vm::inspect::MAX_STRING_BYTES,
            DebugValue::List(items) | DebugValue::Variant { fields: items, .. } => {
                items.iter().any(incomplete)
            }
            DebugValue::Record { fields, .. } => fields.iter().any(|(_, v)| incomplete(v)),
            DebugValue::Map(entries) => entries.iter().any(|(k, v)| incomplete(k) || incomplete(v)),
            _ => false,
        }
    }

    // A truncated inspection cannot identify a construction. Compare borrowed
    // values immediately so the trace never retains a stack snapshot.
    fn debug_matches(dv: &DebugValue, hv: &HostValue) -> bool {
        let all = |a: &[DebugValue], b: &[HostValue]| {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| debug_matches(x, y))
        };
        match (dv, hv) {
            (DebugValue::Unit, HostValue::Unit) => true,
            (DebugValue::Bool(a), HostValue::Bool(b)) => a == b,
            (DebugValue::Int(a), HostValue::Int(b)) => a == b,
            (DebugValue::Float(a), HostValue::Float(b)) => a.to_bits() == b.to_bits(),
            (DebugValue::String(a), HostValue::String(b)) => {
                a == b && b.len() <= morrow_vm::inspect::MAX_STRING_BYTES
            }
            (DebugValue::List(a), HostValue::List(b)) => all(a, b),
            (DebugValue::Map(a), HostValue::Map(b)) => {
                a.len() == b.len()
                    && a.iter().zip(b).all(|((dk, dv), (hk, hv))| {
                        let same_key = match (dk, hk) {
                            (DebugValue::Int(i), MapKey::Int(n)) => i == n,
                            (DebugValue::String(a), MapKey::String(b)) => {
                                a == b && b.len() <= morrow_vm::inspect::MAX_STRING_BYTES
                            }
                            _ => false,
                        };
                        same_key && debug_matches(dv, hv)
                    })
            }
            (
                DebugValue::Record { type_name, fields },
                HostValue::Record {
                    type_name: hn,
                    fields: hf,
                },
            ) => {
                type_name == hn
                    && fields.len() == hf.len()
                    && fields.iter().zip(hf).all(|((_, v), h)| debug_matches(v, h))
            }
            (
                DebugValue::Variant {
                    type_name,
                    variant,
                    fields,
                },
                HostValue::Variant {
                    type_name: hn,
                    variant_name,
                    fields: hf,
                },
            ) => type_name == hn && variant == variant_name && all(fields, hf),
            _ => false,
        }
    }

    fn count_branch(
        branches: &mut BTreeMap<(u32, u32), (u32, u32)>,
        key: Option<(u32, u32)>,
        after: Option<morrow_vm::VmPosition>,
    ) {
        if let Some((func_idx, pc)) = key
            && let Some(after) = after
            && after.func_idx == func_idx
        {
            let counts = branches.entry((func_idx, pc)).or_default();
            let count = if after.pc == pc.saturating_add(1) {
                &mut counts.1
            } else {
                &mut counts.0
            };
            *count = count.saturating_add(1);
        }
    }

    fn is_update(program: &crate::Program, pos: Option<morrow_vm::VmPosition>) -> bool {
        pos.and_then(|pos| {
            let func = program.funcs.get(usize::try_from(pos.func_idx).ok()?)?;
            let index = usize::try_from(func.code_start.checked_add(pos.pc)?).ok()?;
            morrow_bytecode::decode_inst(*program.code.get(index)?)
        })
        .is_some_and(|(op, _)| op == morrow_bytecode::Op::FieldSet)
    }

    #[allow(clippy::too_many_lines)]
    pub(in super::super) fn trace_baseline(
        cfg: &ConfigProgram,
        export: &str,
        args: &[HostValue],
        output_value: &HostValue,
        pointer: &OutputPointer,
        limits: Limits,
        max_steps: usize,
    ) -> (Option<BaselineTrace>, SourceTraceStatus) {
        if max_steps == 0 {
            return (None, SourceTraceStatus::Truncated);
        }
        let Some(sidecar) = build_sidecar(cfg) else {
            return (None, SourceTraceStatus::Unavailable);
        };
        let Some((export_idx, _)) = cfg.program.find_export(export) else {
            return (None, SourceTraceStatus::Unavailable);
        };
        let program = &cfg.program;
        let mut vm = Vm::new();
        if vm.start(program, export_idx, args, limits).is_err() {
            return (None, SourceTraceStatus::Unavailable);
        }

        let records = enclosing_records(output_value, pointer);
        let mut matches: Vec<Vec<&ConstructionSite>> = vec![Vec::new(); records.len()];
        let mut updated = vec![false; records.len()];
        let mut inspections = 0usize;
        let mut branches: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
        let mut steps = 0usize;
        let mut truncated = false;

        loop {
            if steps >= max_steps {
                truncated = true;
                break;
            }
            steps = steps.saturating_add(1);
            let pos_before = vm.position();
            // The sidecar only names constructors. A field update can produce the
            // same value, so it must also participate in ambiguity detection.
            let update = !records.is_empty() && is_update(program, pos_before);
            let ctor_site =
                pos_before.and_then(|pos| sidecar.construction_at(pos.func_idx, pos.pc));
            let branch_key = pos_before
                .and_then(|pos| sidecar.branch_at(pos.func_idx, pos.pc))
                .filter(|b| b.kind.is_source_branch())
                .map(|b| (b.func_idx, b.pc));

            match vm.resume(program, &mut NoopHost, 1) {
                Ok(Step::Yielded) => {
                    if update
                        || ctor_site.is_some_and(|site| {
                            records.iter().any(|r| r.type_id == Some(site.type_id))
                        })
                    {
                        if inspections == MAX_TRACKED_CONSTRUCTIONS {
                            truncated = true;
                            break;
                        }
                        inspections = inspections.saturating_add(1);
                        let inspection = vm.inspect(program, CONSTRUCTION_INSPECT_NODES);
                        let Some(top) = inspection
                            .frames
                            .first()
                            .and_then(|frame| frame.stack.last())
                        else {
                            truncated = true;
                            break;
                        };
                        if incomplete(top) {
                            truncated = true;
                            break;
                        }
                        for ((record, sites), changed) in
                            records.iter().zip(&mut matches).zip(&mut updated)
                        {
                            if !debug_matches(top, record.record_value) {
                                continue;
                            }
                            if update {
                                *changed = true;
                            } else if let Some(site) = ctor_site
                                && record.type_id == Some(site.type_id)
                                && sites.len() < 2
                                && !sites
                                    .iter()
                                    .any(|s| s.source_idx == site.source_idx && s.span == site.span)
                            {
                                sites.push(site);
                            }
                        }
                    }
                    count_branch(&mut branches, branch_key, vm.position());
                }
                Ok(Step::Done(_)) => break,
                Ok(Step::HostCall(_)) | Err(_) => {
                    truncated = true;
                    break;
                }
            }
        }
        vm.cancel();

        if truncated {
            return (None, SourceTraceStatus::Truncated);
        }
        let construction = match_output_construction(cfg, &sidecar, records, &matches, &updated);
        (
            Some(BaselineTrace {
                sidecar,
                construction,
                branches,
            }),
            SourceTraceStatus::Complete,
        )
    }

    fn match_output_construction(
        cfg: &ConfigProgram,
        sidecar: &DebugSidecar,
        records: Vec<EnclosingRecord<'_>>,
        matches: &[Vec<&ConstructionSite>],
        updated: &[bool],
    ) -> Option<OutputConstruction> {
        for ((rec, sites), changed) in records.into_iter().zip(matches).zip(updated) {
            let HostValue::Record { type_name, .. } = rec.record_value else {
                continue;
            };
            let Some(site) = sites.first().copied() else {
                continue;
            };
            let ambiguous = *changed || sites.len() > 1;
            let omitted_default = !ambiguous
                && rec
                    .field_index
                    .is_some_and(|fi| site.defaulted_fields.contains(&fi));
            let default_site = if omitted_default
                && let Some(fi) = rec.field_index
                && let Some(def_info) = sidecar.field_default(site.type_id, fi)
            {
                sidecar_site(cfg, def_info.source_idx, def_info.span)
            } else {
                None
            };
            return Some(OutputConstruction {
                record_name: type_name.clone(),
                record_pointer: rec.record_pointer,
                field_name: rec.field_name,
                omitted_default,
                ambiguous,
                constructor_site: if ambiguous {
                    None
                } else {
                    sidecar_site(cfg, site.source_idx, site.span)
                },
                default_site,
            });
        }
        None
    }

    pub(in super::super) fn trace_changed_branches(
        cfg: &ConfigProgram,
        trace: &BaselineTrace,
        export: &str,
        cf_args: &[HostValue],
        limits: Limits,
        max_steps: usize,
    ) -> (Vec<BranchEvidence>, bool) {
        if max_steps == 0 || trace.sidecar.branches.is_empty() {
            return (Vec::new(), max_steps == 0);
        }
        let Some((export_idx, _)) = cfg.program.find_export(export) else {
            return (Vec::new(), false);
        };
        let program = &cfg.program;
        let mut vm = Vm::new();
        if vm.start(program, export_idx, cf_args, limits).is_err() {
            return (Vec::new(), false);
        }
        let mut cf_branches: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
        let mut steps = 0usize;
        let mut truncated = false;
        loop {
            if steps >= max_steps {
                truncated = true;
                break;
            }
            steps = steps.saturating_add(1);
            let pos_before = vm.position();
            let branch_key = pos_before
                .and_then(|pos| trace.sidecar.branch_at(pos.func_idx, pos.pc))
                .filter(|b| b.kind.is_source_branch())
                .map(|b| (b.func_idx, b.pc));
            match vm.resume(program, &mut NoopHost, 1) {
                Ok(Step::Yielded) => {
                    count_branch(&mut cf_branches, branch_key, vm.position());
                }
                Ok(Step::Done(_)) => break,
                Ok(Step::HostCall(_)) | Err(_) => {
                    truncated = true;
                    break;
                }
            }
        }
        vm.cancel();

        if truncated {
            return (Vec::new(), true);
        }
        // Collect all branch sites whose taken/fallthrough counts differed.
        let mut out = Vec::new();
        for site in &trace.sidecar.branches {
            if !site.kind.is_source_branch() {
                continue;
            }
            let key = (site.func_idx, site.pc);
            let base = trace.branches.get(&key).copied().unwrap_or((0, 0));
            let cf = cf_branches.get(&key).copied().unwrap_or((0, 0));
            if base == cf {
                continue;
            }
            if let Some(resolved) = sidecar_site(cfg, site.source_idx, site.span) {
                let candidate = BranchEvidence {
                    kind: site.kind,
                    site: resolved,
                };
                if !out.contains(&candidate) {
                    if out.len() == MAX_BRANCHES_PER_EFFECT {
                        truncated = true;
                        break;
                    }
                    out.push(candidate);
                }
            }
        }
        out.sort_by(|a, b| {
            (
                a.site.source.as_str(),
                a.site.line,
                a.site.col,
                a.site.span,
                a.kind.as_str(),
            )
                .cmp(&(
                    b.site.source.as_str(),
                    b.site.line,
                    b.site.col,
                    b.site.span,
                    b.kind.as_str(),
                ))
        });
        (out, truncated)
    }
}

#[cfg(not(feature = "debug"))]
mod inner {
    use morrow_core::{HostValue, Limits};

    use super::super::pointer::OutputPointer;
    use super::super::{BranchEvidence, OutputConstruction, SourceTraceStatus};
    use crate::config::strict::ConfigProgram;

    pub(in super::super) struct BaselineTrace {
        pub(in super::super) construction: Option<OutputConstruction>,
    }

    #[allow(clippy::too_many_lines)]
    pub(in super::super) const fn trace_baseline(
        _cfg: &ConfigProgram,
        _export: &str,
        _args: &[HostValue],
        _output_value: &HostValue,
        _pointer: &OutputPointer,
        _limits: Limits,
        _max_steps: usize,
    ) -> (Option<BaselineTrace>, SourceTraceStatus) {
        (None, SourceTraceStatus::Unavailable)
    }

    pub(in super::super) const fn trace_changed_branches(
        _cfg: &ConfigProgram,
        _trace: &BaselineTrace,
        _export: &str,
        _cf_args: &[HostValue],
        _limits: Limits,
        _max_steps: usize,
    ) -> (Vec<BranchEvidence>, bool) {
        (Vec::new(), false)
    }
}

pub(super) use inner::{BaselineTrace, trace_baseline, trace_changed_branches};
