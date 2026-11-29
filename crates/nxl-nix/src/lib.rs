//! The Nix expression IR.
//!
//! The printer is the only place text is produced, so the IR has to hold everything the
//! printer decides about: whether a string is a literal or an interpolation, whether a
//! binding is written as `inherit`, and which operators are written infix. Nothing here
//! holds a pre-rendered fragment except [`NixExpr::Raw`], which only the elaborator can
//! build from a known primitive.

use std::fmt;

pub mod printer;

#[derive(Debug, Clone, PartialEq)]
pub enum Selector {
    Name(String),
    /// `"org/gnome"` — a name that is not an identifier.
    Quoted(String),
    /// `${name}`.
    Dynamic(Box<NixExpr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// `//`
    Update,
    /// `++`
    Concat,
    /// `==`, `!=`
    Eq,
    Ne,
    /// `<`, `<=`, `>`, `>=`
    Lt,
    Le,
    Gt,
    Ge,
    /// `&&`, `||`
    And,
    Or,
    /// `+`, `-`, `*`, `/`
    Add,
    Sub,
    Mul,
    Div,
    /// `?`
    HasAttr,
    /// `??`
    Coalesce,
    /// `->`
    Implication,
}

impl Op {
    pub fn text(self) -> &'static str {
        match self {
            Op::Update => "//",
            Op::Concat => "++",
            Op::Eq => "==",
            Op::Ne => "!=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::And => "&&",
            Op::Or => "||",
            Op::Add => "+",
            Op::Sub => "-",
            Op::Mul => "*",
            Op::Div => "/",
            Op::HasAttr => "?",
            Op::Coalesce => "??",
            Op::Implication => "->",
        }
    }

    /// How tightly the operator binds; used only to decide when an operand needs
    /// parentheses, never to re-associate anything.
    pub fn precedence(self) -> u8 {
        match self {
            Op::Implication => 1,
            Op::Or => 2,
            Op::And => 3,
            Op::Eq | Op::Ne => 4,
            Op::Lt | Op::Le | Op::Gt | Op::Ge => 5,
            Op::Update => 6,
            Op::Concat => 7,
            Op::Add | Op::Sub => 8,
            Op::Mul | Op::Div => 9,
            Op::HasAttr | Op::Coalesce => 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StrPart {
    Text(String),
    Interpolation(NixExpr),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    /// `name = value;`
    Named {
        name: String,
        value: NixExpr,
        docs: Vec<String>,
    },
    /// `"quoted" = value;`
    NamedQuoted { name: String, value: NixExpr },
    /// `${dynamic} = value;`
    NamedDynamic { name: NixExpr, value: NixExpr },
    /// `inherit a b;` and `inherit (expr) a b;`
    Inherit {
        from: Option<NixExpr>,
        names: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Name(String),
    /// `{ a, b ? default, ... }`
    Record {
        fields: Vec<(String, Option<NixExpr>)>,
        rest: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum NixExpr {
    Int(i64),
    Float(f64),
    Bool(bool),
    Null,
    Str(Vec<StrPart>),
    /// A path literal, written as is: `./x`, `/nix/store/...`.
    Path(String),
    /// `https://…` or a store path written as a URI.
    Uri(String),
    Attrs(Vec<Bind>),
    List(Vec<NixExpr>),
    Lambda {
        param: Param,
        body: Box<NixExpr>,
    },
    Apply {
        function: Box<NixExpr>,
        arguments: Vec<NixExpr>,
        /// `f { … }`: the last argument is a record written without parentheses.
        trailing_record: bool,
    },
    Select {
        base: Box<NixExpr>,
        path: Vec<Selector>,
        fallback: Option<Box<NixExpr>>,
    },
    With {
        scope: Box<NixExpr>,
        body: Box<NixExpr>,
    },
    Let {
        bindings: Vec<Bind>,
        body: Box<NixExpr>,
    },
    If {
        condition: Box<NixExpr>,
        then_branch: Box<NixExpr>,
        else_branch: Box<NixExpr>,
    },
    Op {
        op: Op,
        left: Box<NixExpr>,
        right: Box<NixExpr>,
    },
    /// `base ? path`: existence, which is not an application of `?` to a value.
    HasAttr {
        base: Box<NixExpr>,
        path: Vec<Selector>,
    },
    Not(Box<NixExpr>),
    Negate(Box<NixExpr>),
    /// A fragment the elaborator built from a known primitive. It is never produced from
    /// user text, so it cannot smuggle a hand-written string into the output.
    Raw(String),
}

impl NixExpr {
    pub fn string(text: impl Into<String>) -> NixExpr {
        NixExpr::Str(vec![StrPart::Text(text.into())])
    }

    pub fn ident(name: impl Into<String>) -> NixExpr {
        NixExpr::Raw(name.into())
    }

    /// `a.b.c`
    pub fn select(base: NixExpr, path: impl IntoIterator<Item = Selector>) -> NixExpr {
        NixExpr::Select {
            base: Box::new(base),
            path: path.into_iter().collect(),
            fallback: None,
        }
    }

    pub fn apply(function: NixExpr, arguments: Vec<NixExpr>) -> NixExpr {
        NixExpr::Apply {
            function: Box::new(function),
            arguments,
            trailing_record: false,
        }
    }

    pub fn op(op: Op, left: NixExpr, right: NixExpr) -> NixExpr {
        NixExpr::Op {
            op,
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    pub fn if_then_else(condition: NixExpr, then_branch: NixExpr, else_branch: NixExpr) -> NixExpr {
        NixExpr::If {
            condition: Box::new(condition),
            then_branch: Box::new(then_branch),
            else_branch: Box::new(else_branch),
        }
    }

    pub fn attrs(bindings: Vec<Bind>) -> NixExpr {
        NixExpr::Attrs(bindings)
    }

    pub fn list(items: Vec<NixExpr>) -> NixExpr {
        NixExpr::List(items)
    }
}

/// A name that needs no quotes in an attribute position.
///
/// A keyword is not one, however it is spelled: the target language reads `else = 1` as the
/// start of an `else` branch, so a field of that name is written `"else" = 1`.
pub fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    characters.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '\'')
        && !is_keyword(name)
}

/// The words the target language keeps for itself. `or` is not one of them: it is only read
/// as a keyword after a selection's fallback position, and an attribute may be named `or`.
pub fn is_keyword(name: &str) -> bool {
    matches!(
        name,
        "assert" | "else" | "if" | "in" | "inherit" | "let" | "rec" | "then" | "with"
    )
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Selector::Name(name) => f.write_str(name),
            Selector::Quoted(name) => write!(f, "{:?}", name),
            Selector::Dynamic(_) => f.write_str("${…}"),
        }
    }
}

/// Every path literal an expression holds, in source order.
///
/// A bundle keeps the hand-written files it names — a userscript, a patch, an extension
/// directory — by path, and a root that holds the bundle has to hold those too.
pub fn paths(expr: &NixExpr) -> Vec<String> {
    let mut found = Vec::new();
    collect_paths(expr, &mut found);
    found
}

fn collect_paths(expr: &NixExpr, out: &mut Vec<String>) {
    match expr {
        NixExpr::Path(literal) => out.push(literal.clone()),
        NixExpr::Str(parts) => {
            for part in parts {
                if let StrPart::Interpolation(inner) = part {
                    collect_paths(inner, out);
                }
            }
        }
        NixExpr::Attrs(bindings) => {
            for binding in bindings {
                match binding {
                    Bind::Named { value, .. }
                    | Bind::NamedQuoted { value, .. }
                    | Bind::NamedDynamic { value, .. } => collect_paths(value, out),
                    Bind::Inherit { .. } => {}
                }
            }
        }
        NixExpr::List(items) => {
            for item in items {
                collect_paths(item, out);
            }
        }
        NixExpr::Lambda { body, .. } => collect_paths(body, out),
        NixExpr::Apply {
            function,
            arguments,
            ..
        } => {
            collect_paths(function, out);
            for argument in arguments {
                collect_paths(argument, out);
            }
        }
        NixExpr::Select {
            base,
            path,
            fallback,
        } => {
            collect_paths(base, out);
            for selector in path {
                if let Selector::Dynamic(inner) = selector {
                    collect_paths(inner, out);
                }
            }
            if let Some(fallback) = fallback {
                collect_paths(fallback, out);
            }
        }
        NixExpr::With { scope, body } => {
            collect_paths(scope, out);
            collect_paths(body, out);
        }
        NixExpr::Let { bindings, body } => {
            for binding in bindings {
                match binding {
                    Bind::Named { value, .. }
                    | Bind::NamedQuoted { value, .. }
                    | Bind::NamedDynamic { value, .. } => collect_paths(value, out),
                    Bind::Inherit { .. } => {}
                }
            }
            collect_paths(body, out);
        }
        NixExpr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_paths(condition, out);
            collect_paths(then_branch, out);
            collect_paths(else_branch, out);
        }
        NixExpr::Op { left, right, .. } => {
            collect_paths(left, out);
            collect_paths(right, out);
        }
        NixExpr::HasAttr { base, path } => {
            collect_paths(base, out);
            for selector in path {
                if let Selector::Dynamic(inner) = selector {
                    collect_paths(inner, out);
                }
            }
        }
        NixExpr::Not(inner) | NixExpr::Negate(inner) => collect_paths(inner, out),
        _ => {}
    }
}
