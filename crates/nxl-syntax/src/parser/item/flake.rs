//! The flake block: `inputs`, `export`, the configurations it names and `homeUsers`.

use super::super::{Element, Mode, Parser, node};
use crate::kind::SyntaxKind::*;

impl Parser<'_> {
    /// `inputs { shared nixpkgs = flake("…"); source x = raw("…") }`.
    ///
    /// An entry's head is `shared? isolated? ("flake"|"source")?` before the name, so the two
    /// words are only qualifiers when a name follows them.
    pub(super) fn inputs_decl(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        self.expect(&mut children, L_BRACE);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            let mut entry = Vec::new();
            let mut head = Vec::new();
            if self.at_word("shared") || self.at_word("isolated") {
                self.bump(&mut head);
            }
            if self.at_word("flake") || self.at_word("source") {
                self.bump(&mut head);
            }
            if self.current().is_word() && self.nth(1) == EQ {
                self.bump_as(&mut head, NAME);
            }
            entry.push(node(INPUT_HEAD, head));
            if self.eat(&mut entry, EQ) {
                self.expr(&mut entry, Mode::NORMAL);
            }
            children.push(node(INPUT_ENTRY, entry));
            if !self.eat(&mut children, COMMA) {
                self.eat(&mut children, SEMICOLON);
            }
            self.guard(&mut children, before, "an input");
        }
        self.expect(&mut children, R_BRACE);
        out.push(node(INPUTS_DECL, children));
    }

    /// `flake { inputs { … }; description = …; systems = [ … ]; outputs = inputs => …; export …; let … }`.
    ///
    /// The body is a declaration block, not a record: `inputs`, `export` and `let` are
    /// statements, so a record's entry rule cannot read it.
    pub(super) fn flake_decl(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        self.expect(&mut children, L_BRACE);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            if self.at_word("export") {
                self.export_decl(&mut children);
            } else if self.at_word("inputs") && self.nth(1) == L_BRACE {
                self.inputs_decl(&mut children);
            } else if self.at(KW_LET) {
                let mut item = Vec::new();
                self.let_item(&mut item);
                children.push(node(LET_ITEM, item));
            } else if self.current().is_word() && self.nth(1) == EQ {
                // `description`, `systems`, `outputs`: a name and its value.
                let mut entry = Vec::new();
                self.bump_as(&mut entry, NAME);
                self.expect(&mut entry, EQ);
                self.expr(&mut entry, Mode::NORMAL);
                children.push(node(FLAKE_ENTRY, entry));
            } else {
                self.error_expected(
                    "`inputs`, `description`, `systems`, `outputs`, `export` or `let`",
                );
                self.bump(&mut children);
            }
            if !self.eat(&mut children, COMMA) {
                self.eat(&mut children, SEMICOLON);
            }
            self.guard(&mut children, before, "a flake item");
        }
        self.expect(&mut children, R_BRACE);
        out.extend(children);
    }

    /// `export packages from <path> { … }` and `export <slot> { … }` / `= <expr>`.
    ///
    /// The head names what is exported; a glob keeps its `/**` as a separate token, so the
    /// path is read as one path and the stars are kept beside it.
    pub(super) fn export_decl(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        let mut head = Vec::new();
        self.bump(&mut head);
        if self.current().is_word() {
            self.bump_as(&mut head, NAME);
        }
        // `export overlays.default = …`: the slot and the one entry it holds.
        if self.at(DOT) && self.nth(1).is_word() {
            self.bump(&mut head);
            self.bump_as(&mut head, NAME);
        }
        children.push(node(EXPORT_HEAD, head));
        if self.at_word("from") {
            let mut target = Vec::new();
            self.bump(&mut target);
            self.trivia(&mut target);
            // The glob is a path and its stars: `./packages/**` lexes as a path and two
            // stars, because a path may not hold them.
            while self.at(PATH_LIT) || self.at(STAR) || self.at(SLASH) {
                self.bump(&mut target);
            }
            children.push(node(EXPORT_TARGET_NODE, target));
            self.trivia(&mut children);
            if self.at(L_BRACE) {
                let mut options = Vec::new();
                self.export_options(&mut options);
                children.push(node(EXPORT_OPTIONS, options));
            }
        } else if self.eat(&mut children, EQ) {
            self.expr(&mut children, Mode::NORMAL);
        } else {
            self.trivia(&mut children);
            if self.at(L_BRACE) {
                self.record_expr(&mut children);
            }
        }
        out.push(node(EXPORT_DECL, children));
    }

    /// `{ alice = { mount …; args { … } } }`: one entry per user, each a body of items.
    fn home_users_block(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.expect(&mut children, L_BRACE);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            let mut entry = Vec::new();
            let mut head = Vec::new();
            // `for u in cfg.users { [u] = { … } }`: one body of items per element.
            if self.current() == KW_FOR {
                self.bump(&mut entry);
                self.trivia(&mut entry);
                let mut binding = Vec::new();
                if self.current().is_word() {
                    self.bump_as(&mut binding, NAME);
                }
                self.trivia(&mut entry);
                if self.at_word("in") {
                    self.bump(&mut entry);
                }
                self.expr(&mut entry, Mode::COND);
                entry.push(node(EXPORT_HEAD, binding));
                self.trivia(&mut entry);
                if self.at(L_BRACE) {
                    let mut body = Vec::new();
                    self.home_users_block(&mut body);
                    entry.extend(body);
                }
                children.push(node(CONFIG_ENTRY, entry));
                if !self.eat(&mut children, COMMA) {
                    self.eat(&mut children, SEMICOLON);
                }
                self.guard(&mut children, before, "a user");
                continue;
            }
            if self.at(L_BRACKET) {
                // `[u] = { … }`: the name is the variable the enclosing `for` binds.
                self.bump(&mut head);
                self.expr(&mut head, Mode::COND);
                self.expect(&mut head, R_BRACKET);
            } else if self.current().is_word() && self.nth(1) == EQ {
                self.bump_as(&mut head, NAME);
            }
            entry.push(node(EXPORT_HEAD, head));
            if self.eat(&mut entry, EQ) {
                self.trivia(&mut entry);
                if self.at(L_BRACE) {
                    let mut items = Vec::new();
                    self.export_options(&mut items);
                    entry.extend(items);
                }
            }
            children.push(node(CONFIG_ENTRY, entry));
            if !self.eat(&mut children, COMMA) {
                self.eat(&mut children, SEMICOLON);
            }
            self.guard(&mut children, before, "a user");
        }
        self.expect(&mut children, R_BRACE);
        out.push(node(CONFIGS_BLOCK, children));
    }

    /// The options of an export: `env = …`, `bind environments { … }`, `derive checks = …`.
    ///
    /// An entry's head is words rather than one name, so this is not a record: `derive
    /// checks` says which product is derived, and the pair is what the entry is called.
    pub(in crate::parser) fn export_options(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.expect(&mut children, L_BRACE);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            let mut entry = Vec::new();
            let mut head = Vec::new();
            // `for u in cfg.users { mount … }`: the body is repeated for every element, so
            // it becomes a `map` in the output rather than a splice.
            if self.at_word("for") || self.current() == KW_FOR {
                self.bump(&mut entry);
                self.trivia(&mut entry);
                if self.current().is_word() {
                    self.bump_as(&mut entry, NAME);
                }
                self.trivia(&mut entry);
                if self.at_word("in") {
                    self.bump(&mut entry);
                }
                self.expr(&mut entry, Mode::COND);
                self.trivia(&mut entry);
                if self.at(L_BRACE) {
                    let mut body = Vec::new();
                    self.export_options(&mut body);
                    entry.extend(body);
                }
                children.push(node(EXPORT_ENTRY, entry));
                if !self.eat(&mut children, COMMA) {
                    self.eat(&mut children, SEMICOLON);
                }
                self.guard(&mut children, before, "an export option");
                continue;
            }
            // `if pathExists(@/x) { mount @/x }`: the branch is taken while compiling, so the
            // items it holds are read here rather than at evaluation time.
            if self.at(KW_IF) {
                self.bump(&mut entry);
                self.expr(&mut entry, Mode::COND);
                self.trivia(&mut entry);
                if self.at(L_BRACE) {
                    let mut branch = Vec::new();
                    self.export_options(&mut branch);
                    entry.extend(branch);
                }
                children.push(node(EXPORT_ENTRY, entry));
                if !self.eat(&mut children, COMMA) {
                    self.eat(&mut children, SEMICOLON);
                }
                self.guard(&mut children, before, "an export option");
                continue;
            }
            // The head, decided by the word it starts with: `emit` is followed by a target
            // path, `derive`/`bind`/`all` by one more word, and anything else by dots.
            if self.at_word("import") && self.nth_is_word(1, "nix") {
                self.bump(&mut head);
                self.bump(&mut head);
            } else {
                self.bump(&mut head);
                let emit = words_are(&head, self.src, "emit");
                let pair = words_are(&head, self.src, "derive")
                    || words_are(&head, self.src, "bind")
                    || words_are(&head, self.src, "all");
                if pair && self.current().is_word() {
                    self.bump(&mut head);
                }
                loop {
                    if emit {
                        match self.current() {
                            DOT => {
                                self.bump(&mut head);
                                continue;
                            }
                            DOLLAR_L_BRACE => {
                                let mut segment = Vec::new();
                                self.bump(&mut segment);
                                self.expr(&mut segment, Mode::NORMAL);
                                self.expect(&mut segment, R_BRACE);
                                head.push(node(DYNAMIC_SEGMENT, segment));
                                continue;
                            }
                            _ => {}
                        }
                        if self.current().is_word() {
                            self.bump_as(&mut head, NAME);
                            continue;
                        }
                        break;
                    }
                    if self.at(DOT) && self.nth(1).is_word() {
                        self.bump(&mut head);
                        self.bump_as(&mut head, NAME);
                        continue;
                    }
                    break;
                }
            }
            let home_users = words_are(&head, self.src, "homeUsers");
            entry.push(node(EXPORT_HEAD, head));
            // `mount @/x`, `import nix inputs.y`: a value follows the words directly.
            if !self.at(EQ)
                && !self.at(PLUS_EQ)
                && !self.at(L_PAREN)
                && !self.at(L_BRACE)
                && !self.at_end(R_BRACE)
                && !self.at(COMMA)
                && !self.at(SEMICOLON)
            {
                self.expr(&mut entry, Mode::NORMAL);
                children.push(node(EXPORT_ENTRY, entry));
                if !self.eat(&mut children, COMMA) {
                    self.eat(&mut children, SEMICOLON);
                }
                self.guard(&mut children, before, "an export option");
                continue;
            }
            // `overlays += [ … ]`: the same entry as `overlays = [ … ]`, appended to instead
            // of replacing.
            if self.eat(&mut entry, PLUS_EQ) {
                self.expr(&mut entry, Mode::NORMAL);
            } else if self.eat(&mut entry, EQ) {
                self.expr(&mut entry, Mode::NORMAL);
            } else {
                self.trivia(&mut entry);
                // `homeUsers(useGlobalPkgs = true) { … }`: the arguments first, the body next.
                if self.at(L_PAREN) {
                    self.expect(&mut entry, L_PAREN);
                    loop {
                        self.trivia(&mut entry);
                        if self.at_end(R_PAREN) {
                            break;
                        }
                        let before = self.pos;
                        let mut argument = Vec::new();
                        self.attr_path(&mut argument);
                        if self.eat(&mut argument, EQ) {
                            self.expr(&mut argument, Mode::NORMAL);
                        }
                        entry.push(node(RECORD_ENTRY, argument));
                        if !self.eat(&mut entry, COMMA) {
                            self.eat(&mut entry, SEMICOLON);
                        }
                        self.guard(&mut entry, before, "an argument");
                    }
                    let mut parens = Vec::new();
                    self.expect(&mut parens, R_PAREN);
                    entry.extend(parens);
                }
                self.trivia(&mut entry);
                if self.at(L_BRACE) && home_users {
                    self.home_users_block(&mut entry);
                } else if self.at(L_BRACE) {
                    self.record_expr(&mut entry);
                }
            }
            children.push(node(EXPORT_ENTRY, entry));
            if !self.eat(&mut children, COMMA) {
                self.eat(&mut children, SEMICOLON);
            }
            self.guard(&mut children, before, "an export option");
        }
        self.expect(&mut children, R_BRACE);
        out.push(node(EXPORT_OPTIONS, children));
    }
}

/// Whether a head node's words spell one name.
/// Whether the words already read for a head spell one of them.
fn words_are(head: &[Element], source: &str, word: &str) -> bool {
    head.iter().any(|element| match element {
        Element::Token { start, end, .. } => &source[*start as usize..*end as usize] == word,
        Element::Node(_) => false,
    })
}
