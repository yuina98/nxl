//! The lexer. A string literal is one token: its interpolations are scanned only to find
//! where the literal ends, so the token stream stays flat and the parser never sees the
//! inside of a string.
//!
//! Identifiers may contain `-` and `'` (Nix's rule), which is what lets attribute names
//! such as `nix-secrets` and `lib.getExe'` survive without quoting. It also means `a-b`
//! is one name: subtraction needs spaces, exactly as in Nix.

use crate::kind::SyntaxKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: SyntaxKind,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexError {
    pub start: u32,
    pub end: u32,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Lexed {
    pub tokens: Vec<Token>,
    pub errors: Vec<LexError>,
}

pub fn lex(src: &str) -> Lexed {
    Lexer {
        src,
        pos: 0,
        out: Lexed::default(),
    }
    .run()
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    out: Lexed,
}

impl<'a> Lexer<'a> {
    fn run(mut self) -> Lexed {
        while self.pos < self.src.len() {
            let start = self.pos;
            let kind = self.next_kind();
            // Every branch advances, otherwise the loop would never end.
            debug_assert!(self.pos > start, "lexer made no progress at {start}");
            if self.pos == start {
                self.pos += self.src[start..].chars().next().map_or(1, char::len_utf8);
            }
            self.out.tokens.push(Token {
                kind,
                start: start as u32,
                end: self.pos as u32,
            });
        }
        self.out
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn advance(&mut self, bytes: usize) {
        self.pos += bytes;
    }

    fn advance_char(&mut self) {
        if let Some(c) = self.peek() {
            self.advance(c.len_utf8());
        }
    }

    fn error(&mut self, start: usize, message: impl Into<String>) {
        self.out.errors.push(LexError {
            start: start as u32,
            end: self.pos as u32,
            message: message.into(),
        });
    }

    fn next_kind(&mut self) -> SyntaxKind {
        let rest = self.rest();
        let byte = match rest.as_bytes().first() {
            Some(byte) => *byte,
            None => return SyntaxKind::EOF,
        };
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => {
                while self.peek().is_some_and(char::is_whitespace) {
                    self.advance_char();
                }
                SyntaxKind::WHITESPACE
            }
            // `/^[a-z]+$/` follows `matches`; every other `/` is division or a path, so the
            // word before it is what decides.
            b'/' if self.after_matches() => self.regex(),
            b'/' if rest.starts_with("///") => {
                self.advance(3);
                self.skip_to_newline();
                SyntaxKind::DOC_COMMENT
            }
            b'/' if rest.starts_with("//") => {
                self.advance(2);
                self.skip_to_newline();
                SyntaxKind::LINE_COMMENT
            }
            b'/' if rest.starts_with("/*") => self.block_comment(),
            b'#' if rest.starts_with("#\"\"\"") => self.hash_string(),
            b'"' => self.quote_string(),
            b'0'..=b'9' => self.number(),
            b'.' if rest.starts_with("./") || rest.starts_with("../") => self.path(),
            // `~/notes.md` names the home of whoever evaluates the product, so two people
            // compiling one tree would get products that differ. There is no such path in
            // this language; the message says what to write instead.
            b'~' if rest.starts_with("~/") => {
                let start = self.pos;
                self.advance(1);
                let kind = self.path();
                self.error(
                    start,
                    "a path may not start with `~/`: the home directory belongs to whoever \
                     evaluates the product; write an absolute path or `@/…`",
                );
                kind
            }
            // `@/…` is the workspace root: a package deep in the tree names a shared file
            // without counting `..` back up to it. `@std/…` is the library the compiler
            // carries, which is read the same way wherever the file sits.
            b'@' if rest.starts_with("@/") || rest.starts_with("@std/") => {
                self.advance(1);
                self.path()
            }
            b'/' => {
                if rest[1..].starts_with(|c: char| is_path_char(c)) {
                    self.path()
                } else {
                    self.punct()
                }
            }
            _ if rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') => self.word(),
            _ => self.punct(),
        }
    }

    /// Whether the last significant token is the word `matches`.
    fn after_matches(&self) -> bool {
        let mut text = String::new();
        for token in self.out.tokens.iter().rev() {
            if token.kind.is_trivia() {
                continue;
            }
            text = self.src[token.start as usize..token.end as usize].to_string();
            break;
        }
        text == "matches"
    }

    /// `/^[a-z]+$/`: everything between the slashes, with `\/` kept as an escaped slash.
    fn regex(&mut self) -> SyntaxKind {
        self.advance(1);
        let mut escaped = false;
        while let Some(c) = self.peek() {
            if escaped {
                escaped = false;
                self.advance_char();
                continue;
            }
            if c == '\\' {
                escaped = true;
                self.advance_char();
                continue;
            }
            if c == '/' {
                self.advance(1);
                return SyntaxKind::REGEX;
            }
            if c == '\n' {
                break;
            }
            self.advance_char();
        }
        self.error(self.pos, "unterminated regular expression");
        SyntaxKind::REGEX
    }

    fn skip_to_newline(&mut self) {
        while let Some(c) = self.peek() {
            if c == '\n' {
                break;
            }
            self.advance_char();
        }
    }

    fn block_comment(&mut self) -> SyntaxKind {
        let start = self.pos;
        self.advance(2);
        loop {
            if self.rest().starts_with("*/") {
                self.advance(2);
                return SyntaxKind::BLOCK_COMMENT;
            }
            if self.peek().is_none() {
                self.error(start, "unterminated block comment");
                return SyntaxKind::BLOCK_COMMENT;
            }
            self.advance_char();
        }
    }

    /// `"..."`, with `\` escapes and `${...}` interpolations.
    fn quote_string(&mut self) -> SyntaxKind {
        if self.rest().starts_with("\"\"\"") {
            self.advance(3);
            self.scan_string("\"\"\"", "${", false);
        } else {
            self.advance(1);
            self.scan_string("\"", "${", true);
        }
        SyntaxKind::STRING
    }

    /// `#"""..."""#`, where interpolation is `#{...}` so that shell's `${...}` passes
    /// through verbatim.
    fn hash_string(&mut self) -> SyntaxKind {
        self.advance(4);
        self.scan_string("\"\"\"#", "#{", false);
        SyntaxKind::STRING
    }

    fn scan_string(&mut self, close: &str, interp: &str, escapes: bool) {
        let start = self.pos;
        loop {
            if self.peek().is_none() {
                self.error(start, "unterminated string");
                return;
            }
            if self.rest().starts_with(close) {
                self.advance(close.len());
                return;
            }
            if escapes && self.rest().starts_with('\\') {
                self.advance(1);
                self.advance_char();
                continue;
            }
            if self.rest().starts_with(interp) {
                self.advance(interp.len());
                self.scan_interpolation();
                continue;
            }
            self.advance_char();
        }
    }

    /// Skips to the `}` that closes an interpolation. Strings inside it are skipped with
    /// the same scanner, so a `}` in a nested literal does not end the interpolation.
    fn scan_interpolation(&mut self) {
        let start = self.pos;
        let mut depth = 1usize;
        loop {
            let rest = self.rest();
            if rest.is_empty() {
                self.error(start, "unterminated interpolation");
                return;
            }
            if rest.starts_with("#\"\"\"") {
                self.advance(4);
                self.scan_string("\"\"\"#", "#{", false);
                continue;
            }
            if rest.starts_with("\"\"\"") {
                self.advance(3);
                self.scan_string("\"\"\"", "${", false);
                continue;
            }
            if rest.starts_with('"') {
                self.advance(1);
                self.scan_string("\"", "${", true);
                continue;
            }
            match self.peek() {
                Some('{') => {
                    depth += 1;
                    self.advance(1);
                }
                Some('}') => {
                    depth -= 1;
                    self.advance(1);
                    if depth == 0 {
                        return;
                    }
                }
                Some(_) => self.advance_char(),
                None => {
                    self.error(start, "unterminated interpolation");
                    return;
                }
            }
        }
    }

    fn number(&mut self) -> SyntaxKind {
        // `0x1f`, `0o17`, `0b1010`: a base other than ten. The value is an ordinary integer,
        // so the product writes it in decimal and the target language never reads a base the
        // source chose. A base prefix comes first, so no path or range rule can shadow it.
        if let Some(radix) = self.base() {
            return self.radixed(radix);
        }
        let mut float = false;
        self.digits(10);
        // `1..65535` is a range, so a `.` only starts a fraction when a digit follows.
        let fraction = self.peek() == Some('.')
            && self
                .src
                .as_bytes()
                .get(self.pos + 1)
                .is_some_and(|b| b.is_ascii_digit());
        if fraction {
            float = true;
            self.advance(1);
            self.digits(10);
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            float = true;
            self.advance(1);
            if matches!(self.peek(), Some('+' | '-')) {
                self.advance(1);
            }
            self.digits(10);
        }
        if float {
            SyntaxKind::FLOAT
        } else {
            SyntaxKind::INT
        }
    }

    /// The base a literal states before its digits, if it states one.
    fn base(&self) -> Option<u32> {
        let rest = self.rest();
        if !rest.starts_with('0') {
            return None;
        }
        rest.get(..2).and_then(base_of)
    }

    /// The digits of a literal in a stated base. A character that is not a digit of that base
    /// belongs to the literal too — `0b12` is one number, not two — so it is reported against
    /// the prefix here rather than left behind for the parser to stumble over.
    fn radixed(&mut self, radix: u32) -> SyntaxKind {
        let start = self.pos;
        self.advance(2);
        let count = self.digits(radix);
        let prefix = &self.src[start..start + 2];
        if self.peek().is_some_and(is_word_char) {
            let at = self.pos;
            while self.peek().is_some_and(is_word_char) {
                self.advance(1);
            }
            self.error(
                start,
                format!("`{}` is not a digit of `{prefix}`", &self.src[at..self.pos]),
            );
        } else if count == 0 {
            self.error(start, format!("`{prefix}` needs at least one digit"));
        }
        SyntaxKind::INT
    }

    /// The digits of one base, `_` allowed between them so a long number can be grouped.
    /// Returns how many digits were read. A `_` that does not sit between two digits is
    /// reported once and skipped, so the rest of the number still lexes.
    fn digits(&mut self, radix: u32) -> usize {
        let mut count = 0;
        let mut separator = false;
        let mut reported = false;
        loop {
            let Some(c) = self.peek() else { break };
            if c.is_digit(radix) {
                self.advance(1);
                count += 1;
                separator = false;
                continue;
            }
            if c != '_' {
                break;
            }
            let at = self.pos;
            self.advance(1);
            let between =
                count > 0 && !separator && self.peek().is_some_and(|next| next.is_digit(radix));
            if !between && !reported {
                self.error(at, "`_` may only separate digits");
                reported = true;
            }
            separator = true;
        }
        count
    }

    /// A path may interpolate, `./modules/${name}/default.nix`, so the token keeps the
    /// interpolations inside it and the parser sees one atom.
    fn path(&mut self) -> SyntaxKind {
        loop {
            while self.peek().is_some_and(is_path_char) {
                self.advance_char();
            }
            if self.rest().starts_with("${") {
                self.advance(2);
                self.scan_interpolation();
                continue;
            }
            return SyntaxKind::PATH_LIT;
        }
    }

    fn word(&mut self) -> SyntaxKind {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|c| is_word_char(c) || c == '\'' || c == '-')
        {
            self.advance(1);
        }
        match &self.src[start..self.pos] {
            "let" => SyntaxKind::KW_LET,
            "if" => SyntaxKind::KW_IF,
            "else" => SyntaxKind::KW_ELSE,
            "for" => SyntaxKind::KW_FOR,
            "in" => SyntaxKind::KW_IN,
            "match" => SyntaxKind::KW_MATCH,
            "variant" => SyntaxKind::KW_VARIANT,
            "quote" => SyntaxKind::KW_QUOTE,
            "type" => SyntaxKind::KW_TYPE,
            "emit" => SyntaxKind::KW_EMIT,
            "use" => SyntaxKind::KW_USE,
            "imports" => SyntaxKind::KW_IMPORTS,
            "mount" => SyntaxKind::KW_MOUNT,
            "assert" => SyntaxKind::KW_ASSERT,
            "options" => SyntaxKind::KW_OPTIONS,
            "private" => SyntaxKind::KW_PRIVATE,
            "using" => SyntaxKind::KW_USING,
            "module" => SyntaxKind::KW_MODULE,
            "package" => SyntaxKind::KW_PACKAGE,
            "interface" => SyntaxKind::KW_INTERFACE,
            "import" => SyntaxKind::KW_IMPORT,
            "as" => SyntaxKind::KW_AS,
            "where" => SyntaxKind::KW_WHERE,
            "static" => SyntaxKind::KW_STATIC,
            "dynamic" => SyntaxKind::KW_DYNAMIC,
            "secret" => SyntaxKind::KW_SECRET,
            "true" => SyntaxKind::KW_TRUE,
            "false" => SyntaxKind::KW_FALSE,
            "null" => SyntaxKind::KW_NULL,
            _ => SyntaxKind::IDENT,
        }
    }

    fn punct(&mut self) -> SyntaxKind {
        const TABLE: &[(&str, SyntaxKind)] = &[
            ("...", SyntaxKind::DOT_DOT_DOT),
            ("..", SyntaxKind::DOT_DOT),
            ("::", SyntaxKind::COLON_COLON),
            ("=>", SyntaxKind::FAT_ARROW),
            ("->", SyntaxKind::ARROW),
            ("==", SyntaxKind::EQ_EQ),
            ("!=", SyntaxKind::NOT_EQ),
            ("<=", SyntaxKind::LTE),
            (">=", SyntaxKind::GTE),
            ("&&", SyntaxKind::AMP_AMP),
            ("||", SyntaxKind::PIPE_PIPE),
            ("|>", SyntaxKind::PIPE_GT),
            ("++", SyntaxKind::PLUS_PLUS),
            ("+=", SyntaxKind::PLUS_EQ),
            ("-=", SyntaxKind::MINUS_EQ),
            ("&=", SyntaxKind::AMP_EQ),
            ("??", SyntaxKind::QUESTION_QUESTION),
            ("${", SyntaxKind::DOLLAR_L_BRACE),
            ("(", SyntaxKind::L_PAREN),
            (")", SyntaxKind::R_PAREN),
            ("{", SyntaxKind::L_BRACE),
            ("}", SyntaxKind::R_BRACE),
            ("[", SyntaxKind::L_BRACKET),
            ("]", SyntaxKind::R_BRACKET),
            (",", SyntaxKind::COMMA),
            (";", SyntaxKind::SEMICOLON),
            (":", SyntaxKind::COLON),
            (".", SyntaxKind::DOT),
            ("@", SyntaxKind::AT),
            ("=", SyntaxKind::EQ),
            ("<", SyntaxKind::LT),
            (">", SyntaxKind::GT),
            ("!", SyntaxKind::BANG),
            ("+", SyntaxKind::PLUS),
            ("-", SyntaxKind::MINUS),
            ("*", SyntaxKind::STAR),
            ("/", SyntaxKind::SLASH),
            ("&", SyntaxKind::AMP),
            ("|", SyntaxKind::PIPE),
            ("?", SyntaxKind::QUESTION),
        ];
        let rest = self.rest();
        for (text, kind) in TABLE {
            if rest.starts_with(text) {
                self.advance(text.len());
                return *kind;
            }
        }
        let start = self.pos;
        self.advance_char();
        self.error(
            start,
            format!("unexpected character {:?}", &self.src[start..self.pos]),
        );
        SyntaxKind::ERROR_TOKEN
    }
}

fn is_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-' | '/')
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The base a literal states before its digits: `0x`, `0o` or `0b`, either case.
fn base_of(prefix: &str) -> Option<u32> {
    match prefix {
        "0x" | "0X" => Some(16),
        "0o" | "0O" => Some(8),
        "0b" | "0B" => Some(2),
        _ => None,
    }
}

/// The value an integer literal names, read in the base it states and with the separators it
/// groups its digits by. `None` for text that is not an integer.
pub fn int_value(text: &str) -> Option<i64> {
    let written: String = text.chars().filter(|c| *c != '_').collect();
    match written.get(..2).and_then(base_of) {
        Some(radix) => i64::from_str_radix(written.get(2..)?, radix).ok(),
        None => written.parse().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SyntaxKind::*;

    fn kinds(src: &str) -> Vec<SyntaxKind> {
        lex(src)
            .tokens
            .into_iter()
            .map(|t| t.kind)
            .filter(|k| !k.is_trivia())
            .collect()
    }

    #[test]
    fn operators_are_longest_match() {
        assert_eq!(
            kinds("a |> b ++ c ?? d == e ..."),
            vec![
                IDENT,
                PIPE_GT,
                IDENT,
                PLUS_PLUS,
                IDENT,
                QUESTION_QUESTION,
                IDENT,
                EQ_EQ,
                IDENT,
                DOT_DOT_DOT
            ]
        );
    }

    #[test]
    fn range_is_not_a_float() {
        assert_eq!(kinds("1..65535"), vec![INT, DOT_DOT, INT]);
        assert_eq!(kinds("1.5"), vec![FLOAT]);
    }

    #[test]
    fn a_literal_states_its_base() {
        assert_eq!(kinds("0x1f 0o17 0b1010"), vec![INT, INT, INT]);
        assert!(lex("0x1f 0o17 0b1010").errors.is_empty());
        assert_eq!(int_value("0x1f"), Some(31));
        assert_eq!(int_value("0o17"), Some(15));
        assert_eq!(int_value("0b1010"), Some(10));
        assert_eq!(int_value("0XFF"), Some(255));
    }

    #[test]
    fn a_base_literal_does_not_shadow_a_path_or_a_range() {
        // The base prefix is read before anything else, and the path and range rules do not
        // begin with a digit, so the three never meet.
        assert_eq!(kinds("./0x1f"), vec![PATH_LIT]);
        assert_eq!(kinds("1..0x10"), vec![INT, DOT_DOT, INT]);
    }

    #[test]
    fn an_underscore_separates_digits() {
        assert_eq!(kinds("1_000"), vec![INT]);
        assert_eq!(int_value("1_000"), Some(1000));
        assert_eq!(int_value("0b1010_1010"), Some(170));
        // A separator only separates: it may not open, close or double the run.
        for text in ["1_", "1__000", "0x_1f", "0x"] {
            assert!(!lex(text).errors.is_empty(), "{text}");
        }
    }

    #[test]
    fn a_digit_the_base_does_not_have_is_one_literal() {
        let lexed = lex("0b12");
        assert_eq!(lexed.tokens.len(), 1);
        assert_eq!(lexed.errors.len(), 1, "{:?}", lexed.errors);
        assert!(
            lexed.errors[0].message.contains("`2`") && lexed.errors[0].message.contains("`0b`"),
            "{:?}",
            lexed.errors[0]
        );
    }

    #[test]
    fn dashes_and_primes_belong_to_names() {
        assert_eq!(kinds("nix-secrets"), vec![IDENT]);
        assert_eq!(kinds("lib.getExe'"), vec![IDENT, DOT, IDENT]);
        assert_eq!(kinds("a - b"), vec![IDENT, MINUS, IDENT]);
    }

    #[test]
    fn strings_swallow_interpolated_strings() {
        let src = r#""a ${lib.f("}")} b""#;
        assert_eq!(kinds(src), vec![STRING]);
    }

    #[test]
    fn hash_strings_use_hash_interpolation() {
        let src = "#\"\"\"\n  ${shell}\n  #{lib.x}\n\"\"\"#";
        assert_eq!(kinds(src), vec![STRING]);
        assert!(lex(src).errors.is_empty());
    }

    #[test]
    fn a_home_path_is_one_token() {
        // A home path is a mistake with a message, not a path with a `~` segment.
        let home = lex("~/notes.md");
        assert_eq!(home.errors.len(), 1, "{}", home.errors.len());
        assert!(
            home.errors[0].message.contains("`~/`"),
            "{:?}",
            home.errors[0]
        );
        assert_eq!(kinds("~/a/${name}/b"), vec![PATH_LIT]);
    }

    #[test]
    fn a_root_anchored_path_is_one_token() {
        assert_eq!(kinds("@/modules/mixins/cargo.nxl"), vec![PATH_LIT]);
        assert_eq!(kinds("@/x/*"), vec![PATH_LIT, STAR]);
        // `@` alone is still the attribute marker.
        assert_eq!(kinds("@"), vec![AT]);
    }

    #[test]
    fn a_library_path_is_one_token() {
        assert_eq!(kinds("@std/nix"), vec![PATH_LIT]);
        assert_eq!(kinds("@std/pkg.nxl"), vec![PATH_LIT]);
        // An annotation is still an `@` and a name.
        assert_eq!(kinds("@example(1)"), vec![AT, IDENT, L_PAREN, INT, R_PAREN]);
    }

    #[test]
    fn paths_may_interpolate() {
        assert_eq!(kinds("./modules/${name}/default.nix"), vec![PATH_LIT]);
        assert_eq!(kinds("./a/${f(\"x\")}/b"), vec![PATH_LIT]);
    }

    #[test]
    fn paths_and_division_differ_by_what_follows_the_slash() {
        assert_eq!(kinds("./a/b.nix"), vec![PATH_LIT]);
        assert_eq!(kinds("a / b"), vec![IDENT, SLASH, IDENT]);
        assert_eq!(kinds("a/b"), vec![IDENT, PATH_LIT]);
    }

    #[test]
    fn unterminated_string_reports_once() {
        let lexed = lex("\"abc");
        assert_eq!(lexed.tokens.len(), 1);
        assert_eq!(lexed.errors.len(), 1);
    }

    #[test]
    fn comments_are_trivia_but_doc_comments_are_marked() {
        let lexed = lex("// a\n/// b\nc");
        let kinds: Vec<_> = lexed.tokens.iter().map(|t| t.kind).collect();
        assert_eq!(
            kinds,
            vec![LINE_COMMENT, WHITESPACE, DOC_COMMENT, WHITESPACE, IDENT]
        );
    }
}
