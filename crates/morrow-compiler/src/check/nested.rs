//! Boundary validation for erased element types. No validator runs on ordinary
//! calls or collection mutations. The prover checks those introductions.
use super::{
    AssignOp, Fcx, HirBlock, HirClause, HirExpr, HirExprKind, HirLValue, HirListHofKind, HirStmt,
    HirStmtKind, MapKeyType, OPTION_TYPE_ID, RESULT_TYPE_ID, RefinedShape, Span, TypeRef, and_all,
    arm, bx, key_type, local, pat_bind, pat_variant, pat_wild, variant,
};
use alloc::{format, string::String, vec, vec::Vec};

const fn boolean(value: bool, span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Bool(value),
        ty: TypeRef::Bool,
        span,
    }
}

impl Fcx<'_, '_, '_, '_> {
    pub(super) fn nested_clause(
        &mut self,
        shape: &RefinedShape,
        slot: u32,
        ty: &TypeRef,
        span: Span,
    ) -> Option<HirClause> {
        if shape.empty() {
            return None;
        }
        let cond = self.nested_condition(shape, slot, ty, span)?;
        Some(HirClause {
            cond,
            span,
            message: None,
            text: format!("refined elements of `{}`", self.display(ty)),
        })
    }

    pub(super) fn nested_condition(
        &mut self,
        shape: &RefinedShape,
        slot: u32,
        ty: &TypeRef,
        span: Span,
    ) -> Option<HirExpr> {
        if self.pred_ctx || self.next_slot >= morrow_core::limits::MAX_FRAME_SLOTS {
            self.d.error("E0413",span,"cannot expand nested validation inside a predicate or beyond the function slot limit");
            return None;
        }
        let value = local(slot, ty.clone(), span);
        let kind = match (shape, ty) {
            (RefinedShape::Alias(alias), _) => {
                let clauses = self.refine_checks(*alias, slot, ty);
                let cond = and_all(clauses.into_iter().map(|c| c.cond).collect(), span);
                if cond.is_none() {
                    self.d
                        .error("E0413", span, "cannot generate an element refinement check");
                }
                return cond;
            }
            (RefinedShape::List(child), TypeRef::List(t)) => {
                let item_slot = self.fresh_slot();
                let body = bx(self.nested_condition(child, item_slot, t, span)?);
                HirExprKind::ListHof {
                    list: bx(value),
                    kind: HirListHofKind::All { item_slot, body },
                }
            }
            (RefinedShape::Map(pair), TypeRef::Map(k, t)) => {
                return self.map_condition(&pair.0, &pair.1, value, *k, t);
            }
            (RefinedShape::Some(_), TypeRef::Option(t)) => {
                return self.payload_condition(shape, value, OPTION_TYPE_ID, &[(1, t)]);
            }
            (RefinedShape::Result(_), TypeRef::Result(t, e)) => {
                return self.payload_condition(shape, value, RESULT_TYPE_ID, &[(0, t), (1, e)]);
            }
            _ => {
                self.d.error(
                    "E0413",
                    span,
                    "cannot validate nested refinement for this type",
                );
                return None;
            }
        };
        Some(HirExpr {
            kind,
            ty: TypeRef::Bool,
            span,
        })
    }

    fn payload_condition(
        &mut self,
        shape: &RefinedShape,
        value: HirExpr,
        id: super::TypeId,
        branches: &[(u8, &TypeRef)],
    ) -> Option<HirExpr> {
        let span = value.span;
        let mut arms = Vec::new();
        for &(index, ty) in branches {
            let child = shape.branch(index);
            if child.empty() {
                continue;
            }
            let item = self.fresh_slot();
            let cond = self.nested_condition(child, item, ty, span)?;
            arms.push(arm(
                pat_variant(
                    id,
                    index,
                    vec![pat_bind(item, ty.clone(), span)],
                    value.ty.clone(),
                    span,
                ),
                None,
                cond,
            ));
        }
        arms.push(arm(
            pat_wild(value.ty.clone(), span),
            None,
            boolean(true, span),
        ));
        Some(HirExpr {
            kind: HirExprKind::Match {
                scrutinee: bx(value),
                arms,
            },
            ty: TypeRef::Bool,
            span,
        })
    }

    // Visit map entries directly, avoiding a second allocation as a list.
    fn map_condition(
        &mut self,
        key_shape: &RefinedShape,
        val_shape: &RefinedShape,
        map: HirExpr,
        key_kind: MapKeyType,
        val_ty: &TypeRef,
    ) -> Option<HirExpr> {
        let span = map.span;
        let valid = self.fresh_slot();
        let val_slot = self.fresh_slot();
        let mut conds = Vec::new();
        let key_slot = if key_shape.empty() {
            if !val_shape.empty() {
                conds.push(self.nested_condition(val_shape, val_slot, val_ty, span)?);
            }
            self.fresh_slot()
        } else {
            let ks = self.fresh_slot();
            conds.push(self.nested_condition(key_shape, ks, &key_type(key_kind), span)?);
            if !val_shape.empty() {
                conds.push(self.nested_condition(val_shape, val_slot, val_ty, span)?);
            }
            ks
        };
        let cond = and_all(conds, span)?;
        let stmt = |kind| HirStmt { kind, span };
        let set = stmt(HirStmtKind::Assign {
            target: HirLValue {
                root_slot: valid,
                steps: Vec::new(),
                ty: TypeRef::Bool,
                span,
            },
            op: AssignOp::Assign,
            value: cond,
        });
        let stop = HirExpr {
            kind: HirExprKind::If {
                cond: bx(HirExpr {
                    kind: HirExprKind::Unary {
                        op: super::UnaryOp::Not,
                        expr: bx(local(valid, TypeRef::Bool, span)),
                    },
                    ty: TypeRef::Bool,
                    span,
                }),
                then_block: HirBlock {
                    stmts: vec![stmt(HirStmtKind::Break)],
                    tail: None,
                    ty: TypeRef::Unit,
                    span,
                },
                else_expr: None,
            },
            ty: TypeRef::Unit,
            span,
        };
        let body = HirBlock {
            stmts: vec![set, stmt(HirStmtKind::Expr(stop))],
            tail: None,
            ty: TypeRef::Unit,
            span,
        };
        let stmts = vec![
            stmt(HirStmtKind::Let {
                slot: Some(valid),
                value: boolean(true, span),
            }),
            stmt(HirStmtKind::ForMap {
                key_slot,
                val_slot,
                map,
                body,
            }),
        ];
        Some(HirExpr {
            kind: HirExprKind::Block(HirBlock {
                stmts,
                tail: Some(bx(local(valid, TypeRef::Bool, span))),
                ty: TypeRef::Bool,
                span,
            }),
            ty: TypeRef::Bool,
            span,
        })
    }

    // A nominal field guard already wrapped some decodes. Only recognize
    // temporaries introduced by that lowering, never arbitrary user blocks.
    fn is_decode(&self, expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::JsonDecode { .. } => true,
            HirExprKind::Block(block) => matches!(block.stmts.as_slice(),
                [HirStmt {kind: HirStmtKind::Let {slot: Some(slot), ..}, ..}]
                    if self.decode_slots.contains(slot)),
            _ => false,
        }
    }

    /// Keep a typed decode fallible. Mark only the generated temporary read
    /// on the success edge, never a user slot holding arbitrary JSON.
    pub(super) fn guard_decode(&mut self, expr: &mut HirExpr, shape: &RefinedShape) {
        if shape.empty() {
            return;
        }
        if let HirExprKind::TryResult(inner) = &mut expr.kind
            && self.is_decode(inner)
        {
            self.guard_decode(
                inner,
                &RefinedShape::Result(bx((shape.clone(), RefinedShape::Empty))),
            );
            return;
        }
        let RefinedShape::Result(pair) = shape else {
            return;
        };
        if !pair.1.empty() || pair.0.empty() || !self.is_decode(expr) {
            return;
        }
        let slot = self.fresh_slot();
        let span = expr.span;
        let ty = expr.ty.clone();
        let Some(cond) = self.nested_condition(shape, slot, &ty, span) else {
            return;
        };
        let error = HirExpr {
            kind: HirExprKind::String(String::from(
                "JSON value does not satisfy its element refinement",
            )),
            ty: TypeRef::String,
            span,
        };
        let rejected = variant(RESULT_TYPE_ID, 1, vec![error], ty.clone(), span);
        let result = HirExpr {
            kind: HirExprKind::If {
                cond: bx(cond),
                then_block: HirBlock {
                    stmts: Vec::new(),
                    tail: Some(bx(local(slot, ty.clone(), span))),
                    ty: ty.clone(),
                    span,
                },
                else_expr: Some(bx(rejected)),
            },
            ty: ty.clone(),
            span,
        };
        let value = core::mem::replace(expr, local(slot, ty.clone(), span));
        expr.kind = HirExprKind::Block(HirBlock {
            stmts: vec![HirStmt {
                kind: HirStmtKind::Let {
                    slot: Some(slot),
                    value,
                },
                span,
            }],
            tail: Some(bx(result)),
            ty,
            span,
        });
        self.checked_decodes.insert(slot, shape.clone());
    }
}
