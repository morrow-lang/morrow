//! Optional source facts for configuration hosts. No changes to the emitted image.
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use morrow_bytecode::Program;
use morrow_core::{Diagnostic, Severity, SourceSet, TypeId, TypeRef, sort_diagnostics};
use morrow_syntax::BinOp;

use crate::{
    CompileOptions,
    check::{ContractTable, MetadataMode, check_sources_impl},
    hir::{HirExpr, HirExprKind, HirFieldDefault, const_host_value},
    resolve::{FnSource, Globals, RefinedShape as Nested},
};

/// Inclusive bounds recognized from a conjunction of integer comparisons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub min: i64,
    pub max: i64,
}

impl Bounds {
    fn restrict(&mut self, expr: &HirExpr, globals: &Globals<'_>) -> Option<()> {
        let HirExprKind::Binary { op, left, right } = &expr.kind else {
            return None;
        };
        if *op == BinOp::And {
            self.restrict(left, globals)?;
            return self.restrict(right, globals);
        }
        let (constant, reverse) = match (&left.kind, &right.kind) {
            (HirExprKind::Local(0), _) => (right, false),
            (_, HirExprKind::Local(0)) => (left, true),
            _ => return None,
        };
        if !matches!(
            constant.kind,
            HirExprKind::Int(_) | HirExprKind::Unary { .. }
        ) {
            return None;
        }
        let morrow_core::HostValue::Int(n) = const_host_value(constant, &globals.table)? else {
            return None;
        };
        match (op, reverse) {
            (BinOp::GtEq, false) | (BinOp::LtEq, true) => self.min = self.min.max(n),
            (BinOp::LtEq, false) | (BinOp::GtEq, true) => self.max = self.max.min(n),
            (BinOp::Gt, false) | (BinOp::Lt, true) => self.min = self.min.max(n.checked_add(1)?),
            (BinOp::Lt, false) | (BinOp::Gt, true) => self.max = self.max.min(n.checked_sub(1)?),
            (BinOp::Eq, _) => {
                self.min = self.min.max(n);
                self.max = self.max.min(n);
            }
            _ => return None,
        }
        Some(())
    }
}

/// Only completely translated predicates become host-side interval checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Ranges {
    #[default]
    Empty,
    Alias(Bounds),
    Item(alloc::boxed::Box<Self>),
    Map(alloc::boxed::Box<(Self, Self)>),
    Some(alloc::boxed::Box<Self>),
    Result(alloc::boxed::Box<(Self, Self)>),
}

impl Ranges {
    const fn empty(&self) -> bool {
        matches!(self, Self::Empty)
    }
}

fn translate(shape: &Nested, bounds: &impl Fn(Option<u32>) -> Option<Bounds>) -> Ranges {
    match shape {
        Nested::Empty => Ranges::Empty,
        Nested::Alias(alias) => bounds(Some(*alias)).map_or(Ranges::Empty, Ranges::Alias),
        Nested::List(child) | Nested::Some(child) => {
            let rule = translate(child, bounds);
            if rule.empty() {
                Ranges::Empty
            } else if matches!(shape, Nested::List(_)) {
                Ranges::Item(alloc::boxed::Box::new(rule))
            } else {
                Ranges::Some(alloc::boxed::Box::new(rule))
            }
        }
        Nested::Map(pair) | Nested::Result(pair) => {
            let arms = (translate(&pair.0, bounds), translate(&pair.1, bounds));
            if arms.0.empty() && arms.1.empty() {
                Ranges::Empty
            } else if matches!(shape, Nested::Map(_)) {
                Ranges::Map(alloc::boxed::Box::new(arms))
            } else {
                Ranges::Result(alloc::boxed::Box::new(arms))
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Metadata {
    pub patches: alloc::collections::BTreeSet<TypeId>,
    pub params: BTreeMap<String, Vec<(String, Ranges)>>,
    pub outputs: BTreeMap<String, Ranges>,
    pub fields: BTreeMap<(TypeId, usize), Ranges>,
    pub payloads: BTreeMap<TypeId, BTreeMap<(u8, usize), Ranges>>,
    pub defaults: Vec<HirFieldDefault>,
    pub origins: BTreeMap<(TypeId, usize), Origin>,
}

/// Explicit operands of a nested default constructor. An omitted operand
/// inherits the child's declaration, even though its HIR was restamped.
#[derive(Clone, Debug)]
pub struct Origin {
    pub span: morrow_core::Span,
    pub explicit: BTreeMap<usize, Self>,
}

impl Origin {
    pub(crate) fn new(expr: &HirExpr) -> Self {
        let mut explicit = BTreeMap::new();
        if let HirExprKind::RecordInit {
            fields, defaulted, ..
        } = &expr.kind
        {
            for (i, child) in fields.iter().enumerate() {
                if let Ok(index) = u32::try_from(i)
                    && defaulted.binary_search(&index).is_err()
                {
                    explicit.insert(i, Self::new(child));
                }
            }
        }
        Self {
            span: expr.span,
            explicit,
        }
    }
}

pub(crate) fn collect(g: &Globals<'_>, table: &ContractTable, out: &mut Metadata) {
    let bounds = |alias: Option<u32>| {
        let mut id = alias?;
        if g.alias_type(id)? != TypeRef::Int {
            return None;
        }
        let mut range = Bounds {
            min: i64::MIN,
            max: i64::MAX,
        };
        loop {
            range.restrict(table.preds.get(&id)?.as_ref()?, g)?;
            let Some(parent) = g.refines.get(&id)?.parent else {
                return Some(range);
            };
            id = parent;
        }
    };
    for entry in &g.fns {
        if let Some(id) = entry.source.patch_id() {
            out.patches.insert(id);
        }
        if entry.is_export
            && let FnSource::Fn(decl) = entry.source
        {
            let params = decl
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    (
                        p.name.clone(),
                        entry.refine.nested_shapes.get(&i).map_or_else(
                            || {
                                bounds(entry.refine.params.get(i).copied().flatten())
                                    .map_or(Ranges::Empty, Ranges::Alias)
                            },
                            |shape| translate(shape, &bounds),
                        ),
                    )
                })
                .collect();
            out.params.insert(entry.name.clone(), params);
            let result = match translate(&entry.refine.returned, &bounds) {
                Ranges::Result(pair) => pair.0,
                Ranges::Empty => bounds(entry.refine.ret).map_or(Ranges::Empty, Ranges::Alias),
                other => other,
            };
            if !result.empty() {
                out.outputs.insert(entry.name.clone(), result);
            }
        }
    }
    for (id, fields) in &g.field_refines {
        for (i, alias) in fields.iter().enumerate() {
            if let Some(range) = bounds(*alias) {
                out.fields.insert((*id, i), Ranges::Alias(range));
            }
        }
    }
    for (id, fields) in &g.field_shapes {
        for (&i, shape) in fields {
            let rule = translate(shape, &bounds);
            if !rule.empty() {
                out.fields.insert((*id, i), rule);
            }
        }
    }
    for (id, payloads) in &g.payload_shapes {
        for (&key, shape) in payloads {
            let rule = translate(shape, &bounds);
            if !rule.empty() {
                out.payloads.entry(*id).or_default().insert(key, rule);
            }
        }
    }
}

/// Compile once, sharing the debug sidecar's default extraction without collecting locals.
pub fn compile(
    sources: &SourceSet,
    root: &str,
    options: &CompileOptions,
) -> Result<(Program, Metadata), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let mut mode = MetadataMode::Config(alloc::boxed::Box::default());
    let sources = &crate::sources::Sources::new(sources);
    let hir = check_sources_impl(sources, root, options, &mut mode, &mut diags);
    sort_diagnostics(&mut diags);
    if diags.iter().any(|d| d.severity == Severity::Error) {
        return Err(diags);
    }
    let Some(mut hir) = hir else {
        return Err(diags);
    };
    let MetadataMode::Config(mut metadata) = mode else {
        return Err(diags);
    };
    metadata.defaults = core::mem::take(&mut hir.field_defaults);
    let program = crate::emit::emit_borrowed(&hir, sources, None);
    Ok((program, *metadata))
}
