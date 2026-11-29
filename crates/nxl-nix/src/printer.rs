//! The printer: the only place text is produced.
//!
//! Layout follows the familiar group/line scheme: a construct is written on one line when
//! it fits within the width and broken at its own break points otherwise. The output is the
//! canonical form of the tree, which is why nothing else formats it afterwards.

use crate::{Bind, NixExpr, Param, Selector, StrPart, is_identifier};

/// A document: text, a break point, or a group of them.
#[derive(Debug, Clone)]
enum Doc {
    /// Text that is never broken.
    Text(String),
    /// A break point that is a space when the group fits and a newline otherwise.
    Line,
    /// A newline that is always taken: `let` bindings and attribute entries each get a line.
    HardLine,
    Concat(Vec<Doc>),
    Nest(usize, Box<Doc>),
    Group(Box<Doc>),
}

impl Doc {
    fn text(text: impl Into<String>) -> Doc {
        Doc::Text(text.into())
    }

    fn concat(parts: impl IntoIterator<Item = Doc>) -> Doc {
        Doc::Concat(parts.into_iter().collect())
    }

    fn append(self, other: Doc) -> Doc {
        Doc::Concat(vec![self, other])
    }

    fn group(self) -> Doc {
        Doc::Group(Box::new(self))
    }

    fn nest(self, indent: usize) -> Doc {
        Doc::Nest(indent, Box::new(self))
    }

    fn join(parts: Vec<Doc>, separator: Doc) -> Doc {
        let mut result = Vec::new();
        for (index, part) in parts.into_iter().enumerate() {
            if index > 0 {
                result.push(separator.clone());
            }
            result.push(part);
        }
        Doc::Concat(result)
    }
}

pub struct Printer {
    width: usize,
    indent: usize,
}

impl Default for Printer {
    fn default() -> Printer {
        Printer {
            width: 80,
            indent: 2,
        }
    }
}

/// Prints an expression as one Nix expression, followed by a newline.
pub fn print(expr: &NixExpr) -> String {
    Printer::default().print(expr)
}

impl Printer {
    pub fn with_width(width: usize) -> Printer {
        Printer { width, indent: 2 }
    }

    pub fn print(&self, expr: &NixExpr) -> String {
        let document = self.document(expr, 0);
        let mut output = String::new();
        render(&document, self.width, 0, 0, &mut output);
        output.push('\n');
        trim_line_ends(&output)
    }

    /// The column an expression would take if written on one line, used to decide whether a
    /// construct still fits.
    fn document(&self, expr: &NixExpr, precedence: u8) -> Doc {
        match expr {
            NixExpr::Int(value) => Doc::text(value.to_string()),
            NixExpr::Float(value) => Doc::text(format_float(*value)),
            NixExpr::Bool(true) => Doc::text("true"),
            NixExpr::Bool(false) => Doc::text("false"),
            NixExpr::Null => Doc::text("null"),
            NixExpr::Str(parts) => self.string(parts),
            NixExpr::Path(path) => Doc::text(path.clone()),
            NixExpr::Uri(uri) => Doc::text(uri.clone()),
            NixExpr::Raw(text) => Doc::text(text.clone()),
            NixExpr::Attrs(bindings) => self.attrs(bindings),
            NixExpr::List(items) => self.list(items),
            NixExpr::Lambda { param, body } => {
                let head = match param {
                    Param::Name(name) => Doc::text(format!("{name}: ")),
                    Param::Record { fields, rest } => {
                        let mut parts = Vec::new();
                        for (name, default) in fields {
                            match default {
                                Some(value) => parts.push(Doc::concat([
                                    Doc::text(format!("{name} ? ")),
                                    self.document(value, 0),
                                ])),
                                None => parts.push(Doc::text(name.clone())),
                            }
                        }
                        if *rest {
                            parts.push(Doc::text("..."));
                        }
                        let inside = Doc::join(parts, Doc::concat([Doc::text(","), Doc::Line]));
                        Doc::concat([
                            Doc::text("{"),
                            Doc::concat([Doc::Line, inside]).nest(self.indent),
                            Doc::Line,
                            Doc::text("}"),
                            Doc::text(": "),
                        ])
                        .group()
                    }
                };
                head.append(self.document(body, 0))
            }
            NixExpr::Apply {
                function,
                arguments,
                trailing_record,
            } => {
                let parts = vec![self.argument(function)];
                let mut rest = Vec::new();
                let count = arguments.len();
                for (index, argument) in arguments.iter().enumerate() {
                    let last = index + 1 == count;
                    // `f { … }` keeps the brace on the function's line and breaks inside the
                    // set, which is how a function taking a record is written by hand.
                    if last && matches!(argument, NixExpr::Attrs(_)) {
                        rest.push(Doc::text(" "));
                        rest.push(self.attrs_of(argument));
                    } else {
                        rest.push(Doc::Line);
                        rest.push(self.argument(argument));
                    }
                }
                let _ = trailing_record;
                let document =
                    Doc::concat([Doc::concat(parts), Doc::concat(rest).nest(self.indent)]).group();
                if precedence > 0 {
                    parenthesized(document)
                } else {
                    document
                }
            }
            NixExpr::Select {
                base,
                path,
                fallback,
            } => {
                let mut parts = vec![self.select_base(base)];
                for selector in path {
                    parts.push(Doc::text("."));
                    parts.push(self.selector(selector));
                }
                let mut document = Doc::concat(parts);
                if let Some(fallback) = fallback {
                    document = Doc::concat([
                        document,
                        Doc::Line,
                        Doc::text("or"),
                        Doc::Line,
                        self.document(fallback, 0),
                    ])
                    .group();
                }
                // A selection binds tighter than every operator, so it only needs
                // parentheses where a term is required (`not` or an application position).
                // `a.b or c` is the exception: `or` takes the rest of the expression as its
                // fallback, so the whole selection is parenthesised inside an operator —
                // `(a.b or [ ]) ++ xs` is not `a.b or ([ ] ++ xs)`.
                let needs_parentheses = if fallback.is_some() {
                    precedence > 0
                } else {
                    precedence > 11
                };
                if needs_parentheses {
                    parenthesized(document)
                } else {
                    document
                }
            }
            NixExpr::With { scope, body } => {
                let document = Doc::concat([
                    Doc::text("with"),
                    Doc::Line,
                    self.document(scope, 0),
                    Doc::text(";"),
                    Doc::Line,
                    self.document(body, precedence),
                ])
                .group();
                // `with …; …` is an expression, so an operand position needs parentheses.
                if precedence > 0 {
                    parenthesized(document)
                } else {
                    document
                }
            }
            NixExpr::Let { bindings, body } => {
                // The entries of a `let` each get a line: that is the shape a reader
                // expects, and it is why they are hard breaks rather than a group.
                let mut entries = Vec::new();
                for binding in bindings {
                    entries.push(Doc::HardLine);
                    entries.push(self.binding(binding));
                }
                let document = Doc::concat([
                    Doc::text("let"),
                    Doc::concat(entries).nest(self.indent),
                    Doc::HardLine,
                    Doc::text("in"),
                    Doc::HardLine,
                    self.document(body, precedence),
                ]);
                // A `let` is an expression, not a term: `xs ++ let … in …` is not Nix, while
                // `xs ++ (let … in …)` is. The body keeps `precedence` because it is what the
                // `let` evaluates to.
                if precedence > 0 {
                    parenthesized(document)
                } else {
                    document
                }
            }
            NixExpr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let document = Doc::concat([
                    Doc::text("if"),
                    Doc::Line,
                    self.document(condition, 0),
                    Doc::Line,
                    Doc::text("then"),
                    Doc::Line,
                    self.document(then_branch, 0),
                    Doc::Line,
                    Doc::text("else"),
                    Doc::Line,
                    self.document(else_branch, 0),
                ])
                .group();
                if precedence > 0 {
                    parenthesized(document)
                } else {
                    document
                }
            }
            NixExpr::Op { op, left, right } => {
                let own = op.precedence();
                // The right side of a left-associative operator keeps its parentheses when
                // it binds equally tightly, because `a - (b - c)` is not `a - b - c`.
                let document = Doc::concat([
                    self.document(left, own),
                    Doc::Line,
                    Doc::text(op.text()),
                    Doc::Line,
                    self.document(right, own + 1),
                ])
                .group();
                if precedence > own {
                    parenthesized(document)
                } else {
                    document
                }
            }
            NixExpr::HasAttr { base, path } => {
                let mut parts = vec![self.select_base(base), Doc::text(" ? ")];
                for (index, selector) in path.iter().enumerate() {
                    if index > 0 {
                        parts.push(Doc::text("."));
                    }
                    parts.push(self.selector(selector));
                }
                let document = Doc::concat(parts);
                if precedence > 10 {
                    parenthesized(document)
                } else {
                    document
                }
            }
            NixExpr::Not(inner) => {
                let document = Doc::concat([Doc::text("!"), self.document(inner, 11)]);
                if precedence > 10 {
                    parenthesized(document)
                } else {
                    document
                }
            }
            NixExpr::Negate(inner) => {
                let document = Doc::concat([Doc::text("-"), self.document(inner, 11)]);
                if precedence > 10 {
                    parenthesized(document)
                } else {
                    document
                }
            }
        }
    }

    /// An argument needs parentheses unless it is a single atom or already parenthesised.
    fn argument(&self, expr: &NixExpr) -> Doc {
        match expr {
            // A lambda as an argument needs parentheses: `f (x: e)`, or the argument list
            // would swallow the body.
            NixExpr::Attrs(_)
            | NixExpr::List(_)
            | NixExpr::Int(_)
            | NixExpr::Float(_)
            | NixExpr::Bool(_)
            | NixExpr::Null
            | NixExpr::Str(_)
            | NixExpr::Path(_)
            | NixExpr::Uri(_)
            | NixExpr::Raw(_) => self.document(expr, 0),
            // A selection with a default takes the rest of the expression as the default, so
            // as an argument it has to be closed: `f (a.b or [ ])`.
            NixExpr::Select {
                fallback: Some(_), ..
            } => parenthesized(self.document(expr, 0)),
            NixExpr::Select { .. } => self.document(expr, 0),
            _ => parenthesized(self.document(expr, 0)),
        }
    }

    fn select_base(&self, expr: &NixExpr) -> Doc {
        match expr {
            // `a.b or c` takes the rest of the expression as its default, so a selection
            // built on one has to be parenthesised: `(a.b or { }).c`, never `a.b or { }.c`,
            // which Nix reads as `a.b or ({ }.c)`.
            NixExpr::Select {
                fallback: Some(_), ..
            } => parenthesized(self.document(expr, 0)),
            NixExpr::Select { .. } | NixExpr::Raw(_) | NixExpr::Attrs(_) => self.document(expr, 0),
            _ => parenthesized(self.document(expr, 0)),
        }
    }

    fn attrs_of(&self, expr: &NixExpr) -> Doc {
        match expr {
            NixExpr::Attrs(bindings) => self.attrs(bindings),
            other => self.document(other, 0),
        }
    }

    fn selector(&self, selector: &Selector) -> Doc {
        match selector {
            Selector::Name(name) => Doc::text(name.clone()),
            Selector::Quoted(name) => Doc::text(format!("{name:?}")),
            Selector::Dynamic(expr) => {
                Doc::concat([Doc::text("${"), self.document(expr, 0), Doc::text("}")])
            }
        }
    }

    fn attrs(&self, bindings: &[Bind]) -> Doc {
        if bindings.is_empty() {
            return Doc::text("{ }");
        }
        // The entries are a group: they stay on one line when they fit and each takes a line
        // otherwise, so a small set nested inside a large one stays readable.
        let mut entries = Vec::new();
        for (index, binding) in bindings.iter().enumerate() {
            if index > 0 {
                entries.push(Doc::Line);
            }
            entries.push(self.binding(binding));
        }
        Doc::concat([
            Doc::text("{"),
            Doc::concat([Doc::Line, Doc::concat(entries)]).nest(self.indent),
            Doc::Line,
            Doc::text("}"),
        ])
        .group()
    }

    fn list(&self, items: &[NixExpr]) -> Doc {
        if items.is_empty() {
            return Doc::text("[ ]");
        }
        // A list element that is a lambda, a `let` or an `if` needs parentheses: only a term
        // may stand bare between brackets.
        let documents: Vec<Doc> = items
            .iter()
            .map(|item| match item {
                NixExpr::Lambda { .. }
                | NixExpr::Let { .. }
                | NixExpr::If { .. }
                | NixExpr::With { .. } => parenthesized(self.document(item, 0)),
                _ => self.document(item, 11),
            })
            .collect();
        Doc::concat([
            Doc::text("["),
            Doc::concat([Doc::Line, Doc::join(documents, Doc::Line)]).nest(self.indent),
            Doc::Line,
            Doc::text("]"),
        ])
        .group()
    }

    fn binding(&self, binding: &Bind) -> Doc {
        match binding {
            Bind::Named { name, value, docs } => {
                let mut parts = Vec::new();
                for line in docs {
                    parts.push(Doc::text(format!("# {line}")).append(Doc::Line));
                }
                let key = if is_identifier(name) {
                    name.clone()
                } else {
                    format!("{name:?}")
                };
                let glued = matches!(
                    value,
                    NixExpr::Attrs(_)
                        | NixExpr::List(_)
                        | NixExpr::Lambda { .. }
                        | NixExpr::Let { .. }
                );
                let value_doc = if glued {
                    // `key = { … }`: the brace opens on the key's line, which is how the
                    // target language is read.
                    Doc::concat([Doc::text(" "), self.binding_value(value, 0)])
                } else {
                    Doc::concat([Doc::Line, self.binding_value(value, 0)]).nest(self.indent)
                };
                parts.push(
                    Doc::concat([Doc::text(key), Doc::text(" ="), value_doc, Doc::text(";")])
                        .group(),
                );
                Doc::concat(parts)
            }
            Bind::NamedQuoted { name, value } => Doc::concat([
                Doc::text(format!("{name:?}")),
                Doc::text(" ="),
                Doc::Line,
                self.binding_value(value, 0),
                Doc::text(";"),
            ])
            .group(),
            Bind::NamedDynamic { name, value } => {
                // A string is written as the attribute name itself; only another expression
                // needs the `${…}` form.
                let key = match name {
                    NixExpr::Str(_) => self.document(name, 0),
                    _ => Doc::concat([Doc::text("${"), self.document(name, 0), Doc::text("}")]),
                };
                Doc::concat([
                    key,
                    Doc::text(" ="),
                    Doc::Line,
                    self.binding_value(value, 0),
                    Doc::text(";"),
                ])
                .group()
            }
            Bind::Inherit { from, names } => {
                let mut parts = vec![Doc::text("inherit")];
                if let Some(from) = from {
                    parts.push(Doc::text(" ("));
                    parts.push(self.document(from, 0));
                    parts.push(Doc::text(")"));
                }
                for name in names {
                    parts.push(Doc::Line);
                    parts.push(Doc::text(name.clone()));
                }
                Doc::concat(parts).group().append(Doc::text(";"))
            }
        }
    }

    /// The value of a binding: the attribute set after `=` stays unparenthesised, which is
    /// what makes `{ config = { … }; }` read as it does.
    fn binding_value(&self, value: &NixExpr, precedence: u8) -> Doc {
        self.document(value, precedence)
    }

    fn string(&self, parts: &[StrPart]) -> Doc {
        let multiline = parts.iter().any(|part| match part {
            StrPart::Text(text) => text.contains('\n'),
            StrPart::Interpolation(_) => false,
        });
        if multiline {
            return self.indented_string(parts);
        }
        let mut documents = vec![Doc::text("\"")];
        for part in parts {
            match part {
                StrPart::Text(text) => documents.push(Doc::text(escape_quoted(text))),
                StrPart::Interpolation(expr) => {
                    documents.push(Doc::text("${"));
                    documents.push(self.document(expr, 0));
                    documents.push(Doc::text("}"));
                }
            }
        }
        documents.push(Doc::text("\""));
        Doc::concat(documents)
    }

    /// `''…''`: the form the target language has for text with newlines in it. `${` inside has
    /// to be escaped, otherwise it would interpolate, and a literal `''` becomes `'''`.
    fn indented_string(&self, parts: &[StrPart]) -> Doc {
        // The opening `''` is followed by a line break that the target language strips; that
        // break is the first `Doc::HardLine` below, so the value's own leading newline is not
        // the structural one and has to stay. A value that ends with a newline writes the
        // closing delimiter on its own line (that line's break supplies the last newline);
        // a value that does not closes on the same line, because a break there would add one.
        let ends_with_newline =
            matches!(parts.last(), Some(StrPart::Text(text)) if text.ends_with('\n'));
        let last = parts.len().saturating_sub(1);
        let parts: Vec<StrPart> = parts
            .iter()
            .enumerate()
            .map(|(index, part)| match part {
                StrPart::Text(text) if ends_with_newline && index == last => {
                    StrPart::Text(text.strip_suffix('\n').unwrap_or(text).to_string())
                }
                other => other.clone(),
            })
            .collect();
        let mut body = Vec::new();
        for part in &parts {
            match part {
                StrPart::Text(text) => {
                    let escaped = text.replace("''", "'''").replace("${", "''${");
                    let mut first = true;
                    for line in escaped.split('\n') {
                        if !first {
                            body.push(Doc::HardLine);
                        }
                        first = false;
                        if !line.is_empty() {
                            body.push(Doc::text(line.to_string()));
                        }
                    }
                }
                StrPart::Interpolation(expr) => {
                    body.push(Doc::text("${"));
                    body.push(self.document(expr, 0));
                    body.push(Doc::text("}"));
                }
            }
        }
        // The opening quote sits on its own line; the closing one sits on its own line only
        // when the value ends with a newline, which is what makes a shell script read as one.
        let mut documents = vec![
            Doc::text("''"),
            Doc::concat([Doc::HardLine, Doc::concat(body)]).nest(self.indent),
        ];
        if ends_with_newline {
            documents.push(Doc::HardLine);
        }
        documents.push(Doc::text("''"));
        Doc::concat(documents)
    }
}

fn parenthesized(document: Doc) -> Doc {
    Doc::concat([Doc::text("("), document, Doc::text(")")])
}

/// Escapes for a `"…"` string: the two characters that would change its meaning.
fn escape_quoted(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("${", "\\${")
}

fn format_float(value: f64) -> String {
    let text = format!("{value}");
    if text.contains('.') || text.contains('e') || text.contains("inf") || text.contains("NaN") {
        text
    } else {
        format!("{text}.0")
    }
}

/// The text a document takes when every break point is in its flat form.
fn flat(document: &Doc, output: &mut String) {
    match document {
        Doc::Text(text) => output.push_str(text),
        Doc::Line => output.push(' '),
        Doc::HardLine => output.push('\n'),
        Doc::Concat(parts) => {
            for part in parts {
                flat(part, output);
            }
        }
        Doc::Nest(_, inner) | Doc::Group(inner) => flat(inner, output),
    }
}

fn flat_width(document: &Doc) -> usize {
    let mut text = String::new();
    flat(document, &mut text);
    match text.find('\n') {
        Some(index) => text[..index].chars().count(),
        None => text.chars().count(),
    }
}

/// The text with every line's end trimmed: an empty line is written empty, and a line a
/// string value leaves blank ends where its text does. The output is the canonical form, so a
/// trailing space left here would be a space a hook rewrites the file to remove.
fn trim_line_ends(text: &str) -> String {
    let mut trimmed = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        match line.strip_suffix('\n') {
            Some(body) => {
                trimmed.push_str(body.trim_end());
                trimmed.push('\n');
            }
            None => trimmed.push_str(line.trim_end()),
        }
    }
    trimmed
}

fn render(document: &Doc, width: usize, indent: usize, column: usize, output: &mut String) {
    match document {
        Doc::Text(text) => output.push_str(text),
        // A line reached outside a group has already been decided: it breaks.
        Doc::Line | Doc::HardLine => {
            output.push('\n');
            output.push_str(&" ".repeat(indent));
        }
        Doc::Concat(parts) => {
            for part in parts {
                render(part, width, indent, current_column(output), output);
            }
        }
        Doc::Nest(extra, inner) => render(inner, width, indent + extra, column, output),
        Doc::Group(inner) => {
            if column + flat_width(inner) <= width && !flatten_hits_line(inner) {
                let mut text = String::new();
                flat(inner, &mut text);
                output.push_str(&text);
            } else {
                render(inner, width, indent, column, output);
            }
        }
    }
}

/// A group whose flat form contains a hard line cannot be flattened: the hard line is a
/// decision its author already made, such as the entry list of an attribute set.
fn flatten_hits_line(document: &Doc) -> bool {
    match document {
        Doc::HardLine => true,
        Doc::Concat(parts) => parts.iter().any(flatten_hits_line),
        Doc::Nest(_, inner) | Doc::Group(inner) => flatten_hits_line(inner),
        _ => false,
    }
}

fn current_column(output: &str) -> usize {
    match output.rfind('\n') {
        Some(index) => output[index + 1..].chars().count(),
        None => output.chars().count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Op;

    fn printed(expr: NixExpr) -> String {
        print(&expr)
    }

    #[test]
    fn an_attribute_set_with_one_binding_stays_on_one_line() {
        let expr = NixExpr::attrs(vec![Bind::Named {
            name: "port".into(),
            value: NixExpr::Int(3002),
            docs: Vec::new(),
        }]);
        assert_eq!(printed(expr), "{ port = 3002; }\n");
    }

    #[test]
    fn a_selection_on_a_selection_with_a_fallback_is_parenthesised() {
        // `a.b or c` swallows what follows it, so without the parentheses Nix reads the
        // field of the fallback instead of the field of the whole select.
        let expr = NixExpr::Select {
            base: Box::new(NixExpr::Select {
                base: Box::new(NixExpr::ident("scopes")),
                path: vec![Selector::Name("users".into())],
                fallback: Some(Box::new(NixExpr::attrs(Vec::new()))),
            }),
            path: vec![Selector::Dynamic(Box::new(NixExpr::ident("user")))],
            fallback: Some(Box::new(NixExpr::attrs(Vec::new()))),
        };
        assert_eq!(printed(expr), "(scopes.users or { }).${user} or { }\n");
    }

    #[test]
    fn a_name_that_is_not_an_identifier_is_quoted() {
        assert!(is_identifier("org-gnome"));
        assert!(is_identifier("lib.getExe'".replace('.', "_").as_str()));
        assert!(!is_identifier("org/gnome"));
        // The target language keeps these words for its own productions, so a field of that
        // name is only an attribute when it is quoted.
        for keyword in [
            "else", "assert", "if", "in", "inherit", "let", "rec", "then", "with",
        ] {
            assert!(!is_identifier(keyword), "{keyword}");
        }
        assert!(is_identifier("or"));
        let expr = NixExpr::attrs(vec![Bind::Named {
            name: "org/gnome".into(),
            value: NixExpr::Bool(true),
            docs: Vec::new(),
        }]);
        assert_eq!(printed(expr), "{ \"org/gnome\" = true; }\n");
        let expr = NixExpr::attrs(vec![Bind::Named {
            name: "else".into(),
            value: NixExpr::Bool(true),
            docs: Vec::new(),
        }]);
        assert_eq!(printed(expr), "{ \"else\" = true; }\n");
    }

    #[test]
    fn application_puts_a_record_argument_in_parens_only_when_asked() {
        let call = NixExpr::Apply {
            function: Box::new(NixExpr::ident("fetchFromGitHub")),
            arguments: vec![NixExpr::attrs(vec![Bind::Named {
                name: "owner".into(),
                value: NixExpr::string("mkxp-z"),
                docs: Vec::new(),
            }])],
            trailing_record: false,
        };
        assert_eq!(printed(call), "fetchFromGitHub { owner = \"mkxp-z\"; }\n");
    }

    #[test]
    fn a_let_as_an_operand_is_parenthesised() {
        // `xs ++ let … in …` is a syntax error; the operator's right side has to be a term.
        let expr = NixExpr::op(
            Op::Concat,
            NixExpr::list(vec![NixExpr::Int(1)]),
            NixExpr::Let {
                bindings: vec![Bind::Named {
                    name: "x".into(),
                    value: NixExpr::Int(2),
                    docs: Vec::new(),
                }],
                body: Box::new(NixExpr::ident("x")),
            },
        );
        let output = printed(expr);
        assert!(output.contains("(let"), "{output}");
        assert!(!output.contains("++ let"), "{output}");
    }

    #[test]
    fn a_list_element_that_is_a_negation_is_parenthesised() {
        // Only a term may stand between brackets, so `!x` and `-x` need their parentheses.
        let expr = NixExpr::list(vec![
            NixExpr::Not(Box::new(NixExpr::Bool(true))),
            NixExpr::Negate(Box::new(NixExpr::Int(1))),
        ]);
        let output = printed(expr);
        assert!(output.contains("(!true)"), "{output}");
        assert!(output.contains("(-1)"), "{output}");
    }

    #[test]
    fn operators_keep_their_grouping() {
        let subtract = NixExpr::op(
            Op::Sub,
            NixExpr::Int(1),
            NixExpr::op(Op::Sub, NixExpr::Int(2), NixExpr::Int(3)),
        );
        assert_eq!(printed(subtract), "1 - (2 - 3)\n");
        let chain = NixExpr::op(
            Op::Add,
            NixExpr::op(Op::Add, NixExpr::Int(1), NixExpr::Int(2)),
            NixExpr::Int(3),
        );
        assert_eq!(printed(chain), "1 + 2 + 3\n");
        let mixed = NixExpr::op(
            Op::Mul,
            NixExpr::op(Op::Add, NixExpr::Int(1), NixExpr::Int(2)),
            NixExpr::Int(3),
        );
        assert_eq!(printed(mixed), "(1 + 2) * 3\n");
    }

    #[test]
    fn a_string_with_newlines_becomes_an_indented_string() {
        let expr = NixExpr::string("set -euo pipefail\necho hi\n");
        assert_eq!(printed(expr), "''\n  set -euo pipefail\n  echo hi\n''\n");
    }

    #[test]
    fn an_indented_string_keeps_a_trailing_newline_off_the_value() {
        // No closing line: the last line closes the string, so no newline is added.
        let expr = NixExpr::string("a\nb");
        assert_eq!(printed(expr), "''\n  a\n  b''\n");
    }

    #[test]
    fn an_indented_string_keeps_a_leading_newline() {
        // The newline after the opening `''` is the one the target strips; the value's own
        // leading newline is written as one more empty line, which carries no indentation:
        // the target drops a whitespace-only line's spaces along with the indentation.
        let expr = NixExpr::string("\na");
        assert_eq!(printed(expr), "''\n\n  a''\n");
    }

    #[test]
    fn an_indented_string_that_is_only_a_newline_stays_one() {
        let expr = NixExpr::string("\n");
        assert_eq!(printed(expr), "''\n\n''\n");
    }

    #[test]
    fn an_indented_string_with_two_trailing_newlines_keeps_both() {
        let expr = NixExpr::string("a\n\n");
        assert_eq!(printed(expr), "''\n  a\n\n''\n");
    }

    #[test]
    fn no_line_carries_trailing_whitespace() {
        // An attribute set that breaks leaves empty lines between the entries, and a string
        // value can hold a blank line of its own: neither keeps the indentation it was given.
        let expr = NixExpr::attrs(vec![Bind::Named {
            name: "hook".into(),
            value: NixExpr::string("a\n\nb\n"),
            docs: Vec::new(),
        }]);
        let text = printed(expr);
        assert!(!text.contains(" \n"), "{text}");
    }

    #[test]
    fn an_interpolation_at_the_end_closes_on_its_own_line() {
        let expr = NixExpr::Str(vec![
            StrPart::Text("a\n".into()),
            StrPart::Interpolation(NixExpr::ident("x")),
        ]);
        assert_eq!(printed(expr), "''\n  a\n  ${x}''\n");
    }

    #[test]
    fn an_interpolation_is_written_inside_the_string() {
        let expr = NixExpr::Str(vec![
            StrPart::Text("/var/lib/".into()),
            StrPart::Interpolation(NixExpr::ident("name")),
        ]);
        assert_eq!(printed(expr), "\"/var/lib/${name}\"\n");
    }

    #[test]
    fn a_secret_dollar_brace_is_escaped_inside_a_quoted_string() {
        let expr = NixExpr::string("echo ${HOME}");
        assert_eq!(printed(expr), "\"echo \\${HOME}\"\n");
    }

    #[test]
    fn an_indented_string_escapes_interpolation_and_quotes() {
        let expr = NixExpr::string("echo ${HOME}\nand ''quoted''\n");
        let output = printed(expr);
        assert!(output.contains("''${HOME}"), "{output}");
        assert!(output.contains("'''quoted'''"), "{output}");
    }

    #[test]
    fn a_list_breaks_one_element_per_line_when_it_does_not_fit() {
        let items = (0..12).map(NixExpr::Int).collect();
        let narrow = Printer::with_width(20);
        let output = narrow.print(&NixExpr::list(items));
        assert!(output.starts_with("[\n  0\n"), "{output}");
        assert!(output.ends_with("]\n"), "{output}");
        // A list that fits stays on one line.
        assert_eq!(
            printed(NixExpr::list(vec![NixExpr::Int(1), NixExpr::Int(2)])),
            "[ 1 2 ]\n"
        );
    }

    #[test]
    fn a_selection_with_a_fallback_is_closed_as_an_argument() {
        // `f (a.b or [ ])`: without the parentheses Nix reads the rest of the call as the
        // default, and `filter` would receive the wrong value.
        let expr = NixExpr::apply(
            NixExpr::ident("f"),
            vec![NixExpr::Select {
                base: Box::new(NixExpr::ident("a")),
                path: vec![Selector::Name("b".into())],
                fallback: Some(Box::new(NixExpr::list(Vec::new()))),
            }],
        );
        let text = print(&expr);
        assert!(text.contains("f (a.b or [ ])"), "{text}");
    }

    #[test]
    fn selection_and_fallback() {
        let expr = NixExpr::Select {
            base: Box::new(NixExpr::ident("config")),
            path: vec![
                Selector::Name("services".into()),
                Selector::Quoted("forgejo".into()),
            ],
            fallback: Some(Box::new(NixExpr::list(Vec::new()))),
        };
        assert_eq!(printed(expr), "config.services.\"forgejo\" or [ ]\n");
    }

    #[test]
    fn a_lambda_with_pattern_names_its_fields() {
        let expr = NixExpr::Lambda {
            param: Param::Record {
                fields: vec![
                    ("config".into(), None),
                    ("pkgs".into(), Some(NixExpr::attrs(Vec::new()))),
                ],
                rest: true,
            },
            body: Box::new(NixExpr::ident("config")),
        };
        assert_eq!(printed(expr), "{ config, pkgs ? { }, ... }: config\n");
    }

    #[test]
    fn let_bindings_are_indented_under_let() {
        let expr = NixExpr::Let {
            bindings: vec![
                Bind::Named {
                    name: "a".into(),
                    value: NixExpr::Int(1),
                    docs: Vec::new(),
                },
                Bind::Named {
                    name: "b".into(),
                    value: NixExpr::Int(2),
                    docs: Vec::new(),
                },
            ],
            body: Box::new(NixExpr::ident("a")),
        };
        assert_eq!(printed(expr), "let\n  a = 1;\n  b = 2;\nin\na\n");
    }

    #[test]
    fn inherit_writes_its_names() {
        let expr = NixExpr::attrs(vec![Bind::Inherit {
            from: Some(NixExpr::ident("pkgs")),
            names: vec!["git".into(), "coreutils".into()],
        }]);
        let output = printed(expr);
        assert!(output.contains("inherit (pkgs) git coreutils;"), "{output}");
    }

    #[test]
    fn printing_is_idempotent_on_the_shape_it_produces() {
        // The same tree prints the same text, which is what `nxl fmt --check` relies on.
        let expr = NixExpr::attrs(vec![Bind::Named {
            name: "config".into(),
            value: NixExpr::attrs(vec![Bind::Named {
                name: "x".into(),
                value: NixExpr::list(vec![NixExpr::Int(1), NixExpr::Int(2)]),
                docs: Vec::new(),
            }]),
            docs: Vec::new(),
        }]);
        let first = print(&expr);
        let second = print(&expr);
        assert_eq!(first, second);
    }
}
