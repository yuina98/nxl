//! A body's statements and the sections of a package body.

use std::path::{Path, PathBuf};

use crate::ast::*;
use crate::kind::{SyntaxKind, SyntaxKind::*, SyntaxNode};

use super::super::Lowering;
use super::super::documentation;
use super::super::element_text;
use super::super::expr::is_expr;
use super::super::name_token;
use super::super::ty::is_type;

impl Lowering<'_> {
    pub(in crate::lower) fn body(&self, node: &SyntaxNode) -> Vec<ModuleItem> {
        let mut items = Vec::new();
        let mut docs = Docs { lines: Vec::new() };
        let mut attrs = Vec::new();
        for element in node.children_with_tokens() {
            match element.kind() {
                DOC_COMMENT => docs.push(documentation(element_text(&element))),
                ATTRIBUTE => {
                    if let Some(child) = element.into_node() {
                        attrs.push(self.attribute(&child));
                    }
                }
                LINE_COMMENT | BLOCK_COMMENT | WHITESPACE => {}
                kind if is_module_item(kind) => {
                    let Some(child) = element.into_node() else {
                        continue;
                    };
                    let item = self.module_item(&child);
                    let _ = (&docs, &attrs);
                    items.push(item);
                }
                // A header's own children (parameters, a path, generics, the interfaces it
                // implements) are not body items.
                _ => {}
            }
        }
        items
    }

    /// `mount <operand>`: the modules the operand names, as one `imports` list.
    ///
    /// A path is expanded where it stands. A glob takes every `.nxl` file under the
    /// directory, sorted, so the list a module set becomes does not depend on the file
    /// system's order. The literals keep the form they were written in — `@/…` stays
    /// anchored, `./…` stays relative to this file — because that is what the rebasing step
    /// reads. Any other operand is a value that the runtime resolves, so it is one entry of
    /// the list as written.
    fn mount(&self, node: &SyntaxNode) -> ModuleItem {
        if let Some(operand) = node.children().find(|child| is_expr(child.kind())) {
            return ModuleItem::Imports {
                modules: vec![self.expr(&operand)],
                span: self.tight_span(node),
            };
        }
        let item = self.mount_item(node);
        // No operand at all: the parser has already said an expression is missing, so the
        // statement contributes nothing rather than a second complaint about an empty path.
        if item.path.is_empty() {
            return ModuleItem::Imports {
                modules: Vec::new(),
                span: item.span,
            };
        }
        let span = item.span.clone();
        let (anchor, written) = match item.path.strip_prefix("@/") {
            Some(rest) => (true, rest.to_string()),
            None => (false, item.path.clone()),
        };
        let root = if anchor {
            PathBuf::new()
        } else {
            self.source
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default()
        };
        let base = root.join(&written);
        // The literal keeps the spelling the source wrote: a mount is relative to the file
        // that holds it (or to `@/`), not to the path the compiler was given. Deriving it
        // from `base` would repeat the source's directory for every nested file and turn an
        // absolute source into `.//…`.
        let modules: Vec<Expr> = if item.glob {
            let directory = base
                .to_string_lossy()
                .trim_end_matches("/**")
                .trim_end_matches("/*")
                .to_string();
            let spelling = item
                .path
                .trim_end_matches("/**")
                .trim_end_matches("/*")
                .trim_end_matches('/')
                .to_string();
            let mut found = self.listing.files_under(Path::new(&directory));
            found.sort();
            found
                .into_iter()
                .map(|file| {
                    let relative = file.strip_prefix(Path::new(&directory)).unwrap_or(&file);
                    Expr {
                        kind: ExprKind::Path(PathLit {
                            raw: format!("{spelling}/{}", relative.display()),
                        }),
                        span: span.clone(),
                    }
                })
                .collect()
        } else {
            let literal = if base.is_dir() {
                format!("{}/default.nxl", item.path.trim_end_matches('/'))
            } else {
                item.path.clone()
            };
            vec![Expr {
                kind: ExprKind::Path(PathLit { raw: literal }),
                span: span.clone(),
            }]
        };
        ModuleItem::Imports { modules, span }
    }

    fn mount_item(&self, node: &SyntaxNode) -> MountItem {
        let text: String = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .filter(|token| !token.kind().is_trivia() && token.kind() != KW_MOUNT)
            .map(|token| token.text().to_string())
            .collect();
        let glob = text.ends_with("/**") || text.ends_with("/*");
        MountItem {
            path: text,
            glob,
            span: self.tight_span(node),
        }
    }

    pub(in crate::lower) fn module_item(&self, node: &SyntaxNode) -> ModuleItem {
        match node.kind() {
            LET_ITEM => ModuleItem::Let(self.let_item(node)),
            OPTIONS_BLOCK => ModuleItem::Options(self.options(node)),
            IMPORTS_ITEM => ModuleItem::Imports {
                modules: node
                    .children()
                    .filter(|child| is_expr(child.kind()))
                    .map(|child| self.expr(&child))
                    .collect(),
                span: self.tight_span(node),
            },
            MOUNT_ITEM => self.mount(node),
            EMIT_ITEM => ModuleItem::Emit(self.emit(node)),
            USE_ITEM => ModuleItem::Use(self.use_item(node)),
            ASSERT_ITEM => ModuleItem::Assert(self.assert_item(node)),
            IMPORT_DECL => ModuleItem::Import(self.import(node)),
            TYPE_ALIAS => ModuleItem::TypeAlias(self.type_alias(node)),
            SECTION_BLOCK | SECTION_SHORTHAND | PHASE_ITEM | FROM_ITEM | MAIN_ITEM | RUN_ITEM
            | ORDER_ITEM => ModuleItem::Build(self.build_item(node)),
            TOP_FIELD => ModuleItem::Build(self.top_field(node)),
            // `name = expr`: the local `name` takes a new value. Which `let` declared it is
            // decided where the body is walked, because a name is a binding only from the
            // statement that writes it onwards.
            ASSIGN_ITEM => ModuleItem::Assign(AssignItem {
                name: name_token(node).unwrap_or_default(),
                name_span: node
                    .children_with_tokens()
                    .filter_map(|element| element.into_token())
                    .find(|token| token.kind() == NAME)
                    .map(|token| self.token_span(&token))
                    .unwrap_or_else(|| self.tight_span(node)),
                value: node
                    .children()
                    .find(|child| is_expr(child.kind()))
                    .map(|child| self.expr(&child))
                    .unwrap_or(self.error_expr(node)),
                span: self.tight_span(node),
            }),
            EXPR_ITEM => match node.first_child() {
                Some(expr) => ModuleItem::Expr(self.expr(&expr)),
                None => ModuleItem::Error {
                    span: self.tight_span(node),
                },
            },
            _ => ModuleItem::Error {
                span: self.tight_span(node),
            },
        }
    }

    fn options(&self, node: &SyntaxNode) -> OptionsBlock {
        let private = node.children_with_tokens().any(|e| e.kind() == KW_PRIVATE);
        let mut entries = Vec::new();
        let mut docs = Docs { lines: Vec::new() };
        let mut attrs = Vec::new();
        for element in node.children_with_tokens() {
            let kind = element.kind();
            match kind {
                DOC_COMMENT => docs.push(documentation(element_text(&element))),
                ATTRIBUTE => {
                    if let Some(child) = element.into_node() {
                        attrs.push(self.attribute(&child));
                    }
                }
                OPTION_FIELD => {
                    let child = element.into_node().expect("field node");
                    let mut field = self.option_field(&child);
                    field.docs = std::mem::replace(&mut docs, Docs { lines: Vec::new() });
                    // A field's own annotations sit in its node; the block-level list is
                    // empty in practice, and appending keeps both when they are not.
                    field.attrs.extend(std::mem::take(&mut attrs));
                    entries.push(OptionEntry::Field(field));
                }
                OPTION_GROUP => {
                    let child = element.into_node().expect("group node");
                    // A group is a path and not an option, so a comment above it has no
                    // description to become; clearing it keeps it off the field that follows.
                    docs = Docs { lines: Vec::new() };
                    entries.push(self.option_group(&child));
                }
                _ => {}
            }
        }
        OptionsBlock {
            private,
            entries,
            span: self.tight_span(node),
        }
    }

    /// A `{ … }` group's entries: `settings { … }` and the `private options { … }` a block
    /// nests. A group written inside a group is the same shape, so it is read the same way
    /// rather than left out of the entries its parent holds.
    fn option_group(&self, node: &SyntaxNode) -> OptionEntry {
        let path = node
            .children()
            .find(|c| c.kind() == ATTR_PATH)
            .map(|c| self.attr_path(&c))
            .unwrap_or_default();
        let mut entries = Vec::new();
        let mut docs = Docs { lines: Vec::new() };
        for element in node.children_with_tokens() {
            match element.kind() {
                DOC_COMMENT => docs.push(documentation(element_text(&element))),
                OPTION_FIELD => {
                    let child = element.into_node().expect("field node");
                    let mut field = self.option_field(&child);
                    field.docs = std::mem::replace(&mut docs, Docs { lines: Vec::new() });
                    entries.push(OptionEntry::Field(field));
                }
                OPTION_GROUP => {
                    let child = element.into_node().expect("group node");
                    docs = Docs { lines: Vec::new() };
                    entries.push(self.option_group(&child));
                }
                _ => {}
            }
        }
        OptionEntry::Group {
            path,
            entries,
            private: node.children_with_tokens().any(|e| e.kind() == KW_PRIVATE),
            span: self.tight_span(node),
        }
    }

    fn option_field(&self, node: &SyntaxNode) -> OptionField {
        let span = self.tight_span(node);
        let name = name_token(node).unwrap_or_default();
        let ty = node
            .children()
            .find(|child| is_type(child.kind()))
            .map(|child| self.ty(&child))
            .unwrap_or_else(|| self.error_type(node));
        let expressions: Vec<Expr> = node
            .children()
            .filter(|child| is_expr(child.kind()))
            .map(|child| self.expr(&child))
            .collect();
        // `= default` first, then any number of `assert … else …`. A `where` clause is part
        // of the type, which `ty` already read.
        let mut iter = expressions.into_iter();
        let default = iter.next();
        let mut asserts = Vec::new();
        for clause in node.children().filter(|c| c.kind() == ASSERT_CLAUSE) {
            let mut parts = clause.children().filter(|c| is_expr(c.kind()));
            let condition = parts
                .next()
                .map(|c| self.expr(&c))
                .unwrap_or(self.error_expr(&clause));
            let message = parts.next().map(|c| self.expr(&c));
            asserts.push(AssertClause {
                condition,
                message,
                span: self.tight_span(&clause),
            });
        }
        OptionField {
            name,
            ty,
            default,
            asserts,
            docs: Docs { lines: Vec::new() },
            attrs: node
                .children()
                .filter(|child| child.kind() == ATTRIBUTE)
                .map(|child| self.attribute(&child))
                .collect(),
            span,
        }
    }

    fn emit(&self, node: &SyntaxNode) -> EmitItem {
        let span = self.tight_span(node);
        // `@root emit …`: the target is written where it lands, not under the module.
        let root = node
            .children()
            .filter(|child| child.kind() == ATTRIBUTE)
            .any(|child| {
                child
                    .children_with_tokens()
                    .filter_map(|element| element.into_token())
                    .find(|token| token.kind() == NAME)
                    .is_some_and(|token| token.text() == "root")
            });
        let mut expressions = node.children().filter(|c| is_expr(c.kind()));
        let target = expressions
            .next()
            .map(|child| self.expr(&child))
            .unwrap_or(self.error_expr(node));
        // `{ value = "b", id = "b", after = ["c"] }`: each entry is the word that names it
        // and the expression after it, in the order they were written.
        let poset = node
            .children()
            .find(|c| c.kind() == POSET_BLOCK)
            .map(|block| {
                let mut value = self.error_expr(&block);
                let mut id = None;
                let mut before = Vec::new();
                let mut after = Vec::new();
                let mut word: Option<String> = None;
                for element in block.children_with_tokens() {
                    match element {
                        rowan::NodeOrToken::Token(token) if !token.kind().is_trivia() => {
                            if token.kind().is_word() {
                                word = Some(token.text().to_string());
                            }
                        }
                        rowan::NodeOrToken::Node(child) if is_expr(child.kind()) => {
                            let expression = self.expr(&child);
                            match word.as_deref() {
                                Some("value") => value = expression,
                                Some("id") => id = Some(expression),
                                Some("before") => before.push(expression),
                                Some("after") => after.push(expression),
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
                PosetBlock {
                    value,
                    id,
                    before,
                    after,
                    span: self.tight_span(&block),
                }
            });
        let value_kind = {
            let has_eq = node.children_with_tokens().any(|e| e.kind() == EQ);
            let has_append = node.children_with_tokens().any(|e| e.kind() == PLUS_EQ);
            if poset.is_some() {
                EmitOp::Append
            } else if has_append {
                EmitOp::Append
            } else if has_eq {
                EmitOp::Set
            } else if node.children().any(|c| c.kind() == RECORD_EXPR) {
                EmitOp::Record
            } else {
                EmitOp::Call
            }
        };
        let (op, value) = match value_kind {
            EmitOp::Set | EmitOp::Append => (
                value_kind,
                Some(
                    expressions
                        .next()
                        .map(|child| self.expr(&child))
                        .unwrap_or(self.error_expr(node)),
                ),
            ),
            EmitOp::Record => (
                EmitOp::Record,
                Some(
                    node.children()
                        .find(|c| c.kind() == RECORD_EXPR)
                        .map(|child| self.expr(&child))
                        .unwrap_or(self.error_expr(node)),
                ),
            ),
            EmitOp::Call => (EmitOp::Call, None),
        };
        let value = match &poset {
            Some(block) => Some(block.value.clone()),
            None => value,
        };
        EmitItem {
            target,
            op,
            value,
            poset,
            root,
            span,
        }
    }

    fn use_item(&self, node: &SyntaxNode) -> UseItem {
        let span = self.tight_span(node);
        let source = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .find(|token| token.kind() == PATH_LIT)
            .map(|token| PathLit {
                raw: token.text().to_string(),
            });
        let target = node
            .children()
            .find(|c| c.kind() == ATTR_PATH)
            .map(|c| self.attr_path(&c))
            .unwrap_or_default();
        let generics = node
            .children()
            .find(|c| c.kind() == GENERIC_ARGUMENTS)
            .map(|args| {
                args.children()
                    .filter(|c| is_type(c.kind()))
                    .map(|c| self.ty(&c))
                    .collect()
            })
            .unwrap_or_default();
        let arguments =
            node.children()
                .find(|c| c.kind() == RECORD_EXPR)
                .map(|c| match self.expr(&c).kind {
                    ExprKind::Record(record) => record,
                    _ => RecordExpr {
                        entries: Vec::new(),
                        span: self.tight_span(&c),
                    },
                });
        UseItem {
            source,
            target,
            generics,
            arguments,
            span,
        }
    }

    fn assert_item(&self, node: &SyntaxNode) -> AssertItem {
        let span = self.tight_span(node);
        let mut expressions = node.children().filter(|c| is_expr(c.kind()));
        let condition = expressions
            .next()
            .map(|c| self.expr(&c))
            .unwrap_or(self.error_expr(node));
        let message = expressions.next().map(|c| self.expr(&c));
        AssertItem {
            condition,
            message,
            span,
        }
    }

    /// `version = …`, `src = …`, `pname = …`, `builder = …`: a name a package is.
    fn top_field(&self, node: &SyntaxNode) -> BuildItem {
        let span = self.tight_span(node);
        let name = name_token(node).unwrap_or_default();
        let value = node
            .children()
            .find(|child| is_expr(child.kind()))
            .map(|child| self.expr(&child))
            .unwrap_or(self.error_expr(node));
        if name == "builder" {
            return BuildItem::Builder(value);
        }
        BuildItem::Section {
            section: Section::Identity,
            entries: vec![SectionEntry {
                path: vec![name],
                op: UpdateOp::Assign,
                value,
                span: span.clone(),
            }],
            span,
        }
    }

    /// `meta { … }`, `deps.tool += [ … ]`, `tests.name = …`: one section of the body.
    fn section(&self, node: &SyntaxNode) -> BuildItem {
        let span = self.tight_span(node);
        let section = section_of(&name_token(node).unwrap_or_default());
        let entries = match node.kind() {
            SECTION_SHORTHAND => {
                let path = self.path_names(node);
                let op = self.entry_op(node);
                let value = node
                    .children()
                    .find(|child| is_expr(child.kind()))
                    .map(|child| self.expr(&child))
                    .unwrap_or(self.error_expr(node));
                vec![SectionEntry {
                    path,
                    op,
                    value,
                    span: span.clone(),
                }]
            }
            _ => node
                .children()
                .filter(|child| child.kind() == SECTION_ENTRY)
                .map(|child| self.section_entry(&child))
                .collect(),
        };
        BuildItem::Section {
            section,
            entries,
            span,
        }
    }

    fn section_entry(&self, node: &SyntaxNode) -> SectionEntry {
        let span = self.tight_span(node);
        // A name with no operator and no value is the flag it names: `build { dontUnpack }`.
        let value = node
            .children()
            .find(|child| is_expr(child.kind()))
            .map(|child| self.expr(&child))
            .unwrap_or(Expr {
                kind: ExprKind::Bool(true),
                span: span.clone(),
            });
        SectionEntry {
            path: self.path_names(node),
            op: self.entry_op(node),
            value,
            span,
        }
    }

    /// The attribute path a section entry names, as plain names.
    fn path_names(&self, node: &SyntaxNode) -> Vec<Text> {
        node.children()
            .find(|child| child.kind() == ATTR_PATH)
            .map(|child| self.attr_path(&child))
            .unwrap_or_default()
            .iter()
            .filter_map(|segment| match segment {
                Segment::Name(name) | Segment::Quoted(name) => Some(name.clone()),
                Segment::Dynamic(_) => None,
            })
            .collect()
    }

    fn entry_op(&self, node: &SyntaxNode) -> UpdateOp {
        let mut op = UpdateOp::Assign;
        for token in node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
        {
            match token.kind() {
                PLUS_EQ => op = UpdateOp::Add,
                MINUS_EQ => op = UpdateOp::Remove,
                AMP_EQ => op = UpdateOp::Merge,
                _ => {}
            }
        }
        op
    }

    fn build_item(&self, node: &SyntaxNode) -> BuildItem {
        let expressions = |node: &SyntaxNode| -> Vec<Expr> {
            node.children()
                .filter(|c| is_expr(c.kind()))
                .map(|c| self.expr(&c))
                .collect()
        };
        match node.kind() {
            SECTION_BLOCK | SECTION_SHORTHAND => self.section(node),
            RUN_ITEM => BuildItem::Run(expressions(node).into_iter().next().unwrap_or(Expr {
                kind: ExprKind::Error,
                span: self.tight_span(node),
            })),
            ORDER_ITEM => BuildItem::Order {
                // `before` and `after` are words, not keywords: the item's first token says
                // which one it is.
                before: node
                    .children_with_tokens()
                    .filter_map(|element| element.into_token())
                    .find(|token| token.kind() == IDENT || token.kind().is_word())
                    .is_some_and(|token| token.text() == "before"),
                target: expressions(node).into_iter().next().unwrap_or(Expr {
                    kind: ExprKind::Error,
                    span: self.tight_span(node),
                }),
            },
            MAIN_ITEM => BuildItem::Main(expressions(node).into_iter().next().unwrap_or(Expr {
                kind: ExprKind::Error,
                span: self.tight_span(node),
            })),
            PHASE_ITEM => {
                let name = node
                    .children()
                    .find(|c| c.kind() == ATTR_PATH)
                    .map(|c| self.attr_path(&c))
                    .unwrap_or_default();
                let body = node
                    .children()
                    .find(|c| c.kind() == BLOCK_EXPR)
                    .map(|c| self.block(&c))
                    .unwrap_or(BlockExpr {
                        items: Vec::new(),
                        tail: None,
                        span: self.tight_span(node),
                    });
                // `phase raw build { … }`: the modifier is the word after `phase`, and the
                // parser only takes it there when a target follows it. A phase that is *named*
                // `raw` keeps its name inside the path, so no word follows it here.
                let raw = node
                    .children_with_tokens()
                    .filter_map(|element| element.into_token())
                    .filter(|token| token.kind().is_word())
                    .map(|token| token.text().to_string())
                    .nth(1)
                    .is_some_and(|word| word == "raw");
                BuildItem::Phase { name, raw, body }
            }
            FROM_ITEM => {
                let target = node
                    .children()
                    .find(|c| c.kind() == ATTR_PATH)
                    .map(|c| self.attr_path(&c));
                let body = node
                    .children()
                    .find(|c| c.kind() == BLOCK_EXPR)
                    .map(|c| self.block(&c));
                // The block is the body, not the value: a `from` with a block transforms the
                // attribute it names, and only the form without a block takes a value.
                let value = match body {
                    Some(_) => None,
                    None => expressions(node).into_iter().next(),
                };
                BuildItem::From {
                    target,
                    body,
                    value,
                }
            }
            _ => BuildItem::Run(Expr {
                kind: ExprKind::Error,
                span: self.tight_span(node),
            }),
        }
    }
}

/// The section a body word opens.
fn section_of(word: &str) -> Section {
    match word {
        "meta" => Section::Meta,
        "args" => Section::Args,
        "build" => Section::Build,
        "deps" => Section::Deps,
        "tests" => Section::Tests,
        "passthru" => Section::Passthru,
        _ => Section::Identity,
    }
}

fn is_module_item(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        LET_ITEM
            | OPTIONS_BLOCK
            | IMPORTS_ITEM
            | MOUNT_ITEM
            | EMIT_ITEM
            | ASSIGN_ITEM
            | SECTION_BLOCK
            | SECTION_SHORTHAND
            | TOP_FIELD
            | USE_ITEM
            | ASSERT_ITEM
            | IMPORT_DECL
            | TYPE_ALIAS
            | PHASE_ITEM
            | FROM_ITEM
            | MAIN_ITEM
            | RUN_ITEM
            | ORDER_ITEM
            | EXPR_ITEM
    )
}
