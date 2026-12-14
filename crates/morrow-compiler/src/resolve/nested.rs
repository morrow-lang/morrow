//! Sparse refinement obligations beside the erased type. Nominal edges are
//! looked up by type ID, never unfolded while resolving a recursive type.
use super::{BTreeMap, ItemKind, String, TypeExpr, TypeExprKind, TypeRef, TypeScope};
use alloc::boxed::Box;

/// Full compiler-internal sparse refinement obligations, distinguishing lists
/// from maps so both map keys and map values are checked and proven.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RefinedShape {
    #[default]
    Empty,
    Alias(u32),
    List(Box<Self>),
    /// `(key, value)` refinement obligations of a `Map<K, V>`.
    Map(Box<(Self, Self)>),
    Some(Box<Self>),
    Result(Box<(Self, Self)>),
}

impl RefinedShape {
    pub(crate) const fn empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    pub(crate) const fn is_container(&self) -> bool {
        matches!(
            self,
            Self::List(_) | Self::Map(_) | Self::Some(_) | Self::Result(_)
        )
    }

    pub(crate) fn list_item(&self) -> &Self {
        if let Self::List(c) = self {
            c
        } else {
            &Self::Empty
        }
    }

    pub(crate) fn map_key(&self) -> &Self {
        if let Self::Map(pair) = self {
            &pair.0
        } else {
            &Self::Empty
        }
    }

    pub(crate) fn map_val(&self) -> &Self {
        if let Self::Map(pair) = self {
            &pair.1
        } else {
            &Self::Empty
        }
    }

    pub(crate) fn branch(&self, variant: u8) -> &Self {
        match (self, variant) {
            (Self::Result(pair), 0) => &pair.0,
            (Self::Result(pair), 1) => &pair.1,
            (Self::Some(child), 1) => child,
            _ => &Self::Empty,
        }
    }

    /// Top-level alias obligations are already handled by the static prover.
    pub(crate) fn container(self) -> Self {
        if matches!(self, Self::Alias(_)) {
            Self::Empty
        } else {
            self
        }
    }
}

pub(super) fn obligations(
    scope: &impl TypeScope,
    module: usize,
    ty: &TypeExpr,
    params: Option<&BTreeMap<String, TypeRef>>,
) -> RefinedShape {
    let child = |t| obligations(scope, module, t, params);
    match &ty.kind {
        TypeExprKind::List(t) => {
            let item = child(t);
            if item.empty() {
                RefinedShape::Empty
            } else {
                RefinedShape::List(Box::new(item))
            }
        }
        TypeExprKind::Map(k, v) => {
            let pair = (child(k), child(v));
            if pair.0.empty() && pair.1.empty() {
                RefinedShape::Empty
            } else {
                RefinedShape::Map(Box::new(pair))
            }
        }
        TypeExprKind::Option(t) => {
            let item = child(t);
            if item.empty() {
                RefinedShape::Empty
            } else {
                RefinedShape::Some(Box::new(item))
            }
        }
        TypeExprKind::Result(t, e) => {
            let pair = (child(t), child(e));
            if pair.0.empty() && pair.1.empty() {
                RefinedShape::Empty
            } else {
                RefinedShape::Result(Box::new(pair))
            }
        }
        TypeExprKind::Named {
            module: qualifier,
            name,
        } => {
            let entry = match qualifier {
                None if params.is_some_and(|p| p.contains_key(name)) => {
                    return RefinedShape::Empty;
                }
                None => scope.type_item(module, name),
                Some(q) => scope
                    .import_target(module, q)
                    .and_then(|m| scope.declared_type_item(m, name)),
            };
            let Some(ItemKind::TypeAlias(i)) = entry.map(|e| e.kind) else {
                return RefinedShape::Empty;
            };
            scope
                .aliases()
                .checks
                .borrow()
                .get(&i)
                .cloned()
                .unwrap_or_default()
        }
    }
}
