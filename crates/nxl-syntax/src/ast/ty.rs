//! Written types: literals, rows, variants, arrows and refinements.

use nxl_diagnostics::Span;

use super::expr::Expr;
use super::{Attribute, Docs, Text};

// ---------------------------------------------------------------- types

/// The literal a type names, as written: `2`, `1.5`, `"a"`, `true`.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Int(i64),
    Float(f64),
    Str(Text),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeKind {
    Named {
        name: Text,
        arguments: Vec<TypeArgument>,
    },
    Optional(Box<Type>),
    List(Box<Type>),
    Record {
        fields: Vec<RecordTypeField>,
        rest: Option<Text>,
    },
    Variant(Vec<VariantMember>),
    Arrow {
        params: Vec<(Option<Text>, Type)>,
        result: Box<Type>,
        effects: Vec<Text>,
    },
    Static(Box<Type>),
    Secret(Box<Type>),
    Dynamic,
    /// `τ where φ`: the refinement is an expression the checker decides or lowers.
    Refined {
        base: Box<Type>,
        refinement: Box<Expr>,
    },
    /// `2`, `"a"`, `true`: the type of one value, as the literal is written.
    Literal(Literal),
    /// `2 | 3`: the type of exactly the values the parts name.
    Union(Vec<Type>),
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeArgument {
    Type(Type),
    /// `Enum(["a", "b"])`: a constructor applied to a value.
    Value(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub enum RecordTypeField {
    Field {
        docs: Docs,
        attrs: Vec<Attribute>,
        name: Text,
        ty: Type,
        default: Option<Expr>,
        span: Span,
    },
    /// `type T`: an abstract member, which only an interface and its implementations use.
    Abstract {
        name: Text,
        span: Span,
    },
    Spread {
        name: Text,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct VariantMember {
    pub name: Text,
    /// `postgres { host: Str }` carries a record payload; `postgres(Str)` carries a
    /// positional one. The lowering tells them apart by the type: a record payload writes
    /// its fields beside `tag`, anything else is written at `payload`.
    pub payload: Option<Type>,
    pub span: Span,
}
