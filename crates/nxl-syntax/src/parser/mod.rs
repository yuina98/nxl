//! Recursive descent over the token stream, producing a rowan CST.
//!
//! Nodes are built as values (`Tree`) and converted to green nodes at the end. That is what
//! makes left-associative chains and error recovery straightforward: a node is just a
//! vector of children, so wrapping the left-hand side of `a + b + c` needs no way to
//! "start a node further back" in a builder.
//!
//! Trivia is attached to the children of whichever node the parser is filling when it
//! passes the trivia. Peeking never consumes, so no trivia is lost.

use rowan::{GreenNodeBuilder, Language};

use crate::error::ParseError;
use crate::kind::{NxlLanguage, SyntaxKind, SyntaxKind::*};
use crate::lexer::{Token, lex};

mod expr;
mod item;
mod pattern;
mod ty;

pub struct Parse {
    pub green: rowan::GreenNode,
    pub errors: Vec<ParseError>,
}

pub fn parse(src: &str) -> Parse {
    let lexed = lex(src);
    let mut errors: Vec<ParseError> = lexed
        .errors
        .into_iter()
        .map(|error| ParseError::new(error.start, error.end, error.message))
        .collect();
    let mut parser = Parser {
        src,
        tokens: &lexed.tokens,
        pos: 0,
        errors: Vec::new(),
        steps: 0,
        dead: false,
        depth: 0,
        step_depth: None,
        max_steps: std::env::var("NXL_PARSE_STEPS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(u64::MAX),
    };
    let mut root = Vec::new();
    while parser.current() != EOF {
        let before = parser.pos;
        let item = parser.item();
        root.push(item);
        if parser.pos == before {
            // The file loop promises progress; an item that takes nothing would spin.
            parser.error_expected("a declaration or an expression");
            parser.bump(&mut root);
        }
    }
    parser.trivia(&mut root);
    let green = build_tree(SOURCE_FILE, &root, src);
    errors.extend(parser.errors);
    Parse { green, errors }
}

/// Parses one expression.
///
/// A string interpolation holds an expression, and its text may begin with a word that is
/// also a declaration keyword — `${package}` is the option `package`, not the start of a
/// package block. Parsing it as a file would read it as a declaration.
pub fn parse_expression(src: &str) -> Parse {
    let lexed = lex(src);
    let mut errors: Vec<ParseError> = lexed
        .errors
        .into_iter()
        .map(|error| ParseError::new(error.start, error.end, error.message))
        .collect();
    let mut parser = Parser {
        src,
        tokens: &lexed.tokens,
        pos: 0,
        errors: Vec::new(),
        steps: 0,
        dead: false,
        depth: 0,
        step_depth: None,
        max_steps: std::env::var("NXL_PARSE_STEPS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(u64::MAX),
    };
    let mut root = Vec::new();
    while parser.current() != EOF {
        let before = parser.pos;
        let mut inner = Vec::new();
        // Each expression is wrapped as the item the lowering reads, which is what a file of
        // expressions would have produced: `${toString 3}` is two of them, and the first
        // becomes the callee of the second.
        parser.expr(&mut inner, Mode::NORMAL);
        root.push(node(EXPR_ITEM, inner));
        parser.trivia(&mut root);
        if parser.pos == before {
            parser.bump(&mut root);
        }
    }
    let green = build_tree(SOURCE_FILE, &root, src);
    errors.extend(parser.errors);
    Parse { green, errors }
}

/// Parse errors are collected here and returned in source order by the driver.
enum Element {
    Node(Tree),
    Token {
        kind: SyntaxKind,
        start: u32,
        end: u32,
    },
}

struct Tree {
    kind: SyntaxKind,
    children: Vec<Element>,
    /// The call is `host(…)`, `home(…)` or `darwin(…)`: its block is a body of items, not a
    /// record, because the value is a configuration spec a function can build and return.
    constructor: bool,
}

fn node(kind: SyntaxKind, children: Vec<Element>) -> Element {
    Element::Node(Tree {
        kind,
        children,
        constructor: false,
    })
}

/// The same, marked as a configuration constructor's call.
fn constructor_call(kind: SyntaxKind, children: Vec<Element>) -> Element {
    Element::Node(Tree {
        kind,
        children,
        constructor: true,
    })
}

fn build_tree(kind: SyntaxKind, children: &[Element], src: &str) -> rowan::GreenNode {
    let mut builder = GreenNodeBuilder::new();
    push_children(&mut builder, kind, children, src);
    builder.finish()
}

fn push_children(
    builder: &mut GreenNodeBuilder<'static>,
    kind: SyntaxKind,
    children: &[Element],
    src: &str,
) {
    builder.start_node(NxlLanguage::kind_to_raw(kind));
    for child in children {
        match child {
            Element::Node(tree) => push_children(builder, tree.kind, &tree.children, src),
            Element::Token { kind, start, end } => {
                builder.token(
                    NxlLanguage::kind_to_raw(*kind),
                    &src[*start as usize..*end as usize],
                );
            }
        }
    }
    builder.finish_node();
}

#[derive(Clone, Copy)]
struct Mode {
    /// `if`/`for`/`match` headers stop at `{`, so a bare `{` is not an expression there.
    no_brace: bool,
    /// A record may follow a call: `track("x") { … }`.
    trailing_record: bool,
    /// `using pkgs [ … ]`: the scope is a path, so a `[` opens the body, not an index.
    no_index: bool,
}

impl Mode {
    const NORMAL: Mode = Mode {
        no_brace: false,
        trailing_record: true,
        no_index: false,
    };
    const COND: Mode = Mode {
        no_brace: true,
        trailing_record: false,
        no_index: false,
    };
    const SCOPE: Mode = Mode {
        no_brace: true,
        trailing_record: false,
        no_index: true,
    };
}

struct Parser<'a> {
    src: &'a str,
    tokens: &'a [Token],
    pos: usize,
    errors: Vec<ParseError>,
    /// Counts consumed tokens. `NXL_PARSE_STEPS` bounds it, so a loop that fails to make
    /// progress is reported with a stack instead of exhausting memory.
    steps: u64,
    max_steps: u64,
    /// Set when the input ended where a token was required. Every loop stops on it, so
    /// a truncated file cannot make a pass spin.
    dead: bool,
    /// How many delimiters are open at the cursor. A step of `pipe value { … }` ends where
    /// its line does unless a bracket it opened is still open, so the depth says whether a
    /// newline is the end of the step or a line break inside it.
    depth: usize,
    /// The depth the step being read sits at, when one is being read.
    step_depth: Option<usize>,
}

impl<'a> Parser<'a> {
    // ---------------------------------------------------------------- token access

    fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    fn nth(&self, n: usize) -> SyntaxKind {
        self.nth_token(n).map_or(EOF, |token| token.kind)
    }

    fn nth_token(&self, n: usize) -> Option<Token> {
        let mut seen = 0;
        for token in &self.tokens[self.pos..] {
            if token.kind.is_trivia() {
                continue;
            }
            if seen == n {
                return Some(*token);
            }
            seen += 1;
        }
        None
    }

    fn current_text(&self) -> &'a str {
        match self.nth_token(0) {
            Some(token) => &self.src[token.start as usize..token.end as usize],
            None => "",
        }
    }

    fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }

    fn at_word(&self, text: &str) -> bool {
        self.current().is_word() && self.current_text() == text
    }

    fn nth_is_word(&self, n: usize, text: &str) -> bool {
        match self.nth_token(n) {
            Some(token) => {
                token.kind.is_word() && &self.src[token.start as usize..token.end as usize] == text
            }
            None => false,
        }
    }

    /// Whether the next token starts on the line the last consumed token ended on.
    fn same_line_as_previous(&self) -> bool {
        let end = self.tokens[..self.pos]
            .iter()
            .rev()
            .find(|token| !token.kind.is_trivia())
            .map(|token| token.end);
        let start = self.nth_token(0).map(|token| token.start);
        match (end, start) {
            (Some(end), Some(start)) => !self.src[end as usize..start as usize].contains('\n'),
            _ => false,
        }
    }

    /// Whether the token at the cursor may continue the expression being read. Outside a
    /// pipe step every line break is ordinary whitespace; inside one, a line break at the
    /// step's own depth ends the step.
    fn continues(&self) -> bool {
        match self.step_depth {
            None => true,
            Some(depth) => self.depth != depth || self.same_line_as_previous(),
        }
    }

    fn trivia(&mut self, out: &mut Vec<Element>) {
        while let Some(token) = self.tokens.get(self.pos) {
            if !token.kind.is_trivia() {
                break;
            }
            out.push(Element::Token {
                kind: token.kind,
                start: token.start,
                end: token.end,
            });
            self.pos += 1;
        }
    }

    fn bump(&mut self, out: &mut Vec<Element>) {
        self.steps += 1;
        if self.steps > self.max_steps {
            let at = self.nth_token(0).map_or(0, |t| t.start as usize);
            let snippet: String = self.src[at..].chars().take(40).collect();
            panic!("parser exceeded NXL_PARSE_STEPS at {}: {:?}", at, snippet);
        }
        self.trivia(out);
        if let Some(token) = self.tokens.get(self.pos) {
            self.measure(token.kind);
            out.push(Element::Token {
                kind: token.kind,
                start: token.start,
                end: token.end,
            });
            self.pos += 1;
        }
    }

    /// Keeps [`Parser::depth`] in step with the delimiters the tokens open and close.
    fn measure(&mut self, kind: SyntaxKind) {
        if matches!(kind, L_BRACE | L_PAREN | L_BRACKET | DOLLAR_L_BRACE) {
            self.depth += 1;
        } else if matches!(kind, R_BRACE | R_PAREN | R_BRACKET) {
            self.depth = self.depth.saturating_sub(1);
        }
    }

    fn bump_as(&mut self, out: &mut Vec<Element>, kind: SyntaxKind) {
        self.trivia(out);
        if let Some(token) = self.tokens.get(self.pos) {
            self.measure(token.kind);
            out.push(Element::Token {
                kind,
                start: token.start,
                end: token.end,
            });
            self.pos += 1;
        }
    }

    fn eat(&mut self, out: &mut Vec<Element>, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump(out);
            true
        } else {
            false
        }
    }

    fn expect(&mut self, out: &mut Vec<Element>, kind: SyntaxKind) {
        if self.at(kind) {
            self.bump(out);
        } else {
            self.error_expected(&format!("`{}`", kind.text()));
        }
    }

    fn expect_name(&mut self, out: &mut Vec<Element>) {
        if self.current().is_word() {
            self.bump_as(out, NAME);
        } else {
            self.error_expected("a name");
        }
    }

    /// Keeps a repeating loop terminating: when nothing was consumed, say what was
    /// expected and take one token so the next attempt starts somewhere else.
    /// Consumes what is left of the line, so a malformed item is reported once rather than
    /// once per token after it.
    fn skip_to_end_of_line(&mut self, out: &mut Vec<Element>) {
        while !self.at(EOF) && !self.at(R_BRACE) && self.same_line_as_previous() {
            self.bump(out);
        }
    }

    fn guard(&mut self, out: &mut Vec<Element>, before: usize, what: &str) {
        if self.pos != before {
            return;
        }
        self.error_expected(what);
        if self.at(EOF) {
            self.dead = true;
        } else {
            self.bump(out);
        }
    }

    /// The condition every repeating loop shares: stop at its terminator, at the end of
    /// the input, and once the parser has given up on the file.
    fn at_end(&mut self, terminator: SyntaxKind) -> bool {
        if self.at(terminator) || self.at(EOF) {
            return true;
        }
        if self.dead {
            self.error_expected(&format!("`{}`", terminator.text()));
            return true;
        }
        false
    }

    // ---------------------------------------------------------------- errors

    fn error_expected(&mut self, what: &str) {
        let message = format!("expected {what}, found {}", self.found());
        self.error(message);
    }

    fn error(&mut self, message: impl Into<String>) {
        let (start, end) = match self.nth_token(0) {
            Some(token) => (token.start, token.end),
            None => {
                let end = self.src.len() as u32;
                (end, end)
            }
        };
        self.errors.push(ParseError::new(start, end, message));
    }

    fn found(&self) -> String {
        match self.nth_token(0) {
            None => "end of file".to_string(),
            Some(token) => {
                let text = &self.src[token.start as usize..token.end as usize];
                if token.kind.is_word() || matches!(token.kind, STRING | INT | FLOAT | PATH_LIT) {
                    format!("`{}`", shorten(text))
                } else {
                    format!("`{}`", token.kind.text())
                }
            }
        }
    }
}

fn shorten(text: &str) -> String {
    const LIMIT: usize = 24;
    if text.chars().count() <= LIMIT {
        text.to_string()
    } else {
        let mut short: String = text.chars().take(LIMIT).collect();
        short.push('…');
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_error(src: &str) -> String {
        parse(src)
            .errors
            .into_iter()
            .next()
            .expect("an error")
            .message
    }

    fn parse_ok(src: &str) {
        let parse = parse(src);
        assert!(
            parse.errors.is_empty(),
            "unexpected errors: {:?}",
            parse.errors
        );
    }

    #[test]
    fn a_rest_binding_is_not_a_pattern_field() {
        let message = first_error("let { a, ...rest } = { a = 1 }\n{ a = a }");
        assert!(message.contains("takes no name"), "{message}");
        let message = first_error("let [a, ...rest] = [ 1 2 ]\n{ a = a }");
        assert!(message.contains("takes no name"), "{message}");
    }

    #[test]
    fn a_use_takes_the_record_written_beside_it() {
        let message = first_error("module App() { }\nmodule() { use App spec }");
        assert!(
            message.contains("takes its fields as the record"),
            "{message}"
        );
        parse_ok("module App() { }\nmodule() { use App { } }");
    }

    #[test]
    fn parses_a_placed_module() {
        parse_ok(
            r#"
module(config, lib, ...) services.thing {
  let port = 3002
  options {
    enable: Bool = true

    port: Int where 1..65535 = 3002
      assert port > 1024 else "needs a privilege"
  }
  emit services.thing.port = port
  emit networking.firewall.allowedTCPPorts += [port]
  if enable {
    emit services.thing = { enable = true }
  } else {
    emit services.thing.enable = false
  }
}
"#,
        );
    }

    #[test]
    fn parses_a_package_with_every_item() {
        parse_ok(
            r#"
package thing<Sys: BuildEnv> from prev.thing as overlay {
  let release = "1.2.1"
  version = release
  src = fetchGitHub({ owner = "x", repo = "y", rev = track("abc") { provider = githubBranchHead { branch = "main" } } })
  meta {
    license = lib.licenses.mit
    platforms = lib.platforms.unix
  }
  deps {
    tool = [ Sys.cmake, Sys."pkg-config" ]
    lib += [ Sys.zlib ]
    path = [ Sys.jq ]
  }
  deps.runtime = [ Sys.python3 ]
  phase install.man {
    after "install.bin"
    run """
      asciidoctor man.1
    """
  }
  phase raw build {
    run "make"
  }
  build.patches += [ ./patches/thing ]
  passthru { tests = { } }
  tests.keep = keepVersion(release)
  args.enableSqlite = false
  emit build.postInstall = "true"
  main = "thing"
  use CargoBuildMixin { cargoHash = "sha256-abc" }
}
"#,
        );
    }

    #[test]
    fn parses_interfaces_and_use() {
        parse_ok(
            r#"
interface ServiceHost {
  type ServiceUnit
  unit: (name: Str, unit: ServiceUnit, timer: ?Dynamic) -> Unit ! Config
}

module Exam<S: ServiceHost> {
  options { port: Int = 1 }
  if true { emit S.unit("exam", { exec = "x" }, null) }
}

module(config, ...) services.exam {
  use Exam<HomeHost> { port = 15133 }
}
"#,
        );
    }

    #[test]
    fn parses_expressions_at_the_v1_precedence() {
        // `&` and `+` share a level, `??` binds tighter than `*`, `|>` loosest.
        parse_ok(
            r#"
module(lib, ...) {
  emit a = 1 + 2 & 3 * x ?? 4 |> lib.id
  emit b = !x ? y
  emit c = x.${name}.unitConfig or y
  emit d = lib.getExe'(pkgs.mupdf, "mutool")
  emit e = using pkgs [a, b]
  emit f = match backend { sqlite => "s", postgres({ host }) => host }
  emit g = [1, 2, 3][0]
  emit h = (x, y) => x + y
}
"#,
        );
    }

    #[test]
    fn records_and_blocks_disambiguate() {
        parse_ok("module() x { emit a = { b = 1 c = 2 } }");
        parse_ok("module() x { emit a = { b = 1, c = 2 } }");
        parse_ok("module() x { emit a = { b } }");
        parse_ok("module() x { emit a = { type T = Int b = 1 } }");
        parse_ok("module() x { emit a = { if true { } } }");
    }

    #[test]
    fn reports_one_error_per_broken_item() {
        let parse = parse("module() x {\n  let x =\n}\n");
        assert_eq!(parse.errors.len(), 1, "{:?}", parse.errors);
        assert!(first_error("module() x { let x = }").contains("expected an expression"));
    }

    #[test]
    fn top_level_recovery_keeps_later_declarations() {
        let parse = parse("))\n\nmodule() x { }\nmodule() y { }\n");
        assert!(!parse.errors.is_empty());
        let text = parse.debug_tree();
        assert_eq!(text.matches("MODULE_DECL").count(), 2, "{text}");
    }

    #[test]
    fn trailing_record_is_an_argument() {
        parse_ok(r#"module() x { emit a = track("abc") { provider = p } }"#);
    }

    #[test]
    fn type_shapes_cover_refinements_and_effects() {
        parse_ok(
            r#"
module() x {
  options {
    a: ?Int = null
    b: [Str] = []
    c: Map<Str, Path> = { }
    d: (Int) -> Str = x => "x"
    e: (a: Int, b: Str) -> Unit ! Config = x => { }
    f: { unitConfig: Dynamic, ..r } = { unitConfig = { } }
    g: variant { sqlite, postgres { host: Str } } = sqlite
    h: Path where under("/var/lib") && !matches(/tmp/) = "/var/lib/x"
  }
}
"#,
        );
    }

    #[test]
    fn keyword_names_still_parse_as_attributes() {
        parse_ok(r#"module() x { emit database.type = "sqlite3" }"#);
        parse_ok(r#"module() x { emit services.${name}.type = t }"#);
    }

    #[test]
    fn emit_with_a_call_target() {
        parse_ok(r#"module() x { emit Host.service("forgejo", { exec = "f" }) }"#);
    }

    // The shapes below were each found by parsing the repository's own sources; they
    // are the regression set for the grammar.

    #[test]
    fn option_groups_take_a_dotted_prefix() {
        parse_ok(
            r#"
module(lib, ...) {
  options {
    settings {
      newTasksOnTop: Bool = false
    }

    hardware.monitors {
      /// Structured value.
      @nixType(lib.types.nullOr(lib.types.attrs))
      config: Dynamic = null
    }
  }
}
"#,
        );
    }

    #[test]
    fn a_record_type_carries_annotations_and_defaults() {
        parse_ok(
            r#"
module(lib, ...) {
  options {
    endpoints: Map<Str, Submodule {
      /// Gateway root, without /v1.
      @example("https://ai.example.com")
      baseUrl: Str

      modelApiOverrides: Map<Str, Enum(["anthropic-messages", "openai-responses"])> = {}
    }> = {}
  }
}
"#,
        );
    }

    #[test]
    fn semicolons_separate_record_entries() {
        parse_ok(r#"module() x { emit a = { one = 1; two = 2 } }"#);
        parse_ok(r#"module() x { emit a = @example({ my-style = ./a.css; }) 1 }"#);
    }

    #[test]
    fn a_variant_or_an_enum_where_a_declaration_goes_is_reported_once() {
        // The line is a type named as if it were a declaration: the word is reported, and the
        // shape after it is taken as one piece, so the names inside are not read as a
        // comparison of two values.
        for (source, written) in [
            ("variant V { A, B }", "type V = variant { … }"),
            ("variant V<T> { A, B }", "type V = variant { … }"),
            ("enum E { A, B }", "type E = Enum([ … ])"),
        ] {
            let parse = parse(source);
            assert_eq!(parse.errors.len(), 1, "{source}: {:?}", parse.errors);
            let error = &parse.errors[0];
            assert_eq!(error.start, 0, "{source} was reported away from the word");
            assert!(
                error.message.contains(written),
                "{source}: {}",
                error.message
            );
            assert!(
                !parse.debug_tree().contains("EXPR_ITEM"),
                "{source}: the shape was read as an expression\n{}",
                parse.debug_tree()
            );
        }
    }

    #[test]
    fn paths_interpolate() {
        parse_ok(r#"module() x { let files = ./modules/${name}/default.nix |> lib.id }"#);
    }

    #[test]
    fn batch_select_reads_several_attributes() {
        parse_ok(r#"module() x { emit editors = pkgs.[neovim, helix, vscodium] }"#);
    }

    #[test]
    fn match_is_a_keyword_only_before_a_term() {
        parse_ok(r#"module() x { emit a = builtins.map(match => match & { action = "x" }, xs) }"#);
        parse_ok(r#"module() x { emit b = match backend { sqlite => "s" } }"#);
    }

    #[test]
    fn a_brace_opens_a_block_only_with_let() {
        parse_ok(
            r#"
module(lib, ...) {
  let f = ({ dir, ignore ? [], ... }) => {
    let entries = builtins.readDir(dir)
    { entries = entries }
  }
}
"#,
        );
        parse_ok(r#"module() x { if true { emit a = 1 } else { emit a = 2 } }"#);
        parse_ok(r#"module() x { emit a = { options.lintScript = lib.mkOption({ }) } }"#);
    }

    #[test]
    fn a_package_header_names_the_attribute_it_transforms() {
        parse_ok(
            r#"
package renpy<Sys: BuildEnv> from prev.renpy {
  args { withDistributedLibs = false }
  emit build.patches += [ ./patches/renpy ]
}
"#,
        );
    }

    #[test]
    fn adapters_are_records_and_build_items_work_in_any_body() {
        // An adapter is a record with a type member and an operation.
        parse_ok(
            r#"
let HomeHost: ServiceHost = {
  type ServiceUnit = { unitConfig: Dynamic }
  unit = (name, unit, timer) => { emit systemd.user.services.${name} = { } }
}

module SandboxWww<Sys: BuildEnv> {
  let sandboxed = attrs => { }
  from = sandboxed(attrs)
  deps.tool = [ Sys.bubblewrap ]
}
"#,
        );
    }

    #[test]
    fn a_file_may_be_one_expression() {
        parse_ok(
            r#"
({ config, lib, inputs, ... }) => {
  let homeModules = import(./home-modules.nix)({ lib })
  {
    imports = [ ./a.nix ]
  }
}
"#,
        );
        parse_ok("{ afterSecrets = { OnFailure = [] } }");
    }

    #[test]
    fn an_interface_member_is_separated_by_a_newline() {
        // One comma is one mistake: reporting it once keeps the next member readable, where a
        // recovery through the member production would also invent a member with no name.
        let parse = parse("interface I {\n  a: (x: Int) -> Unit,\n  b: (x: Str) -> Unit\n}\n");
        assert_eq!(parse.errors.len(), 1, "{:?}", parse.errors);
        assert!(
            parse.errors[0]
                .message
                .contains("interface members are separated by newlines"),
            "{:?}",
            parse.errors
        );
        parse_ok("interface I {\n  a: (x: Int) -> Unit\n  b: (x: Str) -> Unit\n}\n");
    }

    #[test]
    fn an_if_names_itself_when_a_branch_is_not_a_block() {
        // `then`/`else` belongs to another language: the message is about `if`, and the two
        // branches are still read so the rest of the line is not taken for items of the file.
        let parse = parse("let x = if true then 1 else 2\n{ x = x }\n");
        assert_eq!(parse.errors.len(), 1, "{:?}", parse.errors);
        let message = &parse.errors[0].message;
        assert!(message.contains("`if`"), "{message}");
        assert!(message.contains("{ … }"), "{message}");
        parse_ok("let x = if true { 1 } else { 2 }\n{ x = x }");
        // `then` is an ordinary name, so it still starts a condition.
        parse_ok("let f = then => if then { 1 } else { 2 }\n{ f = f }");
    }

    #[test]
    fn assert_and_where_share_an_option_field() {
        parse_ok(
            r#"
module() x {
  options {
    username: Str
      assert builtins.match("[a-z_][a-z0-9_-]*", self) != null
        else "username must be a valid account name"
  }
}
"#,
        );
    }
}
