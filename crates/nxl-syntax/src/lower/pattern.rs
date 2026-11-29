//! Pattern productions.

use crate::ast::*;
use crate::kind::{SyntaxKind::*, SyntaxNode};

use super::Lowering;
use super::expr::is_expr;
use super::first_significant;
use super::name_token;

impl Lowering<'_> {
    // ------------------------------------------------------------ patterns

    pub(super) fn pattern(&self, node: &SyntaxNode) -> Pattern {
        let span = self.tight_span(node);
        let first = first_significant(node);
        match first.as_ref().map(|element| element.kind()) {
            Some(L_BRACE) | Some(L_BRACKET) => {
                let fields: Vec<PatternField> = node
                    .children()
                    .filter(|c| c.kind() == PATTERN_FIELD)
                    .map(|c| self.pattern_field(&c))
                    .collect();
                if first.map(|e| e.kind()) == Some(L_BRACE) {
                    Pattern::Record { fields, span }
                } else {
                    Pattern::List { fields, span }
                }
            }
            Some(kind) if kind.is_word() => {
                let name = node
                    .children_with_tokens()
                    .filter_map(|e| e.into_token())
                    .find(|token| token.kind() == NAME)
                    .map(|token| token.text().to_string())
                    .unwrap_or_default();
                match node.children().find(|c| c.kind() == PATTERN) {
                    Some(payload) => Pattern::Applied {
                        name,
                        payload: Box::new(self.pattern(&payload)),
                        span,
                    },
                    None => Pattern::Ident { name, span },
                }
            }
            _ => self.error_pattern(node),
        }
    }

    fn pattern_field(&self, node: &SyntaxNode) -> PatternField {
        let span = self.tight_span(node);
        let rest = node.children_with_tokens().any(|e| e.kind() == DOT_DOT_DOT);
        let name = name_token(node);
        let sub = node
            .children()
            .find(|c| c.kind() == PATTERN)
            .map(|c| self.pattern(&c));
        let default = node
            .children()
            .find(|c| is_expr(c.kind()))
            .map(|c| self.expr(&c));
        PatternField {
            rest,
            name,
            sub,
            default,
            span,
        }
    }
}
