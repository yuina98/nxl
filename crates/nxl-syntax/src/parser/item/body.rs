//! A body's statements: the option block, `emit`, `poset`, and a package's sections.

use super::super::{Element, Mode, Parser, node};
use crate::kind::SyntaxKind;
use crate::kind::SyntaxKind::*;

impl Parser<'_> {
    pub(in crate::parser) fn body(&mut self, out: &mut Vec<Element>) {
        loop {
            self.trivia(out);
            if self.at_end(R_BRACE) {
                return;
            }
            let before = self.pos;
            let item = self.body_item();
            out.push(item);
            // The loop promises progress; an item that takes nothing would not end.
            debug_assert!(self.pos > before, "body item consumed no token");
            if self.pos == before {
                self.error_expected("a body item");
                self.bump(out);
            }
        }
    }

    fn body_item(&mut self) -> Element {
        let mut children = Vec::new();
        self.attrs(&mut children);
        // A section of a package body, written as a block or as one dotted line:
        // `meta { … }`, `build.patches += [ … ]`, `deps.tool += [ … ]`.
        if let Some(kind) = self.section_item(&mut children) {
            return node(kind, children);
        }
        // Build items are legal in any body: whether they fit is decided by the effect
        // the enclosing module handles, not by which keyword opened the body.
        if let Some(kind) = self.build_item(&mut children) {
            return node(kind, children);
        }
        // `name = expr`: a value the rest of the body reads, the same as `let name = expr`.
        // A statement keyword is never a name: `emit = 1` names no target, and reading it as
        // an assignment would put a `let emit = …` in the product.
        if self.current().is_word() && self.nth(1) == EQ && !self.names_an_item(0) {
            self.bump_as(&mut children, NAME);
            self.bump(&mut children);
            self.expr(&mut children, Mode::NORMAL);
            return node(ASSIGN_ITEM, children);
        }
        let kind = match self.current() {
            KW_LET => {
                self.let_item(&mut children);
                LET_ITEM
            }
            KW_OPTIONS | KW_PRIVATE => {
                self.options_block(&mut children);
                OPTIONS_BLOCK
            }
            KW_IMPORTS => {
                self.bump(&mut children);
                self.expr(&mut children, Mode::NORMAL);
                IMPORTS_ITEM
            }
            // `mount ./modules/**`: every module under a directory, named explicitly. The
            // stars are kept beside the path because a path may not hold them.
            KW_MOUNT => {
                self.bump(&mut children);
                self.trivia(&mut children);
                if self.at(PATH_LIT) {
                    self.bump(&mut children);
                    while self.at(STAR) || self.at(SLASH) {
                        self.bump(&mut children);
                    }
                } else {
                    // `mount import(@/modules/x.nxl)({ … })`: a module computed rather than
                    // named by a path, so the operand is read as the expression it is.
                    self.expr(&mut children, Mode::NORMAL);
                }
                MOUNT_ITEM
            }
            KW_EMIT => {
                self.emit_item(&mut children);
                EMIT_ITEM
            }
            KW_USE => {
                self.use_item(&mut children);
                USE_ITEM
            }
            KW_ASSERT => {
                self.assert_item(&mut children);
                ASSERT_ITEM
            }
            KW_IMPORT if self.nth(1) == STRING || self.nth(1) == PATH_LIT => {
                self.import_decl(&mut children);
                IMPORT_DECL
            }
            // An adapter names the shape of its abstract member:
            // `type ServiceUnit = { … }`.
            KW_TYPE => {
                self.type_alias(&mut children);
                TYPE_ALIAS
            }
            // A body reads the same mistake: a variant or an enum named where a declaration
            // goes is a type, and the diagnostic at the word is all it needs.
            _ if self.misplaced_type_decl(&mut children) => MISPLACED_TYPE_DECL,
            EOF | R_BRACE => {
                self.error_expected("a body item");
                ITEM
            }
            _ => {
                self.expr(&mut children, Mode::NORMAL);
                EXPR_ITEM
            }
        };
        node(kind, children)
    }

    fn build_item(&mut self, out: &mut Vec<Element>) -> Option<SyntaxKind> {
        let kind = if let Some(name) = self.top_field() {
            // `version = …`, `src = …`, `pname = …`, `builder = …`: an item the package is,
            // written at the top of the body with no section around it.
            self.bump_as(out, NAME);
            self.bump(out);
            let _ = name;
            self.expr(out, Mode::NORMAL);
            TOP_FIELD
        } else if self.at_word("phase") {
            self.phase_item(out);
            PHASE_ITEM
        } else if self.at_word("from") {
            self.from_item(out);
            FROM_ITEM
        } else if self.at_word("main") {
            // `main = "f2-session"`
            self.bump(out);
            self.expect(out, EQ);
            self.expr(out, Mode::NORMAL);
            MAIN_ITEM
        } else if self.at_word("run") {
            self.bump(out);
            self.expr(out, Mode::NORMAL);
            RUN_ITEM
        } else if self.at_word("before") || self.at_word("after") {
            self.bump(out);
            self.expr(out, Mode::NORMAL);
            ORDER_ITEM
        } else {
            return None;
        };
        Some(kind)
    }

    /// The words that name a section of a package body.
    const SECTIONS: &'static [&'static str] =
        &["meta", "args", "build", "deps", "tests", "passthru"];

    /// The words that name something a package is, written at the top of the body.
    const TOP_FIELDS: &'static [&'static str] = &["pname", "version", "src", "builder"];

    /// `<section> { … }` or `<section>.<path> <op> <value>`.
    fn section_item(&mut self, out: &mut Vec<Element>) -> Option<SyntaxKind> {
        if !Self::SECTIONS.contains(&self.current_text()) || !self.current().is_word() {
            return None;
        }
        let kind = match self.nth(1) {
            L_BRACE => {
                self.bump_as(out, NAME);
                self.section_block(out);
                SECTION_BLOCK
            }
            DOT => {
                self.bump_as(out, NAME);
                self.bump(out);
                self.attr_path(out);
                if !self.update_op(out) {
                    self.error_expected("`=`, `+=`, `-=` or `&=`");
                }
                self.expr(out, Mode::NORMAL);
                SECTION_SHORTHAND
            }
            _ => return None,
        };
        Some(kind)
    }

    /// `deps { tool += [ … ] }`: one entry per name, each written as a name and what it does
    /// with the value beside it.
    fn section_block(&mut self, out: &mut Vec<Element>) {
        self.expect(out, L_BRACE);
        loop {
            self.trivia(out);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            let mut entry = Vec::new();
            self.attr_path(&mut entry);
            if self.update_op(&mut entry) {
                self.expr(&mut entry, Mode::NORMAL);
            }
            out.push(node(SECTION_ENTRY, entry));
            if !self.eat(out, COMMA) {
                self.eat(out, SEMICOLON);
            }
            self.guard(out, before, "a section entry");
        }
        self.expect(out, R_BRACE);
    }

    /// `=`, `+=`, `-=` or `&=`: what an entry does with the value it names.
    fn update_op(&mut self, out: &mut Vec<Element>) -> bool {
        match self.current() {
            EQ | PLUS_EQ | MINUS_EQ | AMP_EQ => {
                self.bump(out);
                true
            }
            _ => false,
        }
    }

    /// A name a package is: `version`, `src`, `pname`, `builder`, each written with `=`.
    fn top_field(&self) -> Option<&'static str> {
        if !self.current().is_word() || self.nth(1) != EQ {
            return None;
        }
        Self::TOP_FIELDS
            .iter()
            .copied()
            .find(|name| self.current_text() == *name)
    }

    fn phase_item(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        // `phase raw build { … }`: the phase is written whole, with no `runHook` around it.
        // `raw` is an ordinary word, so a phase that is named `raw` keeps its block.
        if self.at_word("raw") && self.nth(1).is_word() {
            self.bump(out);
        }
        self.attr_path(out);
        if self.at(L_BRACE) {
            self.block_expr(out);
        }
    }

    fn from_item(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        // `from prev.x { … }` transforms a named attribute; `from expr` takes a derivation
        // the body already holds. `from = expr` is the old spelling and is still read.
        if self.eat(out, EQ) {
            self.expr(out, Mode::NORMAL);
            return;
        }
        if self.path_then_brace() {
            self.attr_path(out);
            self.block_expr(out);
            return;
        }
        self.expr(out, Mode::NORMAL);
    }

    pub(in crate::parser) fn from_clause(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        if self.at(EQ) {
            self.bump(out);
            self.expr(out, Mode::NORMAL);
            return;
        }
        self.attr_path(out);
    }

    pub(super) fn let_item(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        self.pattern(out);
        if self.eat(out, COLON) {
            self.ty(out);
        }
        self.expect(out, EQ);
        self.expr(out, Mode::NORMAL);
        // A `;` after a binding is allowed, as in the language this compiles to.
        self.eat(out, SEMICOLON);
    }

    fn options_block(&mut self, out: &mut Vec<Element>) {
        if self.at(KW_PRIVATE) {
            self.bump(out);
        }
        self.bump(out);
        self.expect(out, L_BRACE);
        self.option_fields(out);
        self.expect(out, R_BRACE);
    }

    fn option_fields(&mut self, out: &mut Vec<Element>) {
        loop {
            self.trivia(out);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            // `options { a: Int = 1, b: Str = "x" }`: the fields are separated by newlines,
            // so a comma is a mistake on its own. Reporting it here keeps the next field
            // readable instead of turning one comma into four errors.
            if self.at(COMMA) || self.at(SEMICOLON) {
                let found = self.found();
                self.error(format!(
                    "option fields are separated by newlines, not {found}"
                ));
                self.bump(out);
                continue;
            }
            // `private options { … }`: the same block the module body takes, nested. It adds
            // no prefix, so its fields are keyed where the enclosing block's are, and the
            // flag reaches them the way the body-level one does.
            if self.at(KW_PRIVATE) && self.nth(1) == KW_OPTIONS && self.nth(2) == L_BRACE {
                let mut group = Vec::new();
                self.bump(&mut group);
                self.bump(&mut group);
                self.expect(&mut group, L_BRACE);
                self.option_fields(&mut group);
                self.expect(&mut group, R_BRACE);
                out.push(node(OPTION_GROUP, group));
                continue;
            }
            if self.current().is_word()
                && (self.nth(1) == L_BRACE || (self.nth(1) == DOT && self.path_then_brace()))
            {
                // `settings { port: Port = 5188 }` and `hardware.monitors { … }`: a group of
                // options under one prefix.
                let mut group = Vec::new();
                self.attr_path(&mut group);
                self.expect(&mut group, L_BRACE);
                self.option_fields(&mut group);
                self.expect(&mut group, R_BRACE);
                out.push(node(OPTION_GROUP, group));
                continue;
            }
            let mut children = Vec::new();
            self.attrs(&mut children);
            self.expect_name(&mut children);
            self.expect(&mut children, COLON);
            self.ty(&mut children);
            if self.eat(&mut children, EQ) {
                self.expr(&mut children, Mode::NORMAL);
            }
            while self.at(KW_ASSERT) {
                let mut clause = Vec::new();
                self.bump(&mut clause);
                self.expr(&mut clause, Mode::COND);
                if self.eat(&mut clause, KW_ELSE) {
                    self.expr(&mut clause, Mode::NORMAL);
                }
                children.push(node(ASSERT_CLAUSE, clause));
            }
            out.push(node(OPTION_FIELD, children));
            self.guard(out, before, "an option field");
        }
    }

    fn emit_item(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        // `emit` names a place and a value; without the place there is nothing to write, and
        // reading it as a binding would put a `let emit = …` in the product.
        if self.at(EQ) || self.at(PLUS_EQ) {
            self.error_expected("a target path after `emit`");
            // The operator is kept inside the item, so the tree carries one malformed `emit`
            // rather than an error node that reports the same mistake again.
            self.bump(out);
            self.skip_to_end_of_line(out);
            return;
        }
        // The target is parsed as an expression so that an adapter call can follow:
        // `emit Host.service("forgejo", …)`. When `=` or `+=` follows, the target is a path
        // and lowering reads it as one.
        self.expr(out, Mode::COND);
        if self.at(EQ) {
            self.bump(out);
            self.expr(out, Mode::NORMAL);
        } else if self.at(PLUS_EQ) {
            self.bump(out);
            if self.at(L_BRACE) && self.nth_is_word(1, "value") {
                self.poset_block(out);
            } else {
                self.expr(out, Mode::NORMAL);
            }
        } else if self.at(L_BRACE) {
            self.record_expr(out);
        }
    }

    fn poset_block(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.expect(&mut children, L_BRACE);
        if self.at_word("value") {
            self.bump(&mut children);
            self.expect(&mut children, EQ);
            self.expr(&mut children, Mode::NORMAL);
        } else {
            self.error_expected("`value`");
        }
        // `;` and `,` separate the entries, and whitespace does too.
        self.poset_separators(&mut children);
        if self.at_word("id") {
            self.bump(&mut children);
            self.expect(&mut children, EQ);
            self.expr(&mut children, Mode::NORMAL);
            self.poset_separators(&mut children);
        }
        while self.at_word("before") || self.at_word("after") {
            self.bump(&mut children);
            if self.eat(&mut children, EQ) {
                // `after = [...]` reads the same as `after [...]`.
            }
            self.expr(&mut children, Mode::NORMAL);
            self.poset_separators(&mut children);
        }
        self.expect(&mut children, R_BRACE);
        out.push(node(POSET_BLOCK, children));
    }

    /// The separators a block of entries allows: `;`, `,`, or nothing at all.
    fn poset_separators(&mut self, out: &mut Vec<Element>) {
        loop {
            let before = self.pos;
            self.eat(out, SEMICOLON);
            self.eat(out, COMMA);
            self.trivia(out);
            if self.pos == before {
                return;
            }
        }
    }

    fn use_item(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        // `use ./cargo.nxl { … }`: the file the module is declared in, named at the use site.
        if self.at(PATH_LIT) {
            self.bump(out);
        } else {
            self.attr_path(out);
        }
        if self.at(LT) {
            self.type_args(out);
        }
        if self.at(L_BRACE) {
            self.record_expr(out);
        } else if self.value_after_use() {
            // `use App spec`: the grammar takes only the record here, so `spec` would be
            // read as the next item and the fields it holds would be dropped.
            self.error("a `use` takes its fields as the record written here: `use Name { … }`");
        }
    }

    /// Whether the next token starts a value on the same line, which is the shape
    /// `use Name spec`. A section head (`meta { … }`, `build.x = …`) or another item opens
    /// its own statement and is not read as the record.
    fn value_after_use(&self) -> bool {
        let Some(next) = self.nth_token(0) else {
            return false;
        };
        let previous_end = self.tokens[..self.pos]
            .iter()
            .rev()
            .find(|token| !token.kind.is_trivia())
            .map(|token| token.end)
            .unwrap_or(0);
        if self.src[previous_end as usize..next.start as usize].contains('\n') {
            return false;
        }
        match next.kind {
            INT | FLOAT | STRING | PATH_LIT | L_PAREN | L_BRACKET | KW_TRUE | KW_FALSE
            | KW_NULL => true,
            kind if kind.is_word() => {
                !self.names_an_item(0) && !matches!(self.nth(1), L_BRACE | EQ | DOT)
            }
            _ => false,
        }
    }

    /// `build { dontUnpack postInstall "…" }`: the builder's attributes, each a name and an
    /// optional value. A name with no value is `true`, which is how a flag reads.
    fn assert_item(&mut self, out: &mut Vec<Element>) {
        self.bump(out);
        self.expr(out, Mode::COND);
        if self.eat(out, KW_ELSE) {
            self.expr(out, Mode::NORMAL);
        }
    }

    /// Whether the token at `n` names an item rather than a value. These keywords open a
    /// statement, so none of them can be an assignment target.
    fn names_an_item(&self, n: usize) -> bool {
        matches!(
            self.nth(n),
            KW_LET
                | KW_IF
                | KW_FOR
                | KW_EMIT
                | KW_USE
                | KW_OPTIONS
                | KW_PRIVATE
                | KW_MOUNT
                | KW_IMPORTS
                | KW_ASSERT
        )
    }

    /// True when the dotted name starting here is followed by `{`, which a group needs
    /// in order to be told from a field that happens to have a dotted name.
    fn path_then_brace(&self) -> bool {
        let mut index = 0;
        loop {
            if !self.nth(index).is_word() {
                return false;
            }
            match self.nth(index + 1) {
                L_BRACE => return true,
                DOT => index += 2,
                _ => return false,
            }
        }
    }
}
