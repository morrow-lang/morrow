//! Sparse refinement obligations beside the erased type. Nominal edges are
//! looked up by type ID, never unfolded while resolving a recursive type.
use super::{BTreeMap, ItemKind, String, TypeExpr, TypeExprKind, TypeRef, TypeScope};
use alloc::boxed::Box;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Checks<T> {
    #[default]
    Empty,
    Alias(T),
    // List items or map values.
    Item(Box<Self>),
    Some(Box<Self>),
    Result(Box<(Self, Self)>),
}

pub type Nested = Checks<u32>;

impl<T> Checks<T> {
    pub(crate) const fn empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    pub(crate) fn item(&self) -> &Self {
        if let Self::Item(c) = self {
            c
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
) -> Nested {
    let child = |t| obligations(scope, module, t, params);
    match &ty.kind {
        TypeExprKind::List(t) | TypeExprKind::Map(_, t) => {
            let item = child(t);
            if item.empty() {
                Nested::Empty
            } else {
                Nested::Item(Box::new(item))
            }
        }
        TypeExprKind::Option(t) => {
            let item = child(t);
            if item.empty() {
                Nested::Empty
            } else {
                Nested::Some(Box::new(item))
            }
        }
        TypeExprKind::Result(t, e) => {
            let pair = (child(t), child(e));
            if pair.0.empty() && pair.1.empty() {
                Nested::Empty
            } else {
                Nested::Result(Box::new(pair))
            }
        }
        TypeExprKind::Named {
            module: qualifier,
            name,
        } => {
            let entry = match qualifier {
                None if params.is_some_and(|p| p.contains_key(name)) => return Nested::Empty,
                None => scope.type_item(module, name),
                Some(q) => scope
                    .import_target(module, q)
                    .and_then(|m| scope.declared_type_item(m, name)),
            };
            let Some(ItemKind::TypeAlias(i)) = entry.map(|e| e.kind) else {
                return Nested::Empty;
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
