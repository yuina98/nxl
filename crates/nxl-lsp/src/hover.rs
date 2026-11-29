//! What a position says about its type.
//!
//! Elaboration records a type and a span on every node it produces, so a hover is a walk for
//! the innermost node covering the offset. Nothing is inferred here: a node that the check
//! could not type shows up as `Error`, which is also what a range inside a broken file gets.

use std::path::Path;

use nxl_diagnostics::Span;
use nxl_elab::core::{DeclaredOption, ExprKind};
use nxl_elab::{CoreBuild, CoreModule, CorePackage, Statement, TopItem, TypedExpr};

/// The markdown shown at an offset, or nothing when no typed node covers it.
pub fn at(compiled: &nxl_driver::Compiled, path: &Path, offset: u32) -> Option<String> {
    let mut finder = Finder::new(path, offset);
    for item in &compiled.items {
        finder.item(item);
    }
    // A flake declaration is not a top-level item, so its exports are held apart by the
    // compile: without this walk, nothing inside `flake { … }` would answer.
    for value in &compiled.flake_values {
        finder.expression(value);
    }
    finder.best.map(|(_, text)| text)
}

/// The expressions written inside a string's `${…}`, which the token stream cannot show: the
/// lexer hands the parser one string atom. The elaborator built an expression for each hole
/// and moved its spans onto the literal, so a reference scan can be told about them here.
pub fn holes(compiled: &nxl_driver::Compiled) -> Vec<Span> {
    // Nothing covers an offset past every node, so the walk collects without answering.
    let mut finder = Finder::new(Path::new(""), u32::MAX);
    for item in &compiled.items {
        finder.item(item);
    }
    for value in &compiled.flake_values {
        finder.expression(value);
    }
    finder.holes
}

struct Finder<'a> {
    path: &'a Path,
    offset: u32,
    /// The tightest node found so far: the length of its span, and what to show for it.
    best: Option<(u32, String)>,
    /// The span of every name written inside a string's `${…}`, which the token stream cannot
    /// show because the lexer hands the parser one atom.
    holes: Vec<Span>,
}

impl<'a> Finder<'a> {
    fn new(path: &'a Path, offset: u32) -> Finder<'a> {
        Finder {
            path,
            offset,
            best: None,
            holes: Vec::new(),
        }
    }

    /// A node competes for the answer only when it is in this file and covers the offset;
    /// the narrowest one wins, so a `let` does not shadow the literal on its right.
    fn offer(&mut self, span: &Span, show: impl FnOnce() -> String) {
        if span.file() != self.path || self.offset < span.start || self.offset > span.end {
            return;
        }
        let length = span.end.saturating_sub(span.start);
        if self.best.as_ref().is_some_and(|(best, _)| *best <= length) {
            return;
        }
        self.best = Some((length, show()));
    }

    fn item(&mut self, item: &TopItem) {
        match item {
            TopItem::Module(module) => self.module(module),
            TopItem::Package(package) => self.package(package),
            // A top-level `let` carries no span of its own; its value has one, and hovering
            // the value answers the same question the name would.
            TopItem::Let { value, .. } | TopItem::Value(value) => self.expression(value),
            TopItem::Interface { .. } | TopItem::Alias => {}
            // An `import` names a file rather than holding an expression of its own.
            TopItem::Import { .. } => {}
        }
    }

    fn module(&mut self, module: &CoreModule) {
        for option in &module.options {
            self.option(option);
        }
        for statement in &module.statements {
            self.statement(statement);
        }
    }

    /// One declared option: the sentence it is, and every expression it carries — its default,
    /// the defaults its type states at each depth, its own assertions, and the arguments of
    /// `@nixType`, `@example` and `@defaultText`.
    fn option(&mut self, option: &DeclaredOption) {
        let path = option.path.join(".");
        self.offer(&option.span, || {
            let mut text = typed(&format!("{path}: "), &option.ty);
            if !option.docs.is_empty() {
                text.push_str("\n\n");
                text.push_str(&option.docs.join("\n"));
            }
            text
        });
        self.walk(|seen| nxl_elab::core::visit_option(option, seen));
    }

    fn package(&mut self, package: &CorePackage) {
        for entry in &package.entries {
            self.build(entry);
        }
    }

    fn build(&mut self, build: &CoreBuild) {
        match build {
            CoreBuild::Section { entries, .. } => {
                for entry in entries {
                    self.walk(|seen| nxl_elab::core::visit(&entry.value, seen));
                }
            }
            CoreBuild::Phase {
                statements, value, ..
            } => {
                for statement in statements {
                    self.statement(statement);
                }
                if let Some(value) = value {
                    self.expression(value);
                }
            }
            CoreBuild::Builder { value, .. } | CoreBuild::Main(value) => {
                self.walk(|seen| nxl_elab::core::visit(value, seen))
            }
            CoreBuild::From {
                statements, value, ..
            } => {
                for statement in statements {
                    self.statement(statement);
                }
                if let Some(value) = value {
                    self.expression(value);
                }
            }
            CoreBuild::Other(statement) => self.statement(statement),
        }
    }

    /// A statement whose own span answers with the sentence a declaration is; the expressions
    /// it holds are the walker's, which reaches every position Core carries.
    fn statement(&mut self, statement: &Statement) {
        self.declaration(statement);
        self.walk(|seen| nxl_elab::core::visit_statement(statement, seen));
    }

    /// The sentence a declaration is, which is what a hover on its own name answers.
    fn declaration(&mut self, statement: &Statement) {
        if let Statement::Let {
            names, ty, span, ..
        } = statement
        {
            self.offer(span, || typed(&format!("{}: ", names.join(", ")), ty));
        }
    }

    /// Everything one expression holds, walked with the compiler's own traversal: a field
    /// added to `ExprKind` answers here without a second walker to keep in step. What a node
    /// covers is offered as it is met; the innermost offering wins.
    fn expression(&mut self, expression: &TypedExpr) {
        self.walk(|seen| nxl_elab::core::visit(expression, seen));
    }

    /// One traversal of Core, with the offer each node carries.
    fn walk(&mut self, visit: impl FnOnce(&mut dyn FnMut(&TypedExpr) -> bool) -> bool) {
        let found = visit(&mut |node: &TypedExpr| -> bool {
            self.offer(&node.span, || typed("", &node.ty));
            // A block's `let`s are declarations rather than expressions, so the sentence a
            // reader gets on the name is offered from the block that holds them.
            if let ExprKind::Block { body } = &node.kind {
                for statement in &body.statements {
                    self.declaration(statement);
                }
            }
            // A string's holes are expressions the lexer never tokenised: the elab moved each
            // one's span onto the literal, which is where a name written there is read.
            if let ExprKind::Str(parts) = &node.kind {
                for part in parts {
                    if let Some(value) = &part.value {
                        self.names(value);
                    }
                }
            }
            false
        });
        debug_assert!(!found, "nothing here asks the walk to stop");
    }

    /// The names inside one hole, which a reference scan answers from.
    fn names(&mut self, expression: &TypedExpr) {
        nxl_elab::core::visit(expression, &mut |node: &TypedExpr| -> bool {
            if matches!(
                node.kind,
                ExprKind::Local { .. }
                    | ExprKind::Ambient(_)
                    | ExprKind::Option(_)
                    | ExprKind::FromScope { .. }
            ) {
                self.holes.push(node.span.clone());
            }
            false
        });
    }
}

/// A type in a code block, which is the whole answer for an expression and the second half of
/// a declaration's.
fn typed(prefix: &str, ty: &nxl_core::Type) -> String {
    format!("```nxl\n{prefix}{ty}\n```")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn compiled(path: &Path, text: &str) -> nxl_driver::Compiled {
        nxl_driver::compile_text(path, text, None, &nxl_elab::NoFiles)
    }

    #[test]
    fn an_expression_answers_with_its_type() {
        let path = PathBuf::from("/tmp/hover-expression.nxl");
        let compiled = compiled(&path, "1 + 2\n");
        assert_eq!(
            at(&compiled, &path, 0),
            Some("```nxl\nInt\n```".to_string())
        );
    }

    #[test]
    fn the_innermost_expression_wins() {
        let path = PathBuf::from("/tmp/hover-inner.nxl");
        let compiled = compiled(&path, "let a = \"text\"\n");
        // Offset 8 is the literal, offset 0 is the statement that contains it.
        assert_eq!(
            at(&compiled, &path, 8),
            Some("```nxl\nStr\n```".to_string())
        );
    }

    #[test]
    fn a_configuration_body_answers_from_the_piece_it_is_on() {
        // The shape `lib/values.nxl` has: a file that is a value, whose `host(…) { … }` body
        // is a configuration. Before the body was walked, nothing in it answered.
        let path = PathBuf::from("/tmp/hover-host.nxl");
        let text =
            "({ cfg }) => host(\"x86_64-linux\") {\n  emit networking.hostName = cfg.name\n}\n";
        let compiled = compiled(&path, text);
        let offset = text.find("cfg.name").expect("the value") as u32;
        let answer = at(&compiled, &path, offset).expect("a type for the field");
        assert!(answer.starts_with("```nxl"));
    }

    #[test]
    fn a_name_inside_a_hole_is_answered_where_it_is_written() {
        // The hole's source is parsed on its own; the elaborator moves its spans onto the
        // literal, so the offset an editor sends lands on the node it points at.
        let path = PathBuf::from("/tmp/hover-hole.nxl");
        let text = "let x = 1\nlet a = \"\"\"\n${x}\n\"\"\"\n";
        let compiled = compiled(&path, text);
        let offset = text.find("${x}").expect("the hole") as u32 + 2;
        assert_eq!(
            at(&compiled, &path, offset),
            Some("```nxl\nInt\n```".to_string())
        );
    }

    #[test]
    fn an_annotation_answers_with_what_its_argument_is() {
        // `@defaultText(…)` and `@example(…)` are expressions the option carries beside its
        // type, so hovering the argument answers like any other value.
        let path = PathBuf::from("/tmp/hover-annotation.nxl");
        let text =
            "module(config, lib) {\n  options {\n    @example(8080)\n    port: Int = 1\n  }\n}\n";
        let compiled = compiled(&path, text);
        let offset = text.find("8080").expect("the example") as u32;
        assert_eq!(
            at(&compiled, &path, offset),
            Some("```nxl\nInt\n```".to_string())
        );
    }

    #[test]
    fn an_option_assertion_answers_with_its_own_text() {
        let path = PathBuf::from("/tmp/hover-assertion.nxl");
        let text = "module(config, lib) {\n  options {\n    port: Int = 1\n      assert self > 0 else \"positive\"\n  }\n}\n";
        let compiled = compiled(&path, text);
        let offset = text.find("\"positive\"").expect("the message") as u32;
        assert_eq!(
            at(&compiled, &path, offset),
            Some("```nxl\nStr\n```".to_string())
        );
    }

    #[test]
    fn an_assertion_in_a_body_answers_with_its_text() {
        let path = PathBuf::from("/tmp/hover-assert.nxl");
        let text = "module(config, lib) {\n  assert 1 > 2 else \"never\"\n  emit a = 1\n}\n";
        let compiled = compiled(&path, text);
        let offset = text.find("\"never\"").expect("the message") as u32;
        assert_eq!(
            at(&compiled, &path, offset),
            Some("```nxl\nStr\n```".to_string())
        );
    }

    #[test]
    fn a_key_a_dynamic_segment_writes_answers_where_it_is_written() {
        let path = PathBuf::from("/tmp/hover-dynamic.nxl");
        let text =
            "module(config, lib) {\n  let name = \"x\"\n  emit systemd.services.${name} = { }\n}\n";
        let compiled = compiled(&path, text);
        let offset = text.find("name}").expect("the key") as u32;
        assert_eq!(
            at(&compiled, &path, offset),
            Some("```nxl\nStr\n```".to_string())
        );
    }

    #[test]
    fn a_null_literal_answers_with_an_open_optional() {
        // The literal states nothing about what it could hold, so the type is open, and open
        // reads as `?T` rather than as the checker's own variable.
        let path = PathBuf::from("/tmp/hover-null.nxl");
        let compiled = compiled(&path, "let a = null\n");
        assert_eq!(at(&compiled, &path, 8), Some("```nxl\n?T\n```".to_string()));
    }

    #[test]
    fn a_position_in_another_file_answers_nothing() {
        let path = PathBuf::from("/tmp/hover-other.nxl");
        let compiled = compiled(&path, "1\n");
        assert_eq!(at(&compiled, Path::new("/tmp/somewhere-else.nxl"), 0), None);
    }
}
