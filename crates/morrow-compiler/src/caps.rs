//! Compile-time capability contract verification (`pure fn`, `uses [...]`, and `expect`
//! interface capability ceilings).
//!
//! For every annotated function (concrete, `impl` method, or monomorphized generic
//! specialization) and every root `pub fn` governed by an imported `expect pub [pure] fn ...
//! [uses [...]]` contract, runs a level-by-level BFS over the HIR call graph to find every
//! disallowed extern reachable from that function, choosing the deterministic shortest call
//! chain (ties broken alphabetically) and emitting multi-span `E0342` diagnostics.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use morrow_core::{Diagnostic, Span};

use crate::hir::{HirExpr, HirExprKind, HirFn, direct_call_edges, visit_expr};
use crate::resolve::{Diags, Globals, ResolvedCaps};

/// One violating shortest call path from a constrained function to a disallowed extern.
struct Violation {
    extern_name: String,
    /// `(callee_name, call_site_span)` for every hop from the constrained function to the extern.
    hops: Vec<(String, Span)>,
    /// Full display names from start function through every intermediate callee to the extern.
    chain_names: Vec<String>,
}

/// Precomputed deterministic adjacency lists for the HIR call graph.
struct CallGraph {
    fn_names: Vec<String>,
    /// Outgoing internal calls per function, sorted alphabetically by callee name.
    fn_edges: Vec<Vec<(usize, Span)>>,
    /// Outgoing extern calls per function, sorted alphabetically by extern qualified name.
    ext_edges: Vec<Vec<(u32, Span)>>,
}

impl CallGraph {
    fn build(g: &Globals<'_>, funcs: &[Option<HirFn>]) -> Self {
        let count = funcs.len();
        let fn_names: Vec<String> = funcs
            .iter()
            .enumerate()
            .map(|(i, f)| {
                f.as_ref().map_or_else(
                    || {
                        g.fns
                            .get(i)
                            .map_or_else(|| format!("fn#{i}"), |entry| entry.name.clone())
                    },
                    |hir| hir.name.clone(),
                )
            })
            .collect();

        let mut fn_edges: Vec<Vec<(usize, Span)>> = Vec::with_capacity(count);
        let mut ext_edges: Vec<Vec<(u32, Span)>> = Vec::with_capacity(count);

        for func in funcs {
            let Some(hir) = func else {
                fn_edges.push(Vec::new());
                ext_edges.push(Vec::new());
                continue;
            };
            let (raw_fns, raw_exts) = direct_call_edges(hir);
            let mut f_list: Vec<(usize, Span)> = raw_fns
                .into_iter()
                .filter_map(|e| {
                    let idx = usize::try_from(e.target).ok()?;
                    (idx < count).then_some((idx, e.span))
                })
                .collect();
            f_list.sort_by(|(a, _), (b, _)| {
                let na = fn_names.get(*a).map_or("", String::as_str);
                let nb = fn_names.get(*b).map_or("", String::as_str);
                na.cmp(nb).then_with(|| a.cmp(b))
            });

            let mut e_list: Vec<(u32, Span)> =
                raw_exts.into_iter().map(|e| (e.target, e.span)).collect();
            e_list.sort_by(|(a, _), (b, _)| {
                let na = usize::try_from(*a)
                    .ok()
                    .and_then(|i| g.externs.get(i))
                    .map_or("", |e| e.qualified_name.as_str());
                let nb = usize::try_from(*b)
                    .ok()
                    .and_then(|i| g.externs.get(i))
                    .map_or("", |e| e.qualified_name.as_str());
                na.cmp(nb).then_with(|| a.cmp(b))
            });

            fn_edges.push(f_list);
            ext_edges.push(e_list);
        }

        Self {
            fn_names,
            fn_edges,
            ext_edges,
        }
    }

    /// Shortest-path BFS from `start` finding every reachable extern not in `allowed`.
    /// Ties at the same hop depth are broken alphabetically by the full call chain.
    fn violations(&self, g: &Globals<'_>, start: usize, allowed: &BTreeSet<u32>) -> Vec<Violation> {
        #[derive(Clone)]
        struct Node {
            idx: usize,
            hops: Vec<(String, Span)>,
            names: Vec<String>,
        }

        let start_name = self
            .fn_names
            .get(start)
            .cloned()
            .unwrap_or_else(|| format!("fn#{start}"));
        let mut visited: BTreeSet<usize> = BTreeSet::new();
        visited.insert(start);
        let mut found: BTreeMap<u32, Violation> = BTreeMap::new();
        let mut frontier: Vec<Node> = alloc::vec![Node {
            idx: start,
            hops: Vec::new(),
            names: alloc::vec![start_name],
        }];

        while !frontier.is_empty() {
            frontier.sort_by(|a, b| a.names.cmp(&b.names));

            for node in &frontier {
                if let Some(exts) = self.ext_edges.get(node.idx) {
                    for &(ext_idx, ext_span) in exts {
                        if allowed.contains(&ext_idx) || found.contains_key(&ext_idx) {
                            continue;
                        }
                        let ext_name = usize::try_from(ext_idx)
                            .ok()
                            .and_then(|i| g.externs.get(i))
                            .map_or_else(
                                || format!("extern#{ext_idx}"),
                                |e| e.qualified_name.clone(),
                            );
                        let mut hops = node.hops.clone();
                        hops.push((ext_name.clone(), ext_span));
                        let mut chain_names = node.names.clone();
                        chain_names.push(ext_name.clone());
                        found.insert(
                            ext_idx,
                            Violation {
                                extern_name: ext_name,
                                hops,
                                chain_names,
                            },
                        );
                    }
                }
            }

            let mut next_map: BTreeMap<usize, Node> = BTreeMap::new();
            for node in &frontier {
                if let Some(callees) = self.fn_edges.get(node.idx) {
                    for &(callee, call_span) in callees {
                        if visited.contains(&callee) {
                            continue;
                        }
                        let callee_name = self
                            .fn_names
                            .get(callee)
                            .cloned()
                            .unwrap_or_else(|| format!("fn#{callee}"));
                        let mut names = node.names.clone();
                        names.push(callee_name.clone());
                        let better = next_map.get(&callee).is_none_or(|prev| names < prev.names);
                        if better {
                            let mut hops = node.hops.clone();
                            hops.push((callee_name, call_span));
                            next_map.insert(
                                callee,
                                Node {
                                    idx: callee,
                                    hops,
                                    names,
                                },
                            );
                        }
                    }
                }
            }

            for &callee in next_map.keys() {
                visited.insert(callee);
            }
            frontier = next_map.into_values().collect();
        }

        let mut list: Vec<Violation> = found.into_values().collect();
        list.sort_by(|a, b| {
            a.extern_name
                .cmp(&b.extern_name)
                .then_with(|| a.chain_names.cmp(&b.chain_names))
        });
        list
    }
}

/// Verify all function-level (`pure fn` / `uses [...]`) and imported `expect` capability
/// ceilings against the HIR call graph, emitting `E0342` diagnostics on violations.
#[allow(clippy::too_many_lines)]
pub fn verify_capabilities(
    g: &Globals<'_>,
    funcs: &[Option<HirFn>],
    func_caps: &[Option<&ResolvedCaps>],
    d: &mut Diags<'_>,
) {
    if g.externs.is_empty() {
        return;
    }
    let has_fn_caps = func_caps.iter().any(Option::is_some);
    let has_expect_caps = g
        .expect_fns
        .iter()
        .any(|e| e.module != g.graph.root && e.caps.is_some());
    if !has_fn_caps && !has_expect_caps {
        return;
    }

    let cg = CallGraph::build(g, funcs);

    // 1. Function-level capability ceilings (`pure fn` / `uses [...]`).
    for (idx, caps_opt) in func_caps.iter().enumerate() {
        let Some(caps) = caps_opt else {
            continue;
        };
        if funcs.get(idx).and_then(Option::as_ref).is_none() {
            continue;
        }
        let fn_name = cg.fn_names.get(idx).map_or("<fn>", String::as_str);
        for v in cg.violations(g, idx, &caps.allowed) {
            let msg = if caps.is_pure {
                format!(
                    "pure function `{fn_name}` can reach disallowed host extern `{}`",
                    v.extern_name
                )
            } else {
                format!(
                    "function `{fn_name}` can reach disallowed host extern `{}`",
                    v.extern_name
                )
            };
            let primary_label = if caps.is_pure {
                "declared `pure` here"
            } else {
                "capability ceiling declared here"
            };
            let hint = if caps.is_pure {
                format!(
                    "remove `pure` and add `uses [{}]` if this host call is intended",
                    v.extern_name
                )
            } else {
                format!("add `{}` to `uses [...]` or remove the call", v.extern_name)
            };
            let mut diag = Diagnostic::error("E0342", caps.span, msg)
                .with_label(primary_label)
                .with_note(format!("call chain: {}", v.chain_names.join(" -> ")))
                .with_hint(hint);
            diag = attach_hop_labels(diag, &v.hops, &v.extern_name);
            d.report(diag);
        }
    }

    // 2. Imported `expect pub [pure] fn ... [uses [...]]` interface contracts against root exports.
    for exp in &g.expect_fns {
        if exp.module == g.graph.root {
            continue;
        }
        let Some(exp_caps) = &exp.caps else {
            continue;
        };
        let Some((fn_idx, fn_entry)) = g
            .fns
            .iter()
            .enumerate()
            .find(|(_, f)| f.is_export && f.name == exp.decl.name)
        else {
            continue;
        };
        if funcs.get(fn_idx).and_then(Option::as_ref).is_none() {
            continue;
        }
        let iface_name = g
            .graph
            .modules
            .get(exp.module)
            .map_or("<interface>", |m| m.name);
        for v in cg.violations(g, fn_idx, &exp_caps.allowed) {
            let msg = format!(
                "export `{}` violates `{iface_name}` capability contract: can reach disallowed host extern `{}`",
                fn_entry.name, v.extern_name
            );
            let hint = if exp_caps.is_pure {
                format!(
                    "export `{}` must be pure according to `{iface_name}`; remove the host call",
                    fn_entry.name
                )
            } else {
                format!(
                    "remove the call to `{}` or update the `{iface_name}` capability contract",
                    v.extern_name
                )
            };
            let mut diag = Diagnostic::error("E0342", fn_entry.source.span(), msg)
                .with_label("export violates interface capability contract")
                .with_secondary_label(
                    exp_caps.span,
                    format!("capability ceiling declared in `{iface_name}` here"),
                )
                .with_note(format!("call chain: {}", v.chain_names.join(" -> ")))
                .with_hint(hint);
            diag = attach_hop_labels(diag, &v.hops, &v.extern_name);
            d.report(diag);
        }
    }
}

fn attach_hop_labels(mut diag: Diagnostic, hops: &[(String, Span)], ext_name: &str) -> Diagnostic {
    let last_idx = hops.len().saturating_sub(1);
    for (i, (target, span)) in hops.iter().enumerate() {
        let label = if i == last_idx {
            format!("calls disallowed extern `{ext_name}` here")
        } else {
            format!("calls `{target}` here")
        };
        diag = diag.with_secondary_label(*span, label);
    }
    diag
}

/// Verify that refinement predicates and contract clauses (`what`, `span`, checked
/// expressions) cannot reach any host extern, directly or through called functions.
pub fn verify_pure_exprs(
    g: &Globals<'_>,
    funcs: &[Option<HirFn>],
    items: &[(String, Span, Vec<&HirExpr>)],
    d: &mut Diags<'_>,
) {
    if g.externs.is_empty() || items.is_empty() {
        return;
    }
    let cg = CallGraph::build(g, funcs);
    let allowed = BTreeSet::new();
    for (what, span, exprs) in items {
        let mut direct_fns: BTreeMap<u32, Span> = BTreeMap::new();
        let mut direct_exts: BTreeMap<u32, Span> = BTreeMap::new();
        for expr in exprs {
            visit_expr(expr, &mut |e| match &e.kind {
                HirExprKind::CallFn { func_idx, .. } => {
                    direct_fns.entry(*func_idx).or_insert(e.span);
                }
                HirExprKind::CallExtern { extern_idx, .. } => {
                    direct_exts.entry(*extern_idx).or_insert(e.span);
                }
                _ => {}
            });
        }
        let found = if let Some((ext, call_span)) = direct_exts.iter().next() {
            let name = usize::try_from(*ext)
                .ok()
                .and_then(|i| g.externs.get(i))
                .map_or_else(|| format!("extern#{ext}"), |e| e.qualified_name.clone());
            Some((name.clone(), alloc::vec![(name, *call_span)]))
        } else {
            direct_fns.iter().find_map(|(callee, call_span)| {
                let start = usize::try_from(*callee).ok()?;
                funcs.get(start)?.as_ref()?;
                let v = cg.violations(g, start, &allowed).into_iter().next()?;
                let callee_name = cg.fn_names.get(start).cloned().unwrap_or_default();
                let mut hops = alloc::vec![(callee_name, *call_span)];
                hops.extend(v.hops);
                Some((v.extern_name, hops))
            })
        };
        let Some((ext_name, hops)) = found else {
            continue;
        };
        let diag = Diagnostic::error(
            "E0342",
            *span,
            format!("{what} must be pure, but it can reach host extern `{ext_name}`"),
        )
        .with_label("refinement predicates and contract clauses cannot call host functions")
        .with_hint("compute the value before the call, or move the host call out of the predicate");
        d.report(attach_hop_labels(diag, &hops, &ext_name));
    }
}
