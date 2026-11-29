//! Destructuring patterns, and the parameters a lambda or a build item names.

use nxl_diagnostics::Span;

use super::Text;
use super::expr::Expr;
use super::ty::Type;

// ---------------------------------------------------------------- patterns and params

#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    Ident {
        name: Text,
        span: Span,
    },
    Record {
        fields: Vec<PatternField>,
        span: Span,
    },
    List {
        fields: Vec<PatternField>,
        span: Span,
    },
    /// `postgres({ host })`: a constructor applied to a payload.
    Applied {
        name: Text,
        payload: Box<Pattern>,
        span: Span,
    },
    Error {
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PatternField {
    /// `...` in a record pattern.
    pub rest: bool,
    pub name: Option<Text>,
    /// `name: deeper` binds the field and matches `deeper`.
    pub sub: Option<Pattern>,
    /// `name ? default` and `name = default` are the same thing written two ways.
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub pattern: Pattern,
    pub ty: Option<Type>,
    pub span: Span,
}
