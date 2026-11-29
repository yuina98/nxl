//! Expressions, and the predicates a pass reads off them.

use nxl_diagnostics::Span;

use super::item::{EnvExpr, HostExpr, ModuleItem, PackageExpr};
use super::pattern::{Param, Pattern};
use super::ty::Type;
use super::{AttrPath, Attribute, Docs, Segment, Text};

// ---------------------------------------------------------------- expressions

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Pipe,
    Range,
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Concat,
    /// `&` on records.
    Merge,
    Mul,
    Div,
    /// `mod`: the remainder of an integer division.
    Mod,
    Coalesce,
    /// `expr ? path`: whether an attribute exists.
    HasAttr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Neg,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StrLit {
    /// The whole literal text including its quotes, so nothing is lost.
    pub raw: Text,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PathLit {
    /// The written path, interpolations included.
    pub raw: Text,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Null,
    Str(StrLit),
    Path(PathLit),
    Name(Text),
    /// A dotted name used as a value in a key position, such as `unitConfig.Description`.
    Record(RecordExpr),
    List(Vec<Expr>),
    Lambda(LambdaExpr),
    Match(MatchExpr),
    If(IfExpr),
    For(ForExpr),
    Block(BlockExpr),
    Quote(Box<Expr>),
    Using {
        scope: Box<Expr>,
        body: Box<Expr>,
    },
    /// `pipe value { f; g }`: the value handed to each step in turn, which is `g(f(value))`.
    /// A step that reads `_` takes the value through the placeholder instead.
    Pipe {
        head: Box<Expr>,
        steps: Vec<Expr>,
    },
    Field {
        base: Box<Expr>,
        segment: Segment,
    },
    /// `value.[a, b]`: several fields read at once.
    Batch {
        base: Box<Expr>,
        fields: Vec<Segment>,
    },
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        arguments: Vec<Expr>,
    },
    /// `host("x86_64-linux") { … }`: a configuration constructor applied to a body. It is a
    /// value, so a function can build a host and return it.
    Host(HostExpr),
    /// `env { base = …; overlays = [ … ] }`: a package set as a value, so a function can
    /// build one from its arguments.
    Env(EnvExpr),
    /// `package { … }`: the derivation a body builds, where a value is expected.
    Package(Box<PackageExpr>),
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    /// `e ? path`: whether an attribute exists. The right side is a path, not a value.
    HasAttr {
        base: Box<Expr>,
        path: AttrPath,
    },
    /// `e :: T`.
    Ascribe {
        value: Box<Expr>,
        ty: Type,
    },
    /// `@attr e`: an annotation on a value.
    Attributed {
        attrs: Vec<Attribute>,
        value: Box<Expr>,
    },
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordExpr {
    pub entries: Vec<RecordEntry>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordEntry {
    pub docs: Docs,
    pub key: RecordKey,
    pub value: RecordValue,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RecordKey {
    Path(AttrPath),
    /// `type T = …`: a type member of an adapter record.
    Type(Text),
}

#[derive(Debug, Clone, PartialEq)]
pub enum RecordValue {
    Expr(Expr),
    Type(Type),
    /// `{ mode }`: the key is also the value.
    Punned(Text),
}

#[derive(Debug, Clone, PartialEq)]
pub struct LambdaExpr {
    pub params: Vec<Param>,
    pub body: Box<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchExpr {
    pub scrutinee: Box<Expr>,
    pub arms: Vec<MatchArm>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IfExpr {
    pub condition: Box<Expr>,
    pub then_branch: Box<Expr>,
    pub else_branch: Option<Box<Expr>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ForExpr {
    pub pattern: Pattern,
    pub iterable: Box<Expr>,
    pub body: Box<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlockExpr {
    pub items: Vec<ModuleItem>,
    /// The value the block evaluates to, if it ends with an expression.
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

impl Expr {
    /// A value with its `@…` annotations taken off, which is what an annotation cannot hide.
    pub fn unannotated(&self) -> &Expr {
        match &self.kind {
            ExprKind::Attributed { value, .. } => value.unannotated(),
            _ => self,
        }
    }

    /// The id a `@witness("id")` annotation on a value names.
    ///
    /// The annotation is read where the value is, before the value itself is examined, so a
    /// fetch that states one is locked by that name rather than by the binding around it.
    pub fn witness_id(&self) -> Option<String> {
        let ExprKind::Attributed { attrs, value } = &self.kind else {
            return None;
        };
        for attr in attrs {
            if attr.name != "witness" {
                continue;
            }
            if let Some(ExprKind::Str(text)) = attr.args.first().map(|arg| &arg.kind) {
                return Some(unquote(&text.raw));
            }
        }
        value.witness_id()
    }

    /// Whether a value asks for something only a build can settle: `fromBuild`, or
    /// `fromBuild("attribute")` naming the attribute to record.
    pub fn settles_by_build(&self) -> bool {
        self.unannotated().flattened_call().0 == Some("fromBuild")
    }

    /// The attribute name `fromBuild("name")` asks for, when it names one.
    pub fn settled_attribute(&self) -> Option<String> {
        let (head, arguments) = self.unannotated().flattened_call();
        if head != Some("fromBuild") {
            return None;
        }
        match &arguments.first()?.kind {
            ExprKind::Str(text) => Some(unquote(&text.raw)),
            _ => None,
        }
    }

    /// The head and the arguments of a curried application: `f(a)(b)` is `f` with `[a, b]`.
    pub fn flattened_call(&self) -> (Option<&str>, Vec<&Expr>) {
        fn walk<'a>(expr: &'a Expr, arguments: &mut Vec<&'a Expr>) -> Option<&'a str> {
            match &expr.kind {
                ExprKind::Call {
                    callee,
                    arguments: applied,
                } => {
                    let head = walk(callee, arguments);
                    arguments.extend(applied.iter());
                    head
                }
                ExprKind::Name(name) => Some(name),
                _ => None,
            }
        }
        let mut arguments = Vec::new();
        let head = walk(self, &mut arguments);
        (head, arguments)
    }
}

/// A written string literal's text without its surrounding quotes.
pub fn unquote(text: &str) -> String {
    let text = text.trim();
    let text = text.strip_prefix('"').unwrap_or(text);
    let text = text.strip_suffix('"').unwrap_or(text);
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> Expr {
        Expr {
            kind: ExprKind::Name(text.to_string()),
            span: Span::builtin(),
        }
    }

    fn call(callee: Expr, argument: Expr) -> Expr {
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(callee),
                arguments: vec![argument],
            },
            span: Span::builtin(),
        }
    }

    fn string(raw: &str) -> Expr {
        Expr {
            kind: ExprKind::Str(StrLit {
                raw: raw.to_string(),
            }),
            span: Span::builtin(),
        }
    }

    fn witness(id: &str, value: Expr) -> Expr {
        Expr {
            kind: ExprKind::Attributed {
                attrs: vec![Attribute {
                    name: "witness".to_string(),
                    args: vec![string(&format!("\"{id}\""))],
                    span: Span::builtin(),
                }],
                value: Box::new(value),
            },
            span: Span::builtin(),
        }
    }

    #[test]
    fn an_annotation_does_not_hide_the_value() {
        let expr = witness("src", name("fromBuild"));
        assert!(matches!(expr.unannotated().kind, ExprKind::Name(_)));
    }

    #[test]
    fn a_witness_reads_through_nested_annotations() {
        let expr = witness("outer", witness("inner", name("x")));
        assert_eq!(expr.witness_id().as_deref(), Some("outer"));
        assert_eq!(name("x").witness_id(), None);
    }

    #[test]
    fn a_build_is_asked_for_with_or_without_an_attribute() {
        assert!(name("fromBuild").settles_by_build());
        assert_eq!(name("fromBuild").settled_attribute(), None);
        let asked = call(name("fromBuild"), string("\"vendorHash\""));
        assert!(asked.settles_by_build());
        assert_eq!(asked.settled_attribute().as_deref(), Some("vendorHash"));
        assert!(!name("fromSourceJson").settles_by_build());
    }

    #[test]
    fn a_curried_build_is_read_through_the_application() {
        let asked = call(call(name("fromBuild"), string("\"a\"")), name("b"));
        assert!(asked.settles_by_build());
        assert_eq!(asked.settled_attribute().as_deref(), Some("a"));
    }

    #[test]
    fn an_annotation_above_a_build_is_read_through() {
        let expr = witness("src", call(name("fromBuild"), string("\"rev\"")));
        assert!(expr.settles_by_build());
        assert_eq!(expr.settled_attribute().as_deref(), Some("rev"));
    }

    #[test]
    fn a_quoted_text_loses_its_quotes() {
        assert_eq!(unquote("  \"1.2.3\"  "), "1.2.3");
        assert_eq!(unquote("1.2.3"), "1.2.3");
    }
}
