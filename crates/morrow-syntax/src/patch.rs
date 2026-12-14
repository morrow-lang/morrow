//! Lowering of `patch` declarations to ordinary records and `impl` blocks.
//!
//! `[pub] patch WebPatch for Web { tls: TlsPatch }` becomes:
//!
//! ```text
//! [pub] record WebPatch {
//!     host: Option<String> = None      // one per `Web` field, in order
//!     tls: TlsPatch = TlsPatch()       // explicit nested patch
//! }
//! impl WebPatch {
//!     [pub] pure fn apply(self, base: Web) -> Web {
//!         Web(host: self.host.unwrap_or(base.host), tls: self.tls.apply(base.tls))
//!     }
//! }
//! ```
//!
//! The pass works on the AST only: it never builds or re-parses source text. Generated
//! work is linear in the number of target fields, and nested patches are applied through
//! their own generated `apply`, so there is no recursive expansion.
//!
//! Spans keep editor tooling honest. A mirrored field reuses the target field's span, so
//! its definition coincides with the target field and renaming one renames both. Synthetic
//! `self` and `base` references use empty spans so they never shadow real symbols.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use morrow_core::{Diagnostic, SourceId, Span};

use crate::ast::{
    Block, CapSpec, Expr, ExprKind, FieldDecl, ImplDecl, ImplMethod, Item, Param, PatchDecl,
    PatchOverride, RecordDecl, TypeExpr, TypeExprKind,
};

/// Name of the generated method on every patch record.
pub const APPLY: &str = "apply";

/// Replace each patch with its lowered record and `impl` block, at the patch's position.
///
/// `had_errors` suppresses "unknown target" diagnostics that a syntax error may have caused.
pub fn lower(
    source: SourceId,
    items: Vec<Item>,
    patches: &[(usize, PatchDecl)],
    had_errors: bool,
    report: &mut dyn FnMut(Diagnostic),
) -> Vec<Item> {
    let lowered = {
        let ctx = Context::new(&items, patches);
        // One wide record may be named by many short patch declarations. Charge
        // mirrored fields and the copied source before allocating generated ASTs.
        let mut budget = 16usize << 20;
        for (_, decl) in patches {
            if let Some(record) = ctx.target_record(decl) {
                let bytes = usize::try_from(record.span.end.saturating_sub(record.span.start))
                    .unwrap_or(usize::MAX);
                let cost = record
                    .fields
                    .len()
                    .saturating_mul(1024)
                    .saturating_add(bytes);
                let Some(left) = budget.checked_sub(cost) else {
                    report(Diagnostic::error(
                        "E0112",
                        decl.span,
                        "patch declarations exceed the module expansion budget",
                    ));
                    return items;
                };
                budget = left;
            }
        }
        let valid_overrides = ctx.check_overrides(report);
        patches
            .iter()
            .zip(valid_overrides)
            .map(|((_, decl), valid)| ctx.lower_one(source, decl, &valid, had_errors, report))
            .collect::<Vec<_>>()
    };
    let mut out = Vec::with_capacity(items.len().saturating_add(lowered.len().saturating_mul(2)));
    let mut generated = patches.iter().map(|(at, _)| *at).zip(lowered).peekable();
    for (idx, item) in items.into_iter().enumerate() {
        while let Some((_, parts)) = generated.next_if(|(at, _)| *at <= idx) {
            out.extend(parts.into_iter().flatten());
        }
        out.push(item);
    }
    for (_, parts) in generated {
        out.extend(parts.into_iter().flatten());
    }
    out
}

/// What a module-level name refers to, for patch validation.
#[derive(Clone, Copy)]
enum Named<'a> {
    Record(&'a RecordDecl),
    Other(&'static str, Span),
}

struct Context<'a> {
    names: BTreeMap<&'a str, Named<'a>>,
    patches: Vec<&'a PatchDecl>,
    /// Patch name to its index in `patches` (first declaration wins).
    patch_index: BTreeMap<&'a str, usize>,
    /// Type name to the span of a hand-written `apply` method in one of its `impl` blocks.
    user_apply: BTreeMap<&'a str, Span>,
}

impl<'a> Context<'a> {
    fn new(items: &'a [Item], patches: &'a [(usize, PatchDecl)]) -> Self {
        let mut names = BTreeMap::new();
        let mut user_apply = BTreeMap::new();
        for item in items {
            let (key, entry) = match item {
                Item::Record(d) => (d.name.as_str(), Named::Record(d)),
                Item::Enum(d) => (d.name.as_str(), Named::Other("an enum", d.span)),
                Item::TypeAlias(d) => (d.name.as_str(), Named::Other("a type alias", d.span)),
                Item::Const(d) => (d.name.as_str(), Named::Other("a const", d.span)),
                Item::Fn(d) => (d.name.as_str(), Named::Other("a function", d.span)),
                Item::ExternFn(d) => (d.name.as_str(), Named::Other("an extern function", d.span)),
                Item::Impl(d) => {
                    if let Some(m) = d.methods.iter().find(|m| m.name == APPLY) {
                        user_apply
                            .entry(d.target.name.as_str())
                            .or_insert(m.name_span);
                    }
                    continue;
                }
                Item::Import(_) | Item::Test(_) | Item::ExpectFn(_) | Item::ExpectConst(_) => {
                    continue;
                }
            };
            names.entry(key).or_insert(entry);
        }
        let mut patch_index = BTreeMap::new();
        for (idx, (_, decl)) in patches.iter().enumerate() {
            patch_index.entry(decl.name.name.as_str()).or_insert(idx);
        }
        Self {
            names,
            patches: patches.iter().map(|(_, d)| d).collect(),
            patch_index,
            user_apply,
        }
    }

    fn target_record(&self, decl: &PatchDecl) -> Option<&'a RecordDecl> {
        match self.names.get(decl.target.name.as_str()) {
            Some(Named::Record(r)) => Some(r),
            _ => None,
        }
    }

    /// Validate every override; returns, per patch, which overrides lower as nested patches.
    ///
    /// An invalid override is reported once and its field falls back to a mirrored
    /// `Option` field, so the lowered code stays well-typed and finite.
    fn check_overrides(&self, report: &mut dyn FnMut(Diagnostic)) -> Vec<Vec<bool>> {
        let mut valid: Vec<Vec<bool>> = Vec::with_capacity(self.patches.len());
        // Same-module nested patch edges, for cycle detection: (from patch, override, to patch).
        let mut edges: Vec<Vec<(usize, usize)>> = Vec::with_capacity(self.patches.len());
        for decl in &self.patches {
            let target = self.target_record(decl);
            let mut flags = Vec::with_capacity(decl.overrides.len());
            let mut out_edges = Vec::new();
            let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
            for (o_idx, o) in decl.overrides.iter().enumerate() {
                let ok = target.is_some_and(|target| {
                    self.check_override(decl, target, o, &mut seen, &mut out_edges, o_idx, report)
                });
                flags.push(ok);
            }
            valid.push(flags);
            edges.push(out_edges);
        }
        self.break_cycles(&edges, &mut valid, report);
        valid
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn check_override(
        &self,
        decl: &PatchDecl,
        target: &RecordDecl,
        o: &'a PatchOverride,
        seen: &mut BTreeMap<&'a str, Span>,
        out_edges: &mut Vec<(usize, usize)>,
        o_idx: usize,
        report: &mut dyn FnMut(Diagnostic),
    ) -> bool {
        let field_name = o.field.name.as_str();
        if let Some(prev) = seen.insert(field_name, o.field.span) {
            report(
                Diagnostic::error(
                    "E0104",
                    o.field.span,
                    format!(
                        "field `{field_name}` appears more than once in patch `{}`",
                        decl.name.name
                    ),
                )
                .with_label("repeated here")
                .with_secondary_label(prev, "first written here"),
            );
            return false;
        }
        let Some(field) = target.fields.iter().find(|f| f.name == field_name) else {
            let names: Vec<&str> = target.fields.iter().map(|f| f.name.as_str()).collect();
            report(
                Diagnostic::error(
                    "E0203",
                    o.field.span,
                    format!("record `{}` has no field `{field_name}`", target.name),
                )
                .with_label("unknown field")
                .with_hint(format!(
                    "`{}` has fields: {}",
                    target.name,
                    names.join(", ")
                )),
            );
            return false;
        };
        let TypeExprKind::Named {
            module: sub_module,
            name: sub_name,
        } = &o.ty.kind
        else {
            report(
                Diagnostic::error(
                    "E0030",
                    o.ty.span,
                    format!("nested patch field `{field_name}` must name a patch type"),
                )
                .with_hint(format!(
                    "declare `patch {}Patch for <record>` and write `{field_name}: {}Patch`, or drop this line to patch `{field_name}` as a whole value",
                    upper_first(field_name),
                    upper_first(field_name)
                )),
            );
            return false;
        };
        let TypeExprKind::Named {
            module: field_module,
            name: field_ty,
        } = &field.ty.kind
        else {
            report(
                Diagnostic::error(
                    "E0030",
                    o.span,
                    format!(
                        "field `{field_name}` of `{}` is not a record, so it cannot take a nested patch",
                        target.name
                    ),
                )
                .with_secondary_label(field.ty.span, "field type declared here")
                .with_hint(format!(
                    "drop this line; `{field_name}` is then patched as a whole value"
                )),
            );
            return false;
        };
        if sub_module.is_some() {
            // Imported patches are checked by the type checker through the generated call.
            return true;
        }
        let Some(&sub_idx) = self.patch_index.get(sub_name.as_str()) else {
            if let Some(named) = self.names.get(sub_name.as_str()) {
                let (what, span) = match named {
                    Named::Record(r) => ("a plain record", r.span),
                    Named::Other(what, span) => (*what, *span),
                };
                report(
                    Diagnostic::error(
                        "E0103",
                        o.ty.span,
                        format!("`{sub_name}` is {what}, not a patch"),
                    )
                    .with_secondary_label(span, format!("`{sub_name}` declared here"))
                    .with_hint(format!(
                        "declare `patch {sub_name} for {field_ty}` or name an existing patch for `{field_ty}`"
                    )),
                );
                return false;
            }
            // Imported selectively; the type checker verifies the generated call.
            return true;
        };
        let Some(sub) = self.patches.get(sub_idx) else {
            return false;
        };
        // Alias targets require module resolution. The generated apply call
        // checks the resolved argument and result in that case.
        if (field_module.is_some() || sub.target.name != *field_ty)
            && matches!(self.names.get(field_ty.as_str()), Some(Named::Record(_)))
        {
            report(
                Diagnostic::error(
                    "E0103",
                    o.ty.span,
                    format!(
                        "patch `{sub_name}` patches `{}`, but field `{field_name}` has type `{}`",
                        sub.target.name,
                        type_text(&field.ty)
                    ),
                )
                .with_secondary_label(sub.span, format!("`{sub_name}` declared here"))
                .with_secondary_label(field.ty.span, "field type declared here"),
            );
            return false;
        }
        out_edges.push((o_idx, sub_idx));
        true
    }

    /// Reject nested patch cycles (`A` nests `B` nests `A`): their defaults never end.
    fn break_cycles(
        &self,
        edges: &[Vec<(usize, usize)>],
        valid: &mut [Vec<bool>],
        report: &mut dyn FnMut(Diagnostic),
    ) {
        const WHITE: u8 = 0;
        const GREY: u8 = 1;
        const BLACK: u8 = 2;
        let mut color = alloc::vec![WHITE; self.patches.len()];
        for root in 0..self.patches.len() {
            if color.get(root) != Some(&WHITE) {
                continue;
            }
            // Iterative DFS: (patch, next edge position).
            let mut stack: Vec<(usize, usize)> = alloc::vec![(root, 0)];
            if let Some(c) = color.get_mut(root) {
                *c = GREY;
            }
            while let Some(&(node, pos)) = stack.last() {
                let next = edges.get(node).and_then(|e| e.get(pos)).copied();
                let Some((o_idx, to)) = next else {
                    if let Some(c) = color.get_mut(node) {
                        *c = BLACK;
                    }
                    stack.pop();
                    continue;
                };
                if let Some(top) = stack.last_mut() {
                    top.1 = pos.saturating_add(1);
                }
                if !valid
                    .get(node)
                    .and_then(|v| v.get(o_idx))
                    .copied()
                    .unwrap_or(false)
                {
                    continue;
                }
                match color.get(to).copied() {
                    Some(WHITE) => {
                        if let Some(c) = color.get_mut(to) {
                            *c = GREY;
                        }
                        stack.push((to, 0));
                    }
                    Some(GREY) => {
                        self.report_cycle(node, o_idx, to, &stack, report);
                        if let Some(flag) = valid.get_mut(node).and_then(|v| v.get_mut(o_idx)) {
                            *flag = false;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn report_cycle(
        &self,
        node: usize,
        o_idx: usize,
        to: usize,
        stack: &[(usize, usize)],
        report: &mut dyn FnMut(Diagnostic),
    ) {
        let (Some(decl), Some(back)) = (self.patches.get(node), self.patches.get(to)) else {
            return;
        };
        let Some(o) = decl.overrides.get(o_idx) else {
            return;
        };
        let from = stack.iter().position(|(n, _)| *n == to).unwrap_or(0);
        let mut chain: Vec<&str> = stack
            .get(from..)
            .unwrap_or_default()
            .iter()
            .filter_map(|(n, _)| self.patches.get(*n).map(|p| p.name.name.as_str()))
            .collect();
        chain.push(back.name.name.as_str());
        report(
            Diagnostic::error(
                "E0103",
                o.span,
                format!(
                    "patch `{}` nests itself: {}",
                    back.name.name,
                    chain.join(" -> ")
                ),
            )
            .with_label("closes the cycle")
            .with_hint(format!(
                "drop this line; `{}` is then patched as a whole value",
                o.field.name
            )),
        );
    }

    fn lower_one(
        &self,
        source: SourceId,
        decl: &PatchDecl,
        valid: &[bool],
        had_errors: bool,
        report: &mut dyn FnMut(Diagnostic),
    ) -> [Option<Item>; 2] {
        let Some(target) = self.check_target(decl, had_errors, report) else {
            return [None, None];
        };
        let overrides: BTreeMap<_, _> = decl
            .overrides
            .iter()
            .zip(valid)
            .filter(|(_, ok)| **ok)
            .map(|(o, _)| (o.field.name.as_str(), o))
            .collect();
        let empty = Span::new(source, decl.span.start, decl.span.start);
        let mut fields = Vec::with_capacity(target.fields.len());
        let mut values = Vec::with_capacity(target.fields.len());
        for field in &target.fields {
            let (patch_field, value) =
                lower_field(field, overrides.get(field.name.as_str()).copied(), empty);
            fields.push(patch_field);
            values.push((field.name.clone(), value, field.span));
        }
        let record = RecordDecl {
            is_pub: decl.is_pub,
            name: decl.name.name.clone(),
            fields,
            span: decl.span,
        };
        if let Some(&user) = self.user_apply.get(decl.name.name.as_str()) {
            report(
                Diagnostic::error(
                    "E0104",
                    user,
                    format!(
                        "method `{APPLY}` on `{}` collides with the method generated by its `patch` declaration",
                        decl.name.name
                    ),
                )
                .with_label("hand-written here")
                .with_secondary_label(decl.name.span, "`patch` generates `apply` here")
                .with_hint("rename the hand-written method"),
            );
            return [Some(Item::Record(record)), None];
        }
        let target_ty = TypeExpr {
            kind: TypeExprKind::Named {
                module: None,
                name: target.name.clone(),
            },
            span: decl.target.span,
        };
        let body = expr(
            ExprKind::RecordInit {
                module: None,
                name: target.name.clone(),
                fields: values,
            },
            decl.target.span,
        );
        let method = ImplMethod {
            is_patch_apply: true,
            is_pub: decl.is_pub,
            name: String::from(APPLY),
            name_span: decl.name.span,
            type_params: Vec::new(),
            self_param: Some(empty),
            params: alloc::vec![Param {
                name: String::from("base"),
                ty: target_ty.clone(),
                span: empty,
            }],
            ret_ty: Some(target_ty),
            caps: Some(CapSpec::Pure(decl.keyword)),
            contracts: Vec::new(),
            body: Block {
                stmts: Vec::new(),
                tail: Some(Box::new(body)),
                span: decl.span,
            },
            span: decl.span,
        };
        let imp = ImplDecl {
            target: decl.name.clone(),
            methods: alloc::vec![method],
            span: decl.span,
        };
        [Some(Item::Record(record)), Some(Item::Impl(imp))]
    }

    /// The target record, after reporting why a patch cannot be lowered.
    fn check_target(
        &self,
        decl: &PatchDecl,
        had_errors: bool,
        report: &mut dyn FnMut(Diagnostic),
    ) -> Option<&'a RecordDecl> {
        let target = &decl.target;
        if decl.name.name == target.name {
            report(
                Diagnostic::error(
                    "E0104",
                    decl.name.span,
                    format!(
                        "patch `{}` cannot share the name of the record it patches",
                        decl.name.name
                    ),
                )
                .with_hint(format!("name it `{}Patch`", target.name)),
            );
            return None;
        }
        let record = match self.names.get(target.name.as_str()) {
            Some(Named::Record(r)) => *r,
            Some(Named::Other(what, span)) => {
                report(
                    Diagnostic::error(
                        "E0103",
                        target.span,
                        format!(
                            "`{}` is {what}; a `patch` target must be a record",
                            target.name
                        ),
                    )
                    .with_secondary_label(*span, format!("`{}` declared here", target.name)),
                );
                return None;
            }
            None => {
                if !had_errors {
                    let hint = if self.patch_index.contains_key(target.name.as_str()) {
                        "a patch cannot patch another patch; target the record itself"
                    } else {
                        "declare the patch in the same module as the record it patches"
                    };
                    report(
                        Diagnostic::error(
                            "E0103",
                            target.span,
                            format!("unknown record `{}` in `patch` declaration", target.name),
                        )
                        .with_hint(hint),
                    );
                }
                return None;
            }
        };
        if record.fields.is_empty() {
            report(
                Diagnostic::error(
                    "E0103",
                    target.span,
                    format!("record `{}` has no fields to patch", target.name),
                )
                .with_secondary_label(record.span, format!("`{}` declared here", target.name)),
            );
            return None;
        }
        if let Some(field) = record.fields.iter().find(|f| f.name == APPLY) {
            report(
                Diagnostic::error(
                    "E0104",
                    decl.name.span,
                    format!(
                        "patch `{}` would mirror field `{APPLY}`, which collides with its generated `{APPLY}` method",
                        decl.name.name
                    ),
                )
                .with_secondary_label(field.span, format!("field `{APPLY}` declared here"))
                .with_hint(format!("rename the `{APPLY}` field of `{}`", record.name)),
            );
            return None;
        }
        Some(record)
    }
}

/// The patch field mirroring `field` and the `apply` expression computing its new value.
///
/// `empty` is the synthetic span for the `self` and `base` roots.
fn lower_field(
    field: &FieldDecl,
    nested: Option<&PatchOverride>,
    empty: Span,
) -> (FieldDecl, Expr) {
    let sp = field.span;
    let Some(o) = nested else {
        let patch_field = FieldDecl {
            name: field.name.clone(),
            ty: TypeExpr {
                kind: TypeExprKind::Option(Box::new(field.ty.clone())),
                span: field.ty.span,
            },
            default: Some(expr(ExprKind::Ident(String::from("None")), sp)),
            span: sp,
        };
        let value = method_call(
            field_of("self", empty, &field.name, sp),
            "unwrap_or",
            field_of("base", empty, &field.name, sp),
            sp,
        );
        return (patch_field, value);
    };
    let patch_field = FieldDecl {
        name: field.name.clone(),
        ty: o.ty.clone(),
        default: Some(empty_patch(&o.ty)),
        span: sp,
    };
    // `base.field` sits on the body line, so renaming the target field renames it too.
    let value = method_call(
        field_of("self", empty, &field.name, sp),
        APPLY,
        field_of("base", empty, &field.name, o.span),
        o.span,
    );
    (patch_field, value)
}

const fn expr(kind: ExprKind, span: Span) -> Expr {
    Expr { kind, span }
}

/// `root.field`, with the synthetic root at `root_span` and the access at `span`.
fn field_of(root: &str, root_span: Span, field: &str, span: Span) -> Expr {
    expr(
        ExprKind::Field {
            target: Box::new(expr(ExprKind::Ident(String::from(root)), root_span)),
            field: String::from(field),
            field_span: span,
        },
        span,
    )
}

fn method_call(receiver: Expr, method: &str, arg: Expr, span: Span) -> Expr {
    expr(
        ExprKind::MethodCall {
            receiver: Box::new(receiver),
            method: String::from(method),
            method_span: span,
            args: alloc::vec![arg],
        },
        span,
    )
}

/// `SubPatch()` / `mod.SubPatch()`: every nested field left unset.
fn empty_patch(ty: &TypeExpr) -> Expr {
    let (module, name) = match &ty.kind {
        TypeExprKind::Named { module, name } => (module.clone(), name.clone()),
        _ => (None, String::new()),
    };
    expr(
        ExprKind::RecordInit {
            module,
            name,
            fields: Vec::new(),
        },
        ty.span,
    )
}

fn upper_first(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |c| {
        let mut out: String = c.to_uppercase().collect();
        out.push_str(chars.as_str());
        out
    })
}

/// Source-like spelling of a type expression, for diagnostics.
fn type_text(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Named { module, name } => module
            .as_ref()
            .map_or_else(|| name.clone(), |m| format!("{m}.{name}")),
        TypeExprKind::List(t) => format!("List<{}>", type_text(t)),
        TypeExprKind::Option(t) => format!("Option<{}>", type_text(t)),
        TypeExprKind::Map(k, v) => format!("Map<{}, {}>", type_text(k), type_text(v)),
        TypeExprKind::Result(t, e) => format!("Result<{}, {}>", type_text(t), type_text(e)),
    }
}
