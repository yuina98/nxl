//! The item productions: a module, a package, an interface, a type and a binding.

use crate::ast::*;
use crate::kind::{SyntaxKind, SyntaxKind::*, SyntaxNode};
use nxl_diagnostics::Span;

use super::Lowering;
use super::documentation;
use super::element_text;
use super::expr::is_expr;
use super::name_token;
use super::ty::is_type;

mod body;
mod flake;

impl Lowering<'_> {
    pub(super) fn import(&self, node: &SyntaxNode) -> ImportItem {
        let source = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .find(|token| matches!(token.kind(), STRING | PATH_LIT))
            .map(|token| unquote(&token.text().to_string()))
            .unwrap_or_default();
        let alias = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .filter(|token| token.kind() == NAME)
            .last()
            .map(|token| token.text().to_string());
        ImportItem {
            source,
            alias,
            span: self.tight_span(node),
        }
    }

    pub(super) fn interface(&self, node: &SyntaxNode) -> InterfaceDecl {
        let name = word_after(node, KW_INTERFACE);
        let mut members = Vec::new();
        let mut docs = Docs { lines: Vec::new() };
        for element in node.children_with_tokens() {
            let kind = element.kind();
            match kind {
                DOC_COMMENT => docs.push(documentation(element_text(&element))),
                INTERFACE_MEMBER => {
                    let child = element.into_node().expect("member node");
                    let mut member = self.interface_member(&child);
                    let text = std::mem::replace(&mut docs, Docs { lines: Vec::new() });
                    match &mut member {
                        InterfaceMember::Abstract { docs: d, .. }
                        | InterfaceMember::Operation { docs: d, .. } => *d = text,
                    }
                    members.push(member);
                }
                _ => {}
            }
        }
        InterfaceDecl {
            name,
            members,
            span: self.tight_span(node),
        }
    }

    fn interface_member(&self, node: &SyntaxNode) -> InterfaceMember {
        let span = self.tight_span(node);
        if node.children_with_tokens().any(|e| e.kind() == KW_TYPE) {
            let name = node
                .children_with_tokens()
                .filter_map(|element| element.into_token())
                .filter(|token| token.kind() == NAME)
                .last()
                .map(|token| token.text().to_string())
                .unwrap_or_default();
            return InterfaceMember::Abstract {
                name,
                docs: Docs { lines: Vec::new() },
                span,
            };
        }
        let name = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .find(|token| token.kind() == NAME)
            .map(|token| token.text().to_string())
            .unwrap_or_default();
        let ty = node
            .children()
            .find(|child| is_type(child.kind()))
            .map(|child| self.ty(&child))
            .unwrap_or_else(|| self.error_type(node));
        InterfaceMember::Operation {
            name,
            ty,
            docs: Docs { lines: Vec::new() },
            attrs: node
                .children()
                .filter(|child| child.kind() == ATTRIBUTE)
                .map(|child| self.attribute(&child))
                .collect(),
            span,
        }
    }

    pub(super) fn module(&self, node: &SyntaxNode) -> ModuleDecl {
        let span = self.tight_span(node);
        let params = node
            .children()
            .find(|child| child.kind() == PARAM_LIST)
            .map(|list| self.params(&list))
            .unwrap_or_default();
        let path = node
            .children()
            .find(|child| child.kind() == ATTR_PATH)
            .map(|path| self.attr_path(&path));
        let name = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .find(|token| token.kind() == NAME)
            .map(|token| token.text().to_string());
        let generics = node
            .children()
            .find(|child| child.kind() == GENERIC_PARAMS)
            .map(|list| self.generics(&list))
            .unwrap_or_default();
        let implements = node
            .children()
            .filter(|child| is_type(child.kind()))
            .map(|child| self.ty(&child))
            .collect();
        let body = self.body(node);
        let header = match name {
            Some(name) => ModuleHeader::Template {
                name,
                generics,
                params,
                implements,
            },
            None => ModuleHeader::Placed { params, path },
        };
        ModuleDecl {
            header,
            body,
            span: span.clone(),
            head: self.head(node, &span),
        }
    }

    /// Where a declaration's head ends: at the brace that opens its body. The body is written
    /// as a run of items beside the head, while the parameters and generics sit in nodes of
    /// their own, so the first brace at this level is the one that opens the body.
    fn head(&self, node: &SyntaxNode, span: &Span) -> Span {
        let text = node.to_string();
        let written = u32::from(node.text_range().start());
        let open = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .find(|token| token.kind() == L_BRACE)
            .map(|token| (u32::from(token.text_range().start()) - written) as usize)
            .unwrap_or(text.len());
        let trailing = open - text[..open].trim_end().len();
        let end = self.base + written + (open - trailing) as u32;
        Span::new(span.file.clone(), span.start, end)
    }

    pub(super) fn package(&self, node: &SyntaxNode) -> PackageDecl {
        let span = self.tight_span(node);
        let name = word_after(node, KW_PACKAGE);
        let generics = node
            .children()
            .find(|child| child.kind() == GENERIC_PARAMS)
            .map(|list| self.generics(&list))
            .unwrap_or_default();
        let (from, overlay) = self.package_header(node);
        PackageDecl {
            name,
            generics,
            from,
            overlay,
            body: self.body(node),
            docs: Docs { lines: Vec::new() },
            span,
        }
    }

    /// `from <path>` and `as overlay`: the two clauses a package's header may carry, written
    /// by a declaration and by a value alike.
    pub(super) fn package_header(&self, node: &SyntaxNode) -> (Option<AttrPath>, bool) {
        let from = node
            .children()
            .find(|child| child.kind() == FROM_ITEM)
            .or_else(|| node.children().find(|child| child.kind() == ATTR_PATH))
            .map(|child| {
                child
                    .children()
                    .find(|c| c.kind() == ATTR_PATH)
                    .map(|path| self.attr_path(&path))
                    .unwrap_or_else(|| self.attr_path(&child))
            });
        let overlay = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .any(|token| token.kind() == KW_AS);
        (from, overlay)
    }

    pub(super) fn type_alias(&self, node: &SyntaxNode) -> TypeAlias {
        let span = self.tight_span(node);
        let name = node
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .filter(|token| token.kind() == NAME)
            .next()
            .map(|token| token.text().to_string())
            .unwrap_or_default();
        let generics = node
            .children()
            .find(|child| child.kind() == GENERIC_PARAMS)
            .map(|list| self.generics(&list))
            .unwrap_or_default();
        let ty = node
            .children()
            .find(|child| is_type(child.kind()))
            .map(|child| self.ty(&child))
            .unwrap_or_else(|| self.error_type(node));
        TypeAlias {
            name,
            generics,
            ty,
            span,
        }
    }

    pub(super) fn let_item(&self, node: &SyntaxNode) -> LetItem {
        let span = self.tight_span(node);
        let pattern = node
            .children()
            .find(|child| child.kind() == PATTERN)
            .map(|child| self.pattern(&child))
            .unwrap_or(self.error_pattern(node));
        let ty = node
            .children()
            .find(|child| is_type(child.kind()))
            .map(|child| self.ty(&child));
        let value = node
            .children()
            .find(|child| is_expr(child.kind()))
            .map(|child| self.expr(&child))
            .unwrap_or(self.error_expr(node));
        LetItem {
            pattern,
            ty,
            value,
            span,
        }
    }

    fn generics(&self, node: &SyntaxNode) -> Vec<Generic> {
        node.children()
            .filter(|child| child.kind() == GENERIC)
            .map(|child| {
                let name = child
                    .children_with_tokens()
                    .filter_map(|element| element.into_token())
                    .find(|token| token.kind() == NAME)
                    .map(|token| token.text().to_string())
                    .unwrap_or_default();
                let bound = child
                    .children()
                    .find(|c| is_type(c.kind()))
                    .map(|c| self.ty(&c));
                Generic {
                    name,
                    bound,
                    span: self.tight_span(&child),
                }
            })
            .collect()
    }

    pub(super) fn params(&self, node: &SyntaxNode) -> Vec<Param> {
        node.children()
            .filter(|child| child.kind() == PARAM)
            .map(|child| self.param(&child))
            .collect()
    }

    fn param(&self, node: &SyntaxNode) -> Param {
        let span = self.tight_span(node);
        let pattern = match node.children().find(|child| child.kind() == PATTERN) {
            Some(pattern) => self.pattern(&pattern),
            None => match name_token(node) {
                Some(name) => Pattern::Ident {
                    name,
                    span: span.clone(),
                },
                None => self.error_pattern(node),
            },
        };
        let ty = node
            .children()
            .find(|child| is_type(child.kind()))
            .map(|child| self.ty(&child));
        Param { pattern, ty, span }
    }
}

fn word_after(node: &SyntaxNode, keyword: SyntaxKind) -> Text {
    let mut seen = false;
    for token in node
        .children_with_tokens()
        .filter_map(|element| element.into_token())
    {
        if seen && token.kind().is_word() {
            return token.text().to_string();
        }
        if token.kind() == keyword {
            seen = true;
        }
    }
    String::new()
}
