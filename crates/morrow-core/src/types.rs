use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Identifier of a nominal type (`Option`, `Result`, or user `record`/`enum`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TypeId(pub u16);

/// Reserved built-in `Option<T>` type ID.
pub const OPTION_TYPE_ID: TypeId = TypeId(0);
/// Reserved built-in `Result<T, E>` type ID.
pub const RESULT_TYPE_ID: TypeId = TypeId(1);
/// First user-defined nominal type ID.
pub const USER_TYPE_START: u16 = 2;

/// Valid map key types in v0.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MapKeyType {
    Int,
    String,
}

impl fmt::Display for MapKeyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int => f.write_str("Int"),
            Self::String => f.write_str("String"),
        }
    }
}

/// Static type reference shared across compiler, bytecode metadata, and VM boundary checks.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TypeRef {
    Unit,
    Bool,
    Int,
    Float,
    String,
    List(Box<Self>),
    Map(MapKeyType, Box<Self>),
    Option(Box<Self>),
    Result(Box<Self>, Box<Self>),
    Record(TypeId),
    Enum(TypeId),
}

impl TypeRef {
    pub fn display_with(&self, table: &TypeTable) -> String {
        match self {
            Self::Unit => String::from("Unit"),
            Self::Bool => String::from("Bool"),
            Self::Int => String::from("Int"),
            Self::Float => String::from("Float"),
            Self::String => String::from("String"),
            Self::List(inner) => alloc::format!("List<{}>", inner.display_with(table)),
            Self::Map(k, v) => alloc::format!("Map<{k}, {}>", v.display_with(table)),
            Self::Option(inner) => alloc::format!("Option<{}>", inner.display_with(table)),
            Self::Result(ok, err) => {
                alloc::format!(
                    "Result<{}, {}>",
                    ok.display_with(table),
                    err.display_with(table)
                )
            }
            Self::Record(id) | Self::Enum(id) => table
                .get(*id)
                .map_or_else(|| alloc::format!("Type#{}", id.0), |def| def.name().into()),
        }
    }
}

/// Named field inside a nominal `record`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDef {
    pub name: String,
    pub ty: TypeRef,
}

/// Named variant inside a nominal `enum`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantDef {
    pub name: String,
    pub payload: Vec<TypeRef>,
}

/// Nominal user type definition (starting at `TypeId(2)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeDef {
    Record {
        name: String,
        fields: Vec<FieldDef>,
    },
    Enum {
        name: String,
        variants: Vec<VariantDef>,
    },
}

impl TypeDef {
    pub fn name(&self) -> &str {
        match self {
            Self::Record { name, .. } | Self::Enum { name, .. } => name,
        }
    }
}

/// Function signature (params + return type).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnSig {
    pub params: Vec<TypeRef>,
    pub ret: TypeRef,
}

/// Host-imported `extern fn` descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternSig {
    pub qualified_name: String,
    pub sig: FnSig,
}

/// Table of user nominal types (indices correspond to `TypeId(USER_TYPE_START + idx)`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TypeTable {
    defs: Vec<TypeDef>,
}

impl TypeTable {
    pub const fn new() -> Self {
        Self { defs: Vec::new() }
    }

    pub fn push(&mut self, def: TypeDef) -> Option<TypeId> {
        let idx = u16::try_from(self.defs.len()).ok()?;
        let id = USER_TYPE_START.checked_add(idx)?;
        self.defs.push(def);
        Some(TypeId(id))
    }

    pub fn get(&self, id: TypeId) -> Option<&TypeDef> {
        let idx = id.0.checked_sub(USER_TYPE_START)?;
        self.defs.get(usize::from(idx))
    }

    pub fn find_by_name(&self, name: &str) -> Option<(TypeId, &TypeDef)> {
        for (i, def) in self.defs.iter().enumerate() {
            if def.name() == name {
                let idx = u16::try_from(i).ok()?;
                let id = USER_TYPE_START.checked_add(idx)?;
                return Some((TypeId(id), def));
            }
        }
        None
    }

    pub fn defs(&self) -> &[TypeDef] {
        &self.defs
    }
}
