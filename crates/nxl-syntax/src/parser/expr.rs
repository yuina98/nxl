//! Expression productions.

use super::{Element, Mode, ParseError, Parser, constructor_call, node};
use crate::kind::SyntaxKind;
use crate::kind::SyntaxKind::*;

impl Parser<'_> {
    // ---------------------------------------------------------------- expressions

    pub(super) fn expr(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.level_pipe(out, mode);
    }

    fn fold_left(
        &mut self,
        out: &mut Vec<Element>,
        mode: Mode,
        ops: &[SyntaxKind],
        next: fn(&mut Self, &mut Vec<Element>, Mode),
    ) {
        let start = out.len();
        next(self, out, mode);
        loop {
            if !ops.contains(&self.current()) || !self.continues() {
                return;
            }
            let mut children = out.split_off(start);
            self.bump(&mut children);
            next(self, &mut children, mode);
            out.push(node(BINARY_EXPR, children));
        }
    }

    fn level_pipe(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.fold_left(out, mode, &[PIPE_GT], Self::level_ascribe);
    }

    fn level_ascribe(&mut self, out: &mut Vec<Element>, mode: Mode) {
        let start = out.len();
        self.level_range(out, mode);
        while self.at(COLON_COLON) && self.continues() {
            let mut children = out.split_off(start);
            self.bump(&mut children);
            self.ty(&mut children);
            out.push(node(ASCRIPTION_EXPR, children));
        }
    }

    /// `1..65535` is a value in a refinement, so `..` is an operator rather than syntax of
    /// its own; it binds looser than arithmetic so `1 + 1..n` reads as `(1 + 1)..n`.
    fn level_range(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.fold_left(out, mode, &[DOT_DOT], Self::level_or);
    }

    fn level_or(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.fold_left(out, mode, &[PIPE_PIPE], Self::level_and);
    }

    fn level_and(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.fold_left(out, mode, &[AMP_AMP], Self::level_cmp);
    }

    fn level_cmp(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.fold_left(
            out,
            mode,
            &[EQ_EQ, NOT_EQ, LTE, GTE, LT, GT],
            Self::level_sum,
        );
    }

    fn level_sum(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.fold_left(
            out,
            mode,
            &[PLUS, MINUS, PLUS_PLUS, AMP],
            Self::level_product,
        );
    }

    fn level_product(&mut self, out: &mut Vec<Element>, mode: Mode) {
        let start = out.len();
        self.level_coalesce(out, mode);
        loop {
            // `mod` is a word rather than a keyword, so it is an operator only where an
            // operand already ended and another one follows; anywhere else it stays a name.
            let word = self.at_word("mod");
            if !(self.at(STAR) || self.at(SLASH) || word) || !self.continues() {
                return;
            }
            let mut children = out.split_off(start);
            if word {
                self.bump_as(&mut children, MOD);
            } else {
                self.bump(&mut children);
            }
            self.level_coalesce(&mut children, mode);
            out.push(node(BINARY_EXPR, children));
        }
    }

    fn level_coalesce(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.fold_left(out, mode, &[QUESTION_QUESTION], Self::level_unary);
    }

    fn level_has_attr(&mut self, out: &mut Vec<Element>, mode: Mode) {
        let start = out.len();
        self.level_postfix(out, mode);
        while self.at(QUESTION) && self.continues() {
            let mut children = out.split_off(start);
            self.bump(&mut children);
            self.attr_path(&mut children);
            out.push(node(BINARY_EXPR, children));
        }
    }

    fn level_unary(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.trivia(out);
        let mut ops = Vec::new();
        while self.at(BANG) || self.at(MINUS) {
            self.bump(&mut ops);
        }
        let mut operand = Vec::new();
        self.level_has_attr(&mut operand, mode);
        if ops.is_empty() {
            out.extend(operand);
        } else {
            ops.extend(operand);
            out.push(node(UNARY_EXPR, ops));
        }
    }

    fn level_postfix(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.trivia(out);
        let start = out.len();
        self.primary(out, mode);
        loop {
            if !self.continues() {
                return;
            }
            match self.current() {
                DOT => {
                    let mut children = out.split_off(start);
                    self.bump(&mut children);
                    if self.at(L_BRACKET) {
                        // `pkgs.[neovim, helix]`: several attributes read at once.
                        self.bump(&mut children);
                        loop {
                            self.trivia(&mut children);
                            if self.at_end(R_BRACKET) {
                                break;
                            }
                            let before = self.pos;
                            self.path_segment(&mut children);
                            self.eat(&mut children, COMMA);
                            self.guard(&mut children, before, "an attribute name");
                        }
                        self.expect(&mut children, R_BRACKET);
                        out.push(node(BATCH_SELECT_EXPR, children));
                    } else {
                        self.path_segment(&mut children);
                        out.push(node(FIELD_EXPR, children));
                    }
                }
                L_PAREN => {
                    let mut children = out.split_off(start);
                    let constructor = is_constructor_name(&children, self.src);
                    self.args(&mut children);
                    out.push(if constructor {
                        constructor_call(CALL_EXPR, children)
                    } else {
                        node(CALL_EXPR, children)
                    });
                }
                // `xs[0]` reads one element; the `[` has to sit on the expression's own line.
                // A `[` that starts a line begins an item instead: `let a = 1` above
                // `[ a, 2 ]` is a declaration and a value, not an index into `1`.
                L_BRACKET if !mode.no_index && self.same_line_as_previous() => {
                    let mut children = out.split_off(start);
                    self.bump(&mut children);
                    self.expr(&mut children, Mode::COND);
                    self.expect(&mut children, R_BRACKET);
                    out.push(node(INDEX_EXPR, children));
                }
                // A record after a name or a call is that expression's last argument
                // (`track("x") { … }`, `githubBranchHead { … }`). After a block it starts the
                // next item: `{ let … } { a = 1 }` is a block and then a record, and reading
                // it as an argument would swallow the second.
                // `host("x86_64-linux") { … }`: the block is the spec's body.
                L_BRACE if is_constructor_call(out.get(start)) => {
                    let mut children = out.split_off(start);
                    let mut body = Vec::new();
                    self.export_options(&mut body);
                    children.extend(body);
                    out.push(node(HOST_EXPR, children));
                }
                L_BRACE
                    if mode.trailing_record
                        && !mode.no_brace
                        && self.same_line_as_previous()
                        && !matches!(out.get(start), Some(Element::Node(tree)) if tree.kind == BLOCK_EXPR) =>
                {
                    let mut children = out.split_off(start);
                    self.record_expr(&mut children);
                    out.push(node(CALL_EXPR, children));
                }
                _ => return,
            }
        }
    }

    fn primary(&mut self, out: &mut Vec<Element>, mode: Mode) {
        self.trivia(out);
        if self.at(AT) {
            // `version = @inline track("1.0.4") { … }`: an attribute annotates the value
            // that follows it, not only a declaration.
            let mut children = Vec::new();
            self.attrs(&mut children);
            self.expr(&mut children, mode);
            out.push(node(ATTRIBUTED_EXPR, children));
            return;
        }
        // `env { base = …; overlays = [ … ] }`: a package set as a value.
        if self.at_word("env") && self.nth(1) == L_BRACE {
            let mut children = Vec::new();
            self.bump(&mut children);
            self.export_options(&mut children);
            out.push(node(ENV_EXPR, children));
            return;
        }
        // `matches /^[a-z]+$/`: the pattern follows the word without parentheses, because a
        // regular expression is not an argument a reader would bracket.
        if self.at_word("matches") && self.nth(1) == REGEX {
            let mut children = Vec::new();
            let mut callee = Vec::new();
            self.bump(&mut callee);
            children.push(node(NAME_REF, callee));
            self.trivia(&mut children);
            let mut pattern = Vec::new();
            self.bump(&mut pattern);
            children.push(node(REGEX_EXPR, pattern));
            out.push(node(CALL_EXPR, children));
            return;
        }
        // `pipe value { f; g }`: the block form of `|>`. The word is not a keyword, so a name
        // that happens to be spelled `pipe` is read as a name wherever no block follows it.
        if self.at_word("pipe") && self.starts_a_term(1) && self.pipe_form_ahead() {
            self.pipe_expr(out);
            return;
        }
        match self.current() {
            REGEX => {
                let mut children = Vec::new();
                self.bump(&mut children);
                out.push(node(REGEX_EXPR, children));
            }
            INT | FLOAT | STRING | KW_TRUE | KW_FALSE | KW_NULL => {
                let mut children = Vec::new();
                self.bump(&mut children);
                out.push(node(LITERAL, children));
            }
            PATH_LIT => {
                let mut children = Vec::new();
                self.bump(&mut children);
                out.push(node(PATH_EXPR, children));
            }
            // Keyword-headed forms come before the word arm: a keyword is a word, so the
            // word arm would otherwise read `if`/`match`/`using` as a name.
            KW_IF => self.if_expr(out),
            KW_FOR => self.for_expr(out),
            // `match` is also an ordinary name in the tree (`builtins.map(match => …)`), so
            // the keyword form is taken only where a matched value can start.
            KW_MATCH if self.starts_a_term(1) => self.match_expr(out),
            KW_QUOTE => self.quote_expr(out),
            // `package { … }`: the body of a package, where a value is expected. The guard
            // is what keeps `package` a name elsewhere: a record key, a lambda parameter, a
            // value read out of a scope.
            KW_PACKAGE if self.starts_a_package_value() => self.package_expr(out),
            KW_USING => self.using_expr(out),
            L_PAREN => self.paren_or_lambda(out),
            L_BRACE if !mode.no_brace => {
                if self.opens_a_block() {
                    self.block_expr(out);
                } else {
                    self.record_expr(out);
                }
            }
            // `if cond { … }`: in a header the brace opens the body, so it ends the
            // condition rather than starting a record.
            L_BRACE => {}
            L_BRACKET => self.list_expr(out),
            kind if kind.is_word() => {
                if self.nth(1) == FAT_ARROW {
                    let mut children = Vec::new();
                    self.bump_as(&mut children, NAME);
                    self.bump(&mut children);
                    self.expr(&mut children, Mode::NORMAL);
                    out.push(node(LAMBDA_EXPR, children));
                } else {
                    let mut children = Vec::new();
                    self.bump_as(&mut children, NAME_REF);
                    out.push(node(NAME_REF, children));
                }
            }
            EOF | R_BRACE => {
                self.error_expected("an expression");
            }
            _ => {
                self.error_expected("an expression");
                let mut children = Vec::new();
                self.bump(&mut children);
                out.extend(children);
            }
        }
    }

    /// `package from <path>? { … }`: the body a package is made of, written as a value.
    ///
    /// The `from` clause and `as overlay` are read here as well, so the elaboration can say
    /// why a value is not a place to publish rather than leaving a syntax error behind.
    fn package_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        // A value has no name, so a name here is reported and kept as one: the body after
        // it still parses, and the reader learns the rule from the message rather than from
        // an `expected {` in the middle of the body.
        if !self.at(L_BRACE) && !self.at_word("from") && !self.at_word("as") {
            if let Some(token) = self.nth_token(0) {
                self.errors.push(ParseError::new(
                    token.start,
                    token.end,
                    "a package used as a value has no name: write `package { … }`, and the value it is bound to says what it is",
                ));
            }
            self.bump_as(&mut children, NAME);
        }
        if self.at_word("from") {
            self.from_clause(&mut children);
        }
        self.overlay_clause(&mut children);
        self.expect(&mut children, L_BRACE);
        self.body(&mut children);
        self.expect(&mut children, R_BRACE);
        // `package { … } as overlay`: the clause is read after the body as well, so the
        // refusal names the rule instead of leaving a word behind.
        self.overlay_clause(&mut children);
        out.push(node(PACKAGE_EXPR, children));
    }

    /// Whether the `package` here begins a value: a body, a `from` clause, an `as overlay`
    /// clause, or a name and then a body, which only a declaration may write.
    fn starts_a_package_value(&self) -> bool {
        matches!(self.nth(1), L_BRACE)
            || self.nth_is_word(1, "from")
            || self.nth_is_word(1, "as")
            || self.nth(2) == L_BRACE
    }

    /// `as overlay`, which only a declaration may be.
    pub(super) fn overlay_clause(&mut self, out: &mut Vec<Element>) {
        if self.at_word("as") && self.nth_is_word(1, "overlay") {
            self.bump(out);
            self.bump_as(out, NAME);
        }
    }

    fn paren_or_lambda(&mut self, out: &mut Vec<Element>) {
        if self.lambda_ahead() {
            let mut children = Vec::new();
            self.params(&mut children);
            self.expect(&mut children, FAT_ARROW);
            self.expr(&mut children, Mode::NORMAL);
            out.push(node(LAMBDA_EXPR, children));
        } else {
            let mut children = Vec::new();
            self.bump(&mut children);
            self.expr(&mut children, Mode::NORMAL);
            self.expect(&mut children, R_PAREN);
            out.push(node(PAREN_EXPR, children));
        }
    }

    fn lambda_ahead(&self) -> bool {
        let mut depth = 0usize;
        for (index, token) in self.tokens.iter().enumerate().skip(self.pos) {
            if token.kind.is_trivia() {
                continue;
            }
            match token.kind {
                L_PAREN => depth += 1,
                R_PAREN => {
                    depth -= 1;
                    if depth == 0 {
                        return self
                            .tokens
                            .iter()
                            .skip(index + 1)
                            .find(|token| !token.kind.is_trivia())
                            .is_some_and(|token| token.kind == FAT_ARROW);
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// `pipe value { f; g }`: one step per line, and each step hands the value on.
    fn pipe_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        // The head is read like an `if` condition, so the `{` after it opens the steps rather
        // than being a record the head is applied to.
        self.expr(&mut children, Mode::COND);
        self.expect(&mut children, L_BRACE);
        let outer = std::mem::replace(&mut self.step_depth, Some(self.depth));
        let mut steps = Vec::new();
        loop {
            self.trivia(&mut steps);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            // A step is an expression like any other; `step_depth` is what ends it at its line.
            self.expr(&mut steps, Mode::NORMAL);
            // A step ends where its line does, so the semicolon is optional.
            self.eat(&mut steps, SEMICOLON);
            self.guard(&mut steps, before, "a step");
        }
        self.step_depth = outer;
        children.push(node(PIPE_STEP_LIST, steps));
        self.expect(&mut children, R_BRACE);
        out.push(node(PIPE_EXPR, children));
    }

    /// Whether `pipe` here begins the block form: a value, and then the `{` that opens the
    /// steps. The head is read and the attempt discarded, so a name spelled `pipe` keeps its
    /// meaning and no parse error is left behind by the look.
    fn pipe_form_ahead(&mut self) -> bool {
        let saved = (self.pos, self.errors.len(), self.depth);
        let mut head = Vec::new();
        self.bump(&mut head);
        let first = self.nth_token(0).map(|token| token.start);
        self.expr(&mut head, Mode::COND);
        // A head that consumed nothing is not a head: the `{` then opens something else, and
        // `pipe` is read as the name it is.
        let consumed = self.nth_token(0).map(|token| token.start) != first;
        let opens_steps = consumed && self.at(L_BRACE);
        self.pos = saved.0;
        self.errors.truncate(saved.1);
        self.depth = saved.2;
        opens_steps
    }

    pub(super) fn args(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_PAREN) {
                break;
            }
            let before = self.pos;
            self.expr(&mut children, Mode::NORMAL);
            self.eat(&mut children, COMMA);
            self.guard(&mut children, before, "an argument");
        }
        self.expect(&mut children, R_PAREN);
        out.push(node(ARG_LIST, children));
    }

    pub(super) fn params(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.expect(&mut children, L_PAREN);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_PAREN) {
                break;
            }
            let before = self.pos;
            let mut param = Vec::new();
            match self.current() {
                DOT_DOT_DOT => self.bump(&mut param),
                L_BRACE | L_BRACKET => {
                    self.pattern(&mut param);
                    if self.eat(&mut param, COLON) {
                        self.ty(&mut param);
                    }
                }
                kind if kind.is_word() => {
                    self.bump_as(&mut param, NAME);
                    if self.eat(&mut param, COLON) {
                        self.ty(&mut param);
                    }
                }
                _ => {
                    self.error_expected("a parameter");
                    self.bump(&mut param);
                }
            }
            children.push(node(PARAM, param));
            self.eat(&mut children, COMMA);
            self.guard(&mut children, before, "a parameter");
        }
        self.expect(&mut children, R_PAREN);
        out.push(node(PARAM_LIST, children));
    }

    pub(super) fn record_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.expect(&mut children, L_BRACE);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            let mut entry = Vec::new();
            if self.at(KW_TYPE) && self.nth(1).is_word() && self.nth(2) == EQ {
                self.bump(&mut entry);
                self.bump_as(&mut entry, NAME);
                self.bump(&mut entry);
                self.ty(&mut entry);
            } else {
                self.attr_path(&mut entry);
                if self.eat(&mut entry, EQ) {
                    self.expr(&mut entry, Mode::NORMAL);
                }
            }
            children.push(node(RECORD_ENTRY, entry));
            if !self.eat(&mut children, COMMA) {
                self.eat(&mut children, SEMICOLON);
            }
            self.guard(&mut children, before, "a record entry");
        }
        self.expect(&mut children, R_BRACE);
        out.push(node(RECORD_EXPR, children));
    }

    pub(super) fn block_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.expect(&mut children, L_BRACE);
        self.body(&mut children);
        self.expect(&mut children, R_BRACE);
        out.push(node(BLOCK_EXPR, children));
    }

    fn list_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_BRACKET) {
                break;
            }
            let before = self.pos;
            self.expr(&mut children, Mode::NORMAL);
            self.eat(&mut children, COMMA);
            self.guard(&mut children, before, "a list element");
        }
        self.expect(&mut children, R_BRACKET);
        out.push(node(LIST_EXPR, children));
    }

    fn branch(&mut self, out: &mut Vec<Element>) {
        if self.at(L_BRACE) {
            self.block_expr(out);
        } else {
            self.expr(out, Mode::NORMAL);
        }
    }

    fn if_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        let keyword = self.nth_token(0).map(|token| (token.start, token.end));
        self.bump(&mut children);
        self.expr(&mut children, Mode::COND);
        // `if c then 1 else 2` is the form of another language: a branch is a block. Saying
        // so here, on the `if`, and then reading the two branches keeps the `then` from being
        // taken for the then-branch, which would push the rest of the line into the file as
        // items of its own.
        if self.at_word("then") {
            if let Some((start, end)) = keyword {
                self.errors.push(ParseError::new(
                    start,
                    end,
                    "`if` takes its branches as `{ … }` blocks, not `then`/`else`",
                ));
            }
            self.bump(&mut children);
            self.branch(&mut children);
            if self.at_word("else") || self.at(KW_ELSE) {
                self.bump(&mut children);
                self.branch(&mut children);
            }
        } else {
            self.branch(&mut children);
            if self.eat(&mut children, KW_ELSE) {
                if self.at(KW_IF) {
                    self.if_expr(&mut children);
                } else {
                    self.branch(&mut children);
                }
            }
        }
        out.push(node(IF_EXPR, children));
    }

    fn for_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        self.pattern(&mut children);
        self.expect(&mut children, KW_IN);
        self.expr(&mut children, Mode::COND);
        self.branch(&mut children);
        out.push(node(FOR_EXPR, children));
    }

    fn match_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        self.expr(&mut children, Mode::COND);
        self.expect(&mut children, L_BRACE);
        loop {
            self.trivia(&mut children);
            if self.at_end(R_BRACE) {
                break;
            }
            let before = self.pos;
            let mut arm = Vec::new();
            self.pattern(&mut arm);
            self.expect(&mut arm, FAT_ARROW);
            self.expr(&mut arm, Mode::NORMAL);
            children.push(node(MATCH_ARM, arm));
            self.eat(&mut children, COMMA);
            self.guard(&mut children, before, "a match arm");
        }
        self.expect(&mut children, R_BRACE);
        out.push(node(MATCH_EXPR, children));
    }

    fn quote_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        self.expect(&mut children, L_BRACE);
        self.expr(&mut children, Mode::NORMAL);
        self.expect(&mut children, R_BRACE);
        out.push(node(QUOTE_EXPR, children));
    }

    fn using_expr(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.bump(&mut children);
        self.level_postfix(&mut children, Mode::SCOPE);
        self.level_postfix(&mut children, Mode::NORMAL);
        out.push(node(USING_EXPR, children));
    }

    // ---------------------------------------------------------------- paths

    pub(super) fn attr_path(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        self.path_segment(&mut children);
        while self.at(DOT) {
            self.bump(&mut children);
            self.path_segment(&mut children);
        }
        out.push(node(ATTR_PATH, children));
    }

    fn path_segment(&mut self, out: &mut Vec<Element>) {
        let mut children = Vec::new();
        match self.current() {
            DOLLAR_L_BRACE => {
                self.bump(&mut children);
                self.expr(&mut children, Mode::NORMAL);
                self.expect(&mut children, R_BRACE);
                out.push(node(PATH_SEGMENT, children));
            }
            STRING => {
                self.bump(&mut children);
                out.push(node(PATH_SEGMENT, children));
            }
            kind if kind.is_word() => {
                self.bump_as(&mut children, NAME);
                out.push(node(PATH_SEGMENT, children));
            }
            _ => {
                self.error_expected("an attribute name");
                if !matches!(self.current(), R_BRACE | R_PAREN | EOF | DOT) {
                    self.bump(&mut children);
                    out.push(node(PATH_SEGMENT, children));
                }
            }
        }
    }

    // ---------------------------------------------------------------- lookahead

    /// A brace opens a block when a statement follows it. A word that also names a
    /// statement (`options`, `imports`) opens a record as soon as `=` or `.` follows, which
    /// is how `{ options.lintScript = … }` stays a record.
    fn opens_a_block(&self) -> bool {
        let first = self.nth(1);
        if matches!(first, R_BRACE) || !first.is_word() {
            return false;
        }
        if matches!(self.nth(2), EQ | DOT) {
            return false;
        }
        // A name followed by `(` is a call, and no record entry begins that way: a key there
        // has to be followed by `=`, `.`, `,` or `}`.
        if matches!(self.nth(2), L_PAREN) {
            return true;
        }
        matches!(
            first,
            KW_LET
                | KW_EMIT
                | KW_IF
                | KW_FOR
                | KW_ASSERT
                | KW_USE
                | KW_OPTIONS
                | KW_PRIVATE
                | KW_IMPORTS
        )
    }

    /// Whether the token at `n` can begin a term, which is what tells the keyword form of
    /// `match` from a name that an operator or a lambda follows.
    fn starts_a_term(&self, n: usize) -> bool {
        !matches!(
            self.nth(n),
            EOF | COMMA
                | SEMICOLON
                | COLON
                | DOT
                | DOT_DOT
                | EQ
                | EQ_EQ
                | NOT_EQ
                | LT
                | GT
                | LTE
                | GTE
                | FAT_ARROW
                | ARROW
                | PLUS
                | PLUS_PLUS
                | PLUS_EQ
                | AMP_EQ
                | MINUS
                | STAR
                | SLASH
                | AMP
                | AMP_AMP
                | PIPE
                | PIPE_PIPE
                | PIPE_GT
                | QUESTION
                | QUESTION_QUESTION
                | R_PAREN
                | R_BRACE
                | R_BRACKET
        )
    }
}

/// Whether the callee written so far is one of the configuration constructors.
fn is_constructor_name(children: &[Element], source: &str) -> bool {
    // The callee sits right before the `(`, and it may already be wrapped in a node.
    children
        .last()
        .and_then(|element| last_word(element, source))
        .is_some_and(|name| matches!(name.as_str(), "host" | "home" | "darwin"))
}

/// The text of an element's last token, whether the element is a token or a node.
fn last_word(element: &Element, source: &str) -> Option<String> {
    match element {
        Element::Token { start, end, .. } => {
            Some(source[*start as usize..*end as usize].to_string())
        }
        Element::Node(tree) => tree
            .children
            .iter()
            .rev()
            .find_map(|child| last_word(child, source)),
    }
}

/// Whether the expression before a `{` is a constructor's call.
fn is_constructor_call(element: Option<&Element>) -> bool {
    matches!(element, Some(Element::Node(tree)) if tree.kind == CALL_EXPR && tree.constructor)
}
