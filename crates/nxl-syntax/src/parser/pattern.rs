//! Pattern productions.

use super::{Element, Mode, Parser, node};
use crate::kind::SyntaxKind::*;

impl Parser<'_> {
    // ---------------------------------------------------------------- patterns

    pub(super) fn pattern(&mut self, out: &mut Vec<Element>) {
        // Leading trivia belongs to whatever precedes the pattern, not to the pattern, so
        // a span starts at the name rather than at the whitespace before it.
        self.trivia(out);
        let mut children = Vec::new();
        match self.current() {
            L_BRACE | L_BRACKET => {
                let close = if self.at(L_BRACE) { R_BRACE } else { R_BRACKET };
                self.bump(&mut children);
                loop {
                    self.trivia(&mut children);
                    if self.at_end(close) {
                        break;
                    }
                    let before = self.pos;
                    let mut field = Vec::new();
                    if self.at(DOT_DOT_DOT) {
                        // `({ pkgs, ... })`: the rest of the record is ignored.
                        self.bump(&mut field);
                        // `...rest` is not a rest binding: the grammar has no such field, and
                        // reading `rest` as one more field would bind a path that does not
                        // exist. The name is taken here so it cannot become a field.
                        if self.current().is_word() {
                            self.error(
                                "`...` takes no name: the rest of a record or list is ignored, not bound",
                            );
                            self.bump(&mut children);
                        }
                    } else {
                        self.expect_name(&mut field);
                        if self.eat(&mut field, COLON) {
                            self.pattern(&mut field);
                        } else if self.eat(&mut field, EQ) || self.eat(&mut field, QUESTION) {
                            self.expr(&mut field, Mode::NORMAL);
                        }
                    }
                    children.push(node(PATTERN_FIELD, field));
                    if !self.eat(&mut children, COMMA) {
                        self.eat(&mut children, SEMICOLON);
                    }
                    // A token the field could not take must still be consumed, or the
                    // loop would spin on it.
                    if self.pos == before {
                        self.bump(&mut children);
                    }
                }
                self.expect(&mut children, close);
            }
            kind if kind.is_word() => {
                self.bump_as(&mut children, NAME);
                if self.at(L_PAREN) {
                    // `postgres(host)` and `postgres({ host })` both name the payload.
                    self.bump(&mut children);
                    if !self.at(R_PAREN) {
                        self.pattern(&mut children);
                    }
                    self.expect(&mut children, R_PAREN);
                } else if self.at(L_BRACE) {
                    self.pattern(&mut children);
                }
            }
            _ => {
                self.error_expected("a pattern");
                if !matches!(self.current(), R_BRACE | R_PAREN | EOF) {
                    self.bump(&mut children);
                }
            }
        }
        out.push(node(PATTERN, children));
    }
}
