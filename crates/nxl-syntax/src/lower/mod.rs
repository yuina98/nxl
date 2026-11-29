//! CST to AST.
//!
//! The tree is walked once, in order. Trivia is skipped except for doc comments, which are
//! attached to the item that follows them. A node the parser reported an error for still
//! yields a node here, so a file with one bad item keeps the rest of its structure.

mod expr;
mod item;
mod pattern;
mod ty;

use std::path::PathBuf;
use std::sync::Arc;

use nxl_diagnostics::Span;

use crate::ast::*;
use crate::kind::{SyntaxKind::*, SyntaxNode, SyntaxToken};
use crate::listing::{Listing, NoListing};

pub struct Lowered {
    pub file: File,
}

/// Lowers one parsed file. `source` is the file path, used for every span.
pub fn lower(root: SyntaxNode, source: Arc<PathBuf>) -> Lowered {
    lower_with(root, source, &NoListing)
}

/// The same, reading the directories a `mount … /**` glob names through `listing`.
pub fn lower_with(root: SyntaxNode, source: Arc<PathBuf>, listing: &dyn Listing) -> Lowered {
    lower_at_with(root, source, 0, listing)
}

/// Lowers a tree whose offsets begin somewhere other than the start of its file: an
/// interpolation is parsed from the source inside its braces, so every span it produces is
/// moved onto the literal that holds it.
pub fn lower_at(root: SyntaxNode, source: Arc<PathBuf>, base: u32) -> Lowered {
    lower_at_with(root, source, base, &NoListing)
}

/// Both offsets and a listing: a fragment of a file still mounts against its directory.
pub fn lower_at_with(
    root: SyntaxNode,
    source: Arc<PathBuf>,
    base: u32,
    listing: &dyn Listing,
) -> Lowered {
    let lowering = Lowering {
        source,
        base,
        listing,
    };
    let mut items = Vec::new();
    let mut docs = Docs { lines: Vec::new() };
    let mut attrs = Vec::new();
    for element in root.children_with_tokens() {
        match element.kind() {
            DOC_COMMENT => docs.push(documentation(element_text(&element))),
            ATTRIBUTE => {
                let node = element.into_node().expect("attribute node");
                attrs.push(lowering.attribute(&node));
            }
            LINE_COMMENT | BLOCK_COMMENT | WHITESPACE => {}
            // A declaration the parser reported and took the shape of names no value, so it
            // leaves no item behind: the diagnostic at its head is all it produces.
            MISPLACED_TYPE_DECL => {}
            _ => {
                let node = match element.into_node() {
                    Some(node) => node,
                    None => continue,
                };
                let mut item = lowering.item(&node);
                item.docs = std::mem::replace(&mut docs, Docs { lines: Vec::new() });
                item.attrs = std::mem::take(&mut attrs);
                items.push(item);
            }
        }
    }
    let span = lowering.span(&root);
    Lowered {
        file: File { items, span },
    }
}

/// The text of a token inside a `NodeOrToken`, which is what a doc comment is.
fn element_text(element: &crate::kind::SyntaxElement) -> &str {
    element
        .as_token()
        .map(|token| token.text())
        .unwrap_or_default()
}

fn documentation(text: &str) -> Text {
    let body = text.strip_prefix("///").unwrap_or(text);
    body.strip_prefix(' ')
        .unwrap_or(body)
        .trim_end()
        .to_string()
}

struct Lowering<'a> {
    source: Arc<PathBuf>,
    /// What to add to every offset in the tree, zero for a tree that starts at the file.
    base: u32,
    /// Where a `mount … /**` glob finds its files, which is the caller's walk.
    listing: &'a dyn Listing,
}

impl Lowering<'_> {
    fn span(&self, node: &SyntaxNode) -> Span {
        let range = node.text_range();
        Span::new(
            self.source.clone(),
            self.base + u32::from(range.start()),
            self.base + u32::from(range.end()),
        )
    }

    /// The span of one token, which is what a name an editor asks about is: the `x` of
    /// `x = value`, not the statement around it.
    fn token_span(&self, token: &crate::kind::SyntaxToken) -> Span {
        let range = token.text_range();
        Span::new(
            self.source.clone(),
            self.base + u32::from(range.start()),
            self.base + u32::from(range.end()),
        )
    }

    /// The span of a node's significant content: leading trivia belongs to the previous
    /// token, so it is trimmed off for diagnostics.
    /// The span a reader means: the first token that is not a comment.
    ///
    /// A doc comment is trivia of the item it documents, so the node starts at the comment;
    /// a line number points at the declaration, not at what was written above it.
    fn tight_span(&self, node: &SyntaxNode) -> Span {
        let declared = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .find(|token| {
                !matches!(
                    token.kind(),
                    DOC_COMMENT | WHITESPACE | LINE_COMMENT | BLOCK_COMMENT
                )
            })
            .or_else(|| node.first_token());
        match declared {
            Some(token) => {
                let start = self.base + u32::from(token.text_range().start());
                let end = self.base + u32::from(node.text_range().end());
                Span::new(self.source.clone(), start, end)
            }
            None => self.span(node),
        }
    }

    fn attribute(&self, node: &SyntaxNode) -> Attribute {
        let name = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .find(|token| token.kind() == NAME)
            .map(|token| token.text().to_string())
            .unwrap_or_default();
        let args = node
            .children()
            .find(|child| child.kind() == ARG_LIST)
            .map(|list| self.arguments(&list))
            .unwrap_or_default();
        Attribute {
            name,
            args,
            span: self.span(node),
        }
    }

    fn error_type(&self, node: &SyntaxNode) -> Type {
        Type {
            kind: TypeKind::Error,
            span: self.tight_span(node),
        }
    }

    fn error_expr(&self, node: &SyntaxNode) -> Expr {
        Expr {
            kind: ExprKind::Error,
            span: self.tight_span(node),
        }
    }

    fn error_pattern(&self, node: &SyntaxNode) -> Pattern {
        Pattern::Error {
            span: self.tight_span(node),
        }
    }

    fn docs(&self, node: &SyntaxNode) -> Docs {
        let _ = node;
        Docs { lines: Vec::new() }
    }

    fn item(&self, node: &SyntaxNode) -> Item {
        let span = self.tight_span(node);
        let kind = match node.kind() {
            IMPORT_DECL => ItemKind::Import(self.import(node)),
            INTERFACE_DECL => ItemKind::Interface(self.interface(node)),
            MODULE_DECL => ItemKind::Module(self.module(node)),
            PACKAGE_DECL => ItemKind::Package(self.package(node)),
            FLAKE_DECL => ItemKind::Flake(self.flake(node)),
            INPUTS_DECL => ItemKind::Inputs(self.inputs(node)),
            EXPORT_DECL => ItemKind::Export(self.export(node)),
            TYPE_ALIAS => ItemKind::TypeAlias(self.type_alias(node)),
            LET_ITEM => ItemKind::Let(self.let_item(node)),
            EXPR_ITEM => match node.first_child() {
                Some(expr) => ItemKind::Expr(self.expr(&expr)),
                None => ItemKind::Error,
            },
            _ => ItemKind::Error,
        };
        Item {
            kind,
            docs: self.docs(node),
            attrs: Vec::new(),
            span,
        }
    }
}

/// The first child or token that is not trivia, which is where a node's written form
/// actually starts.
fn first_significant(node: &SyntaxNode) -> Option<crate::kind::SyntaxElement> {
    node.children_with_tokens()
        .find(|element| !element.kind().is_trivia())
}

fn name_token(node: &SyntaxNode) -> Option<Text> {
    node.children_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| token.kind() == NAME)
        .map(|token| token.text().to_string())
}

/// Unused token type import keeps the `SyntaxToken` alias part of the public surface.
#[allow(dead_code)]
fn _token_type(_: SyntaxToken) {}

/// Parses and lowers a single expression from its own text. A string interpolation holds
/// source, not a tree, so this is how the checker sees what is inside it.
pub fn lower_expression(text: &str, source: Arc<PathBuf>) -> Option<Expr> {
    lower_expression_at(text, source, 0)
}

/// The same, for a fragment cut from somewhere inside a file: `base` is the offset its first
/// byte sits at, and every span the fragment produces is moved there.
pub fn lower_expression_at(text: &str, source: Arc<PathBuf>, base: u32) -> Option<Expr> {
    // The text is an expression, and it may begin with a word that is also a keyword:
    // `${package}` names an option rather than declaring a package.
    let parsed = crate::parse_expression(text);
    if !parsed.errors.is_empty() {
        return None;
    }
    let lowered = lower_at(parsed.syntax(), source, base);
    let mut expressions = lowered
        .file
        .items
        .into_iter()
        .filter_map(|item| match item.kind {
            ItemKind::Expr(expr) => Some(expr),
            _ => None,
        });
    let first = expressions.next()?;
    let rest: Vec<Expr> = expressions.collect();
    // Juxtaposition is application, so `${toString 3}` is two expressions in one slot; the
    // first is the callee and the rest are its arguments.
    if rest.is_empty() {
        return Some(first);
    }
    let span = first.span.clone();
    Some(Expr {
        kind: ExprKind::Call {
            callee: Box::new(first),
            arguments: rest,
        },
        span,
    })
}
