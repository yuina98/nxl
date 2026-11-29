//! The item productions: a module, a package, an interface and the flake's declarations.

use super::{Element, Mode, ParseError, Parser, node};
use crate::kind::SyntaxKind::*;

mod body;
mod flake;

impl Parser<'_> {
    pub(super) fn item(&mut self) -> Element {
        let mut children = Vec::new();
        self.attrs(&mut children);
        let kind = match self.current() {
            KW_MODULE => {
                self.module_decl(&mut children);
                MODULE_DECL
            }
            KW_PACKAGE => {
                self.package_decl(&mut children);
                PACKAGE_DECL
            }
            // `inputs { shared nixpkgs = flake("github:……") }` used to sit here. It is read,
            // so the rest of the file still parses, and reported where it sits.
            _ if self.at_word("inputs") && self.nth(1) == L_BRACE => {
                let token = self.nth_token(0);
                self.inputs_decl(&mut children);
                if let Some(token) = token {
                    self.errors.push(ParseError::new(
                        token.start,
                        token.end,
                        "an `inputs { … }` block belongs inside the `flake { … }` block",
                    ));
                }
                INPUTS_DECL
            }
            // `env { base = …; config { … }; overlays = [ … ] }`: a package set as a value,
            // so an assembler can build one from its arguments and a `let` can name it.
            _ if self.at_word("env") && self.nth(1) == L_BRACE => {
                self.bump(&mut children);
                self.export_options(&mut children);
                ENV_EXPR
            }
            // `flake { systems = [ … ]; export packages from …; outputs = inputs => … }`
            _ if self.at_word("flake") && self.nth(1) == L_BRACE => {
                self.flake_decl(&mut children);
                FLAKE_DECL
            }
            // A top-level `export` is the shape this used to have. It is read, so the rest of
            // the file still parses, and reported where it sits.
            _ if self.at_word("export") => {
                let token = self.nth_token(0);
                self.export_decl(&mut children);
                if let Some(token) = token {
                    self.errors.push(ParseError::new(
                        token.start,
                        token.end,
                        "an `export` belongs inside the `flake { … }` block",
                    ));
                }
                EXPORT_DECL
            }
            KW_INTERFACE => {
                self.interface_decl(&mut children);
                INTERFACE_DECL
            }
            KW_TYPE => {
                self.type_alias(&mut children);
                TYPE_ALIAS
            }
            // `variant V { … }` and `enum E { … }` name a type in the position a declaration
            // takes. The word is reported where it stands and the shape is taken as it is,
            // so the node holds no item a later pass would read.
            _ if self.misplaced_type_decl(&mut children) => MISPLACED_TYPE_DECL,
            // A file may declare the values it exports, such as an adapter record.
            KW_LET => {
                self.let_item(&mut children);
                LET_ITEM
            }
            KW_IMPORT if self.nth(1) == STRING || self.nth(1) == PATH_LIT => {
                self.import_decl(&mut children);
                IMPORT_DECL
            }
            // A file may be one value: `{ … }` for a data file, a lambda for a
            // function. Anything else is an expression too, so a stray token becomes a
            // diagnostic instead of a recovery loop.
            _ => {
                self.expr(&mut children, Mode::NORMAL);
                EXPR_ITEM
            }
        };
        node(kind, children)
    }

    pub(super) fn attrs(&mut self, out: &mut Vec<Element>) {
        loop {
            if !self.at(AT) {
                return;
            }
            let mut children = Vec::new();
            self.bump(&mut children);
            self.expect_name(&mut children);
            if self.at(L_PAREN) {
                self.args(&mut children);
            }
            out.push(node(ATTRIBUTE, children));
        }
    }

    fn interface_decl(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        self.expect_name(out);
        self.expect(out, L_BRACE);
        loop {
            self.trivia(out);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            // `interface I { a: …, b: … }`: members are separated by newlines, so a comma is
            // a mistake on its own. Reporting it here keeps the next member readable instead
            // of turning one comma into two errors and a member with no name.
            if self.at(COMMA) || self.at(SEMICOLON) {
                let found = self.found();
                self.error(format!(
                    "interface members are separated by newlines, not {found}"
                ));
                self.bump(out);
                continue;
            }
            let mut children = Vec::new();
            self.attrs(&mut children);
            match self.current() {
                KW_TYPE => {
                    self.bump(&mut children);
                    self.expect_name(&mut children);
                }
                kind if kind.is_word() => {
                    self.bump_as(&mut children, NAME);
                    self.expect(&mut children, COLON);
                    self.ty(&mut children);
                }
                _ => self.error_expected("an interface member"),
            }
            out.push(node(INTERFACE_MEMBER, children));
            self.guard(out, before, "an interface member");
        }
        self.expect(out, R_BRACE);
    }

    fn module_decl(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        if self.at(L_PAREN) {
            // Placed form: module(params) path? { … }. A path is optional for the root.
            self.params(out);
            if !self.at(L_BRACE) {
                self.attr_path(out);
            }
        } else if self.nth(1) == DOT {
            // Placed form without a parameter list: `module programs.vkbasalt { … }`.
            self.attr_path(out);
        } else {
            // Template form: module Name<…>(params)? implements T & U { … }
            self.expect_name(out);
            self.type_params(out);
            if self.at(L_PAREN) {
                self.params(out);
            }
            while self.at_word("implements") {
                self.bump(out);
                self.ty(out);
                while self.eat(out, AMP) {
                    self.ty(out);
                }
            }
        }
        self.expect(out, L_BRACE);
        self.body(out);
        self.expect(out, R_BRACE);
    }

    fn package_decl(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        self.expect_name(out);
        self.type_params(out);
        if self.at_word("from") {
            self.from_clause(out);
        }
        // `package x from prev.x as overlay { … }`: the package declares that it replaces the
        // upstream attribute of its own name.
        self.overlay_clause(out);
        self.expect(out, L_BRACE);
        self.body(out);
        self.expect(out, R_BRACE);
    }

    fn type_alias(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        self.expect_name(out);
        self.type_params(out);
        self.expect(out, EQ);
        self.ty(out);
    }

    fn import_decl(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        if self.at(STRING) || self.at(PATH_LIT) {
            self.bump(out);
        } else {
            self.error_expected("an import path");
        }
        if self.eat(out, KW_AS) {
            self.expect_name(out);
        }
    }

    /// A line that names a type where a declaration is expected: `variant V { … }` or
    /// `enum E { … }`. A variant and an enum are type expressions, so the declaration is
    /// written `type V = variant { … }`; read as an expression the line becomes two names
    /// side by side, and the mistake is then reported once per name and once as a
    /// comparison. Saying it at the word and taking the shape out of the way leaves the
    /// rest of the file readable.
    pub(super) fn misplaced_type_decl(&mut self, out: &mut Vec<Element>) -> bool {
        let is_variant = self.at(KW_VARIANT);
        let is_enum = self.at_word("enum");
        // A name after the word is what makes the line a declaration: `variant { … }` on its
        // own is a type expression, and `Enum([ … ])` is a call no keyword opens here.
        if !(is_variant || is_enum) || !self.nth(1).is_word() {
            return false;
        }
        let name = self
            .nth_token(1)
            .map(|token| self.src[token.start as usize..token.end as usize].to_string())
            .unwrap_or_default();
        let (what, written) = if is_variant {
            ("a variant", "variant { … }")
        } else {
            ("an enum", "Enum([ … ])")
        };
        self.error(format!(
            "{what} is a type, not a declaration: write `type {name} = {written}`"
        ));
        self.bump(out);
        if self.current().is_word() {
            self.bump_as(out, NAME);
        }
        self.skip_type_shape(out);
        true
    }

    /// Takes the group written after the name — the generics `V<T>` and the body `{ A, B }` —
    /// so a body that spans several lines is not read as the items that follow it.
    fn skip_type_shape(&mut self, out: &mut Vec<Element>) {
        loop {
            let close = match self.current() {
                LT => GT,
                L_BRACE => R_BRACE,
                L_BRACKET => R_BRACKET,
                L_PAREN => R_PAREN,
                _ => return,
            };
            let open = self.current();
            let mut depth = 0i32;
            while !self.at(EOF) {
                let kind = self.current();
                self.bump(out);
                if kind == open {
                    depth += 1;
                } else if kind == close {
                    depth -= 1;
                    if depth <= 0 {
                        break;
                    }
                }
            }
        }
    }
}
