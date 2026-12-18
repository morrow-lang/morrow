//! Collection facts describe every possible item, never a particular index.
//! Mutation discards inferred facts and retains declared ones only after the
//! proof obligation on the new value has been checked.
use super::{
    AVal, BTreeMap, Ctx, HirLValue, HirLValueStep, Prover, RefinedShape, Shape, Span, TypeRef,
    add_tag, join, of, top,
};
use alloc::{format, rc::Rc, string::String, vec, vec::Vec};

pub(super) fn items(value: Option<AVal>) -> AVal {
    of(Shape::Items(value.map(Rc::new)))
}

pub(super) fn item(value: &AVal) -> AVal {
    match &value.shape {
        Shape::Items(Some(fact)) => (**fact).clone(),
        _ => top(),
    }
}

pub(super) fn map_entries(entries: Option<(AVal, AVal)>) -> AVal {
    of(Shape::Map(entries.map(Rc::new)))
}

pub(super) fn map_key(value: &AVal) -> AVal {
    match &value.shape {
        Shape::Map(Some(kv)) => kv.0.clone(),
        _ => top(),
    }
}

pub(super) fn map_val(value: &AVal) -> AVal {
    match &value.shape {
        Shape::Map(Some(kv)) => kv.1.clone(),
        _ => top(),
    }
}

pub(super) fn collect(acc: &mut Option<AVal>, next: AVal) {
    *acc = Some(match acc {
        Some(prev) => join(prev, &next),
        None => next,
    });
}

pub(super) fn payload(value: &AVal, branch: u8) -> AVal {
    if let Shape::Variant(map) = &value.shape
        && let Some(Some(fields)) = map.get(&branch)
        && let Some(v) = fields.first()
    {
        v.clone()
    } else {
        top()
    }
}

pub(super) fn optional(some: AVal) -> AVal {
    of(Shape::Variant(Rc::new(BTreeMap::from([
        (0, Some(Vec::new())),
        (1, Some(vec![some])),
    ]))))
}

pub(super) fn result(ok: AVal, err: AVal) -> AVal {
    of(Shape::Variant(Rc::new(BTreeMap::from([
        (0, Some(vec![ok])),
        (1, Some(vec![err])),
    ]))))
}

impl<'p> Prover<'p, '_, '_> {
    pub(super) fn element_facts(&mut self, shape: &RefinedShape) -> AVal {
        match shape {
            RefinedShape::Empty => top(),
            RefinedShape::Alias(alias) => {
                let mut v = top();
                // Narrow the same way as for scalar parameters. Avoid re-entering
                // predicate evaluation when a predicate itself reads a field.
                if self.checking {
                    self.checking = false;
                    self.assume_refined(&mut v, *alias);
                    self.checking = true;
                } else {
                    add_tag(&mut v, *alias);
                }
                v
            }
            RefinedShape::List(child) => items(Some(self.element_facts(child))),
            RefinedShape::Map(pair) => map_entries(Some((
                self.element_facts(&pair.0),
                self.element_facts(&pair.1),
            ))),
            RefinedShape::Some(child) => optional(self.element_facts(child)),
            RefinedShape::Result(pair) => {
                result(self.element_facts(&pair.0), self.element_facts(&pair.1))
            }
        }
    }

    pub(super) fn check_nested(&mut self, shape: &RefinedShape, v: &AVal, span: Span, ctx: &Ctx) {
        if self.dead || !self.checking {
            return;
        }
        match shape {
            RefinedShape::Empty => {}
            RefinedShape::Alias(alias) => {
                let site = match ctx {
                    Ctx::Field { record, field } => format!("field `{record}.{field}`"),
                    Ctx::Return => format!("the result of `{}`", self.func_name),
                    Ctx::Arg { callee, param, .. } => format!("argument `{param}` of `{callee}`"),
                    _ => String::from("this value"),
                };
                self.check_refine(*alias, v, span, &Ctx::Element(site));
            }
            RefinedShape::List(child) => match &v.shape {
                Shape::Items(None) => {}
                Shape::Items(Some(value)) => self.check_nested(child, value, span, ctx),
                _ => self.check_nested(child, &top(), span, ctx),
            },
            RefinedShape::Map(pair) => match &v.shape {
                Shape::Map(None) => {}
                Shape::Map(Some(kv)) => {
                    self.check_nested(&pair.0, &kv.0, span, ctx);
                    self.check_nested(&pair.1, &kv.1, span, ctx);
                }
                _ => {
                    self.check_nested(&pair.0, &top(), span, ctx);
                    self.check_nested(&pair.1, &top(), span, ctx);
                }
            },
            RefinedShape::Some(_) | RefinedShape::Result(_) => {
                for branch in 0..=1 {
                    let child = shape.branch(branch);
                    if child.empty() {
                        continue;
                    }
                    let payload = if let Shape::Variant(map) = &v.shape {
                        let Some(p) = map.get(&branch) else { continue };
                        p.as_ref().and_then(|a| a.first())
                    } else {
                        None
                    };
                    self.check_nested(child, payload.unwrap_or(&top()), span, ctx);
                }
            }
        }
    }

    pub(super) fn local_shape(&self, slot: u32) -> &'p RefinedShape {
        self.contracts
            .and_then(|c| c.nested_locals.get(&slot))
            .map_or(&RefinedShape::Empty, |p| &p.0)
    }

    // Follow the same typed path as the emitter. An update *below* a refined
    // element must preserve its entire predicate, even if the leaf is plain.
    // Also return the map-key obligation when the final step is `MapIndex`.
    pub(super) fn place_shape_and_map_key(
        &mut self,
        target: &HirLValue,
    ) -> (RefinedShape, RefinedShape) {
        let mut shape = self.local_shape(target.root_slot).clone();
        let Some(mut ty) = self.slot_tys.get(&target.root_slot).cloned() else {
            return (RefinedShape::Empty, RefinedShape::Empty);
        };
        let last = target.steps.len().saturating_sub(1);
        let mut last_map_key = RefinedShape::Empty;
        for (i, step) in target.steps.iter().enumerate() {
            if let RefinedShape::Alias(id) = shape {
                self.check_refine(id, &top(), target.span, &Ctx::Let { ann: target.span });
            }
            match step {
                HirLValueStep::Field {
                    field_idx,
                    field_ty,
                    ..
                } => {
                    let index = usize::try_from(*field_idx).ok();
                    shape = match ty {
                        TypeRef::Record(id) => self
                            .g
                            .field_shapes
                            .get(&id)
                            .and_then(|m| m.get(&index?))
                            .cloned()
                            .unwrap_or_default(),
                        _ => RefinedShape::Empty,
                    };
                    ty = field_ty.clone();
                }
                HirLValueStep::ListIndex { elem_ty, .. } => {
                    shape = shape.list_item().clone();
                    ty = elem_ty.clone();
                }
                HirLValueStep::MapIndex { val_ty, .. } => {
                    if i == last {
                        last_map_key = shape.map_key().clone();
                    }
                    shape = shape.map_val().clone();
                    ty = val_ty.clone();
                }
            }
        }
        (shape, last_map_key)
    }

    pub(super) fn place_shape(&mut self, target: &HirLValue) -> RefinedShape {
        self.place_shape_and_map_key(target).0
    }
}

pub(super) fn unwrap_or(vals: &[AVal], success: u8) -> AVal {
    let [value, fallback] = vals else {
        return top();
    };
    let Shape::Variant(map) = &value.shape else {
        return top();
    };

    let Some(payload) = map.get(&success) else {
        return fallback.clone();
    };
    let Some(inner) = payload.as_ref().and_then(|fields| fields.first()) else {
        return top();
    };
    if map.len() == 1 {
        inner.clone()
    } else {
        join(inner, fallback)
    }
}
