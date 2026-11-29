//! Type productions: types, rows, effect rows, refinements and type arguments.

use super::{Element, Mode, Parser, node};
use crate::kind::SyntaxKind;
use crate::kind::SyntaxKind::*;

impl Parser<'_> {
    // ---------------------------------------------------------------- types

    pub(super) fn ty(&mut self, out: &mut Vec<Element>) {
        self.trivia(out);
        let mut children = Vec::new();
        let kind = match self.current() {
            QUESTION => {
                self.bump(&mut children);
                self.ty(&mut children);
                OPTIONAL_TYPE
            }
            L_BRACKET => {
                self.bump(&mut children);
                self.ty(&mut children);
                self.expect(&mut children, R_BRACKET);
                LIST_TYPE
            }
            L_BRACE => self.record_type(&mut children),
            KW_VARIANT => self.variant_type(&mut children),
            // `type Level = 2 | 3`: a literal names a type of one value, and a union of them is
            // the type of exactly those values.
            INT | FLOAT | STRING | KW_TRUE | KW_FALSE => {
                self.bump(&mut children);
                LITERAL_TYPE
            }
            // `Secret<Str>` and `Static<Path>` are written the way every other type
            // constructor is; the lowercase keyword spellings keep working too.
            KW_SECRET | KW_STATIC => {
                self.bump_as(&mut children, NAME);
                if self.at(LT) || self.at(L_PAREN) {
                    self.type_args(&mut children);
                } else {
                    self.ty(&mut children);
                }
                TYPE_APP
            }
            L_PAREN => {
                if self.paren_type(&mut children) {
                    // `(T, U) -> V`
                    self.expect(&mut children, ARROW);
                    self.ty(&mut children);
                    if self.eat(&mut children, BANG) {
                        self.effect_row(&mut children);
                    }
                    ARROW_TYPE
                } else {
                    // Grouping parentheses carry no node of their own.
                    out.extend(children);
                    return;
                }
            }
            kind if kind.is_word() => {
                // A type name is a name, not a kind of its own: the node carries the shape,
                // and a token that says `TYPE_REF` as well would be two spellings of one
                // thing.
                let name = self.current_text();
                let modality = matches!(name, "Secret" | "Static" | "Presence" | "sealed");
                self.bump_as(&mut children, NAME);
                if modality && !self.at(LT) && !self.at(L_BRACE) && !self.at(L_PAREN) {
                    // `Secret Str` without brackets.
                    self.ty(&mut children);
                    out.push(node(TYPE_APP, children));
                    return;
                }
                if self.at(LT) {
                    self.type_args(&mut children);
                    TYPE_APP
                } else if self.at(L_PAREN) {
                    // `Enum(["a", "b"])`: a constructor applied to values rather than to
                    // types, which the elaborator reads as a refinement.
                    self.paren_args(&mut children);
                    TYPE_APP
                } else if self.at(L_BRACE) && takes_a_record(&name) {
                    // `Submodule { port: Port }` names the shape of one field in place. The
                    // record gets its own node: `record_type` writes the fields into the
                    // vector it is given, and they would otherwise sit loose in the
                    // application. Only the constructors that take a record read one: a
                    // `{` after any other name starts the next statement, so
                    // `let x: Secret Str = "a"` above a record keeps its brace.
                    let mut inner = Vec::new();
                    self.record_type(&mut inner);
                    children.push(node(RECORD_TYPE, inner));
                    TYPE_APP
                } else {
                    TYPE_REF
                }
            }
            _ => {
                self.error_expected("a type");
                if !matches!(self.current(), R_BRACE | R_PAREN | COMMA | EQ | EOF) {
                    self.bump(&mut children);
                }
                TYPE_REF
            }
        };
        out.push(node(kind, children));
        // `2 | 3`: a union of literals. The `|` is only a type operator when what follows can
        // start a type, so a body's `|>` is untouched.
        if self.at(PIPE) && self.nth(1) != GT {
            let mut union = Vec::new();
            union.push(out.pop().expect("just pushed"));
            while self.at(PIPE) {
                self.bump(&mut union);
                self.ty(&mut union);
            }
            out.push(node(UNION_TYPE, union));
        }
        if self.at(KW_WHERE) {
            let refined = out.pop().expect("just pushed");
            let mut wrapper = Vec::new();
            wrapper.push(refined);
            self.bump(&mut wrapper);
            self.expr(&mut wrapper, Mode::COND);
            out.push(node(REFINED_TYPE, wrapper));
        }
    }

    /// Parses `(A, B)` and reports whether an arrow followed, i.e. whether it was a
    /// parameter list rather than a grouping.
    fn paren_type(&mut self, out: &mut Vec<Element>) -> bool {
        self.expect(out, L_PAREN);
        loop {
            self.trivia(out);
            if self.at_end(R_PAREN) {
                break;
            }
            let before = self.pos;
            // `(a: Int, b: Str) -> Unit`: the arrow form names its parameters.
            if self.current().is_word() && self.nth(1) == COLON {
                self.bump_as(out, NAME);
                self.bump(out);
            }
            self.ty(out);
            self.eat(out, COMMA);
            // A token a type cannot take — a stray `}` — has to be consumed, or the loop
            // reads it again on the next turn and never ends.
            self.guard(out, before, "a type");
        }
        self.expect(out, R_PAREN);
        self.at(ARROW)
    }

    fn effect_row(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        loop {
            self.trivia(&mut children);
            if self.current().is_word() {
                self.bump_as(&mut children, NAME);
            } else {
                self.error_expected("an effect name");
                break;
            }
            if !self.eat(&mut children, PIPE) {
                break;
            }
        }
        out.push(node(EFFECT_ROW, children));
    }

    fn record_type(&mut self, out: &mut Vec<Element>) -> SyntaxKind {
        self.expect(out, L_BRACE);
        loop {
            self.trivia(out);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            let mut field = Vec::new();
            // A record type written out in place carries the same annotations and
            // defaults an option does, because it describes a subtree of options.
            self.attrs(&mut field);
            if self.at(KW_TYPE) {
                self.bump(&mut field);
                self.expect_name(&mut field);
            } else if self.at(DOT_DOT) {
                self.bump(&mut field);
                self.expect_name(&mut field);
            } else {
                self.expect_name(&mut field);
                self.expect(&mut field, COLON);
                self.ty(&mut field);
                if self.eat(&mut field, EQ) {
                    self.expr(&mut field, Mode::NORMAL);
                }
            }
            out.push(node(RECORD_TYPE_FIELD, field));
            self.eat(out, COMMA);
            self.guard(out, before, "a record type field");
        }
        self.expect(out, R_BRACE);
        RECORD_TYPE
    }

    fn variant_type(&mut self, out: &mut Vec<Element>) -> SyntaxKind {
        self.bump(out);
        self.expect(out, L_BRACE);
        loop {
            self.trivia(out);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            let mut member = Vec::new();
            self.expect_name(&mut member);
            if self.at(L_BRACE) || self.at(L_PAREN) {
                let close = if self.at(L_BRACE) { R_BRACE } else { R_PAREN };
                self.bump(&mut member);
                if self.at(L_BRACE) {
                    // A record payload keeps its own record type node.
                    self.record_type(&mut member);
                } else {
                    loop {
                        self.trivia(&mut member);
                        if self.at_end(close) {
                            break;
                        }
                        let before = self.pos;
                        if self.current().is_word() && self.nth(1) == COLON {
                            self.bump_as(&mut member, NAME);
                            self.bump(&mut member);
                        }
                        self.ty(&mut member);
                        self.eat(&mut member, COMMA);
                        // The payload has the same progress rule as the parameter list: a
                        // token no type takes must not be read twice.
                        self.guard(&mut member, before, "a type");
                    }
                }
                self.expect(&mut member, close);
            }
            out.push(node(VARIANT_MEMBER, member));
            self.eat(out, COMMA);
            self.guard(out, before, "a variant member");
        }
        self.expect(out, R_BRACE);
        VARIANT_TYPE
    }

    pub(super) fn type_params(&mut self, out: &mut Vec<Element>) {
        if !self.at(LT) {
            return;
        }
        let mut children = Vec::new();
        self.bump(&mut children);
        loop {
            self.trivia(&mut children);
            if self.at_end(GT) {
                break;
            }
            let before = self.pos;
            let mut generic = Vec::new();
            self.expect_name(&mut generic);
            if self.eat(&mut generic, COLON) {
                self.ty(&mut generic);
            }
            children.push(node(GENERIC, generic));
            if !self.eat(&mut children, COMMA) {
                self.guard(&mut children, before, "a type parameter");
                break;
            }
        }
        self.expect(&mut children, GT);
        out.push(node(GENERIC_PARAMS, children));
    }

    pub(super) fn type_args(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        loop {
            self.trivia(&mut children);
            if self.at_end(GT) {
                break;
            }
            let before = self.pos;
            self.ty(&mut children);
            if !self.eat(&mut children, COMMA) {
                self.guard(&mut children, before, "a type argument");
                break;
            }
        }
        self.expect(&mut children, GT);
        out.push(node(GENERIC_ARGUMENTS, children));
    }

    fn paren_args(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.expect(&mut children, L_PAREN);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_PAREN) {
                break;
            }
            let before = self.pos;
            self.expr(&mut children, Mode::NORMAL);
            self.eat(&mut children, COMMA);
            self.guard(&mut children, before, "a type argument");
        }
        self.expect(&mut children, R_PAREN);
        out.push(node(GENERIC_ARGUMENTS, children));
    }
}

/// The type constructors whose argument is a record written in place.
fn takes_a_record(name: &str) -> bool {
    matches!(name, "Submodule" | "Module")
}

#[cfg(test)]
mod tests {
    use crate::parser::parse;

    /// A type the parser cannot read has to consume the token it choked on: a `}` inside a
    /// parameter list or a payload used to be handed back to the same loop forever.
    #[test]
    fn a_stray_brace_in_a_type_ends_the_parse() {
        for source in [
            "type T = (}\n",
            "type T = (A, })\n",
            "type T = variant { a(} }\n",
        ] {
            let parsed = parse(source);
            assert!(
                parsed
                    .errors
                    .iter()
                    .any(|error| error.message.contains("a type")),
                "{source}: {:?}",
                parsed.errors
            );
        }
    }
}
