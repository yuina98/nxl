//! What a pass reports when it rejects something.
//!
//! A diagnostic carries a stable code, one primary range, optional secondary labels and an
//! optional fix. Rendering belongs to the driver, so a pass can be tested without a
//! terminal, and an editor can read the same value as JSON.

pub mod line_index;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use line_index::LineIndex;

/// Byte offsets into one file, plus which file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Span {
    pub file: Arc<PathBuf>,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(file: Arc<PathBuf>, start: u32, end: u32) -> Span {
        Span { file, start, end }
    }

    /// A span for a value with no source position, such as a builtin.
    pub fn builtin() -> Span {
        Span {
            file: Arc::new(PathBuf::from("<builtin>")),
            start: 0,
            end: 0,
        }
    }

    pub fn file(&self) -> &Path {
        self.file.as_path()
    }

    pub fn to(&self, other: &Span) -> Span {
        Span {
            file: self.file.clone(),
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    /// 1-based line and character column, for the terminal.
    pub fn line_col(&self, text: &str) -> (u32, u32) {
        LineIndex::new(text).line_col(text, self.start)
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}..{}", self.file.display(), self.start, self.end)
    }
}

/// The E ranges are errors, the W ranges warnings. The grouping is by pass, and the codes
/// that v1 already used for the same meaning are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Code {
    /// Lexer or parser rejection.
    Syntax,
    /// A name that resolves to nothing, or a duplicate definition.
    Name,
    /// A module, interface or option structure the language does not allow.
    Structure,
    /// A build item that is not allowed to have an effect here.
    Effect,
    /// A type mismatch that is none of the narrower kinds below.
    Type,
    /// A value at one stage standing where another is required.
    Stage,
    /// A record that does not carry the fields a place needs, or carries too many.
    Row,
    /// A refinement a value does not satisfy.
    Refinement,
    /// A secret reaching a public position.
    Secret,
    /// Two definitions that cannot be joined.
    Merge,
    /// A cycle in an ordering.
    Order,
    /// A source that cannot be pinned.
    Lock,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::Syntax => "E0",
            Code::Name => "E1",
            Code::Structure => "E2",
            Code::Type => "E3",
            Code::Stage => "E30",
            Code::Row => "E31",
            Code::Refinement => "E32",
            Code::Secret => "E4",
            Code::Merge => "E5",
            Code::Order => "E5",
            Code::Effect => "E6",
            Code::Lock => "E7",
        }
    }

    /// Every class, in the order a reader meets them.
    pub const ALL: [Code; 12] = [
        Code::Syntax,
        Code::Name,
        Code::Structure,
        Code::Type,
        Code::Stage,
        Code::Row,
        Code::Refinement,
        Code::Secret,
        Code::Merge,
        Code::Order,
        Code::Effect,
        Code::Lock,
    ];

    /// The class a reader asked for by number or by name, as `nxl explain` accepts it.
    pub fn from_query(query: &str) -> Option<Code> {
        let query = query.trim();
        let number = query
            .strip_prefix('E')
            .or_else(|| query.strip_prefix('e'))
            .unwrap_or(query);
        Code::ALL.into_iter().find(|code| {
            let own = code.as_str().trim_start_matches('E');
            own == number || code.name().eq_ignore_ascii_case(query)
        })
    }

    /// The lowercase word a reader can also type, one per class.
    pub fn name(self) -> &'static str {
        match self {
            Code::Syntax => "syntax",
            Code::Name => "name",
            Code::Structure => "structure",
            Code::Type => "type",
            Code::Stage => "stage",
            Code::Row => "row",
            Code::Refinement => "refinement",
            Code::Secret => "secret",
            Code::Merge => "merge",
            Code::Order => "order",
            Code::Effect => "effect",
            Code::Lock => "lock",
        }
    }

    /// The rules a class holds, each with what it reports. Only the classes that report
    /// more than one thing have them; the rest are explained by the class alone.
    pub const RULES: &'static [(&'static str, Code, &'static str)] = &[
        (
            "E110",
            Code::Name,
            "A name is not bound here. The nearest bound name within two edits is offered as a replacement, which `nxl fix` applies.",
        ),
        (
            "E112",
            Code::Structure,
            "A template uses itself, directly or through another template. The `use` chain has to end.",
        ),
        (
            "E113",
            Code::Name,
            "A `use` or `import` names a template that is not in scope: the file has to be imported, and the name written as the template declares it.",
        ),
        (
            "E114",
            Code::Name,
            "A use site supplies a key the template does not declare. The template's `options { }` lists what it accepts.",
        ),
        (
            "E115",
            Code::Structure,
            "A use site leaves out a value the template requires: an option with no default and no `?`.",
        ),
        (
            "E116",
            Code::Name,
            "A field is read from a record that does not declare it and does not keep a rest.",
        ),
        (
            "E0415",
            Code::Name,
            "`self` has no such member. It names the module's own options, so the list it gives is the one to choose from.",
        ),
        (
            "E0416",
            Code::Name,
            "`self` is reserved and cannot be bound by a `let` or a parameter.",
        ),
        (
            "E0404",
            Code::Secret,
            "A `Secret` value is checked at the places it may flow into. A string is not one of them: an interpolation hands the secret to whatever reads the string.",
        ),
        (
            "E0417",
            Code::Structure,
            "An interface operation is inlined at the place it is called, so the adapter has to be known there. A parameter of an interface type is a value the compiler cannot see through; call the operation on the record a `let` binds with the interface as its annotation.",
        ),
        (
            "E0418",
            Code::Type,
            "`pathExists` is decided while compiling, so its argument has to be a path written out.",
        ),
        (
            "W102",
            Code::Structure,
            "A `phase` name that starts like a hook but is not one the library states becomes a `…Phase` attribute nothing calls. The message names the hook it is closest to.",
        ),
        (
            "W101",
            Code::Name,
            "A name written to one path is one or two edits away from an option this module declares, which is the shape a renamed option leaves behind: the write then names a top-level path instead. The message says which declared option is the nearest.",
        ),
        (
            "E0447",
            Code::Effect,
            "A written effect row is an upper bound of what the body may perform, and the body it describes was compared with it: an effect the row does not name could not be handled where the function is called. A module handles Config, Fail and Order, and a package handles Build, Fail and Order. `! Empty` states the empty bound, so a body under it may not perform an effect. A body that performs less than its row is the subtype the row allows.",
        ),
        (
            "W103",
            Code::Effect,
            "A written effect row states what a call may perform, and this body performs none of the effects it names. The row is an upper bound, so the body is legal; the declaration claims more than the function does, which is a row that drifted from the code.",
        ),
        (
            "E0419",
            Code::Type,
            "A module that `implements` an interface has to provide each operation with the signature the interface declares, not only under its name. An abstract `type` member the module does not state leaves the signature unchecked.",
        ),
        (
            "E0420",
            Code::Structure,
            "A `for` in a configuration body repeats written mounts; a loop that names no mount cannot be lowered.",
        ),
        (
            "E0421",
            Code::Name,
            "A reassignment reaches the `let`s of the statement list it is written in. A closure, a `for` body and a block used as a value are statement lists of their own, so a value cannot be put into a local of the body around them.",
        ),
        (
            "E0422",
            Code::Name,
            "A parameter, a `for` variable, a name the surroundings supply and an option are read-only: `x = v` replaces a local a `let` declared, and `emit x = v` writes an option.",
        ),
        (
            "E0423",
            Code::Structure,
            "`env { … }` needs `base = <the package set's source>`.",
        ),
        (
            "E0424",
            Code::Name,
            "`x = v` replaces the value of a local, so a `let x` has to declare it above the assignment; with no `let` in scope the name is a declaration written the other way round.",
        ),
        (
            "E0425",
            Code::Structure,
            "An `emit` whose path has a computed segment needs a loop around it, so the compiler sees the value it repeats.",
        ),
        (
            "E0426",
            Code::Structure,
            "`env`, `args`, `overlays` and `homeUsers` configure the call itself, so they cannot sit in a loop.",
        ),
        (
            "E0427",
            Code::Structure,
            "A configuration body holds `mount`, `import nix`, `emit`, `for`, `if` and the four settings; another statement would be dropped.",
        ),
        (
            "E0428",
            Code::Structure,
            "A batch selection names its fields; a computed name belongs on its own.",
        ),
        (
            "E0429",
            Code::Structure,
            "A `for` in a configuration body repeats a written list; the target language writes attributes, so the loop is unrolled.",
        ),
        (
            "E0430",
            Code::Structure,
            "A package body has no `options`; declare the values as `let` bindings or a `build` attribute.",
        ),
        (
            "E0431",
            Code::Structure,
            "A package body is lowered without a configuration, so an `if` has to be decided while compiling.",
        ),
        (
            "E0432",
            Code::Structure,
            "An `emit` in a package body writes `build.<attribute>`; a derivation has no configuration tree.",
        ),
        (
            "E0433",
            Code::Structure,
            "A file holds one placed module: a second one, or a package beside it, has nowhere to go.",
        ),
        (
            "E0434",
            Code::Structure,
            "A `deps` entry names a role: `tool`, `lib`, `runtime`, `path`, `test` or `dev`.",
        ),
        (
            "E0435",
            Code::Structure,
            "A module that `implements` an interface has to provide every operation the interface declares.",
        ),
        (
            "E0436",
            Code::Structure,
            "An annotation or a pattern shape is not one this position reads.",
        ),
        (
            "E0437",
            Code::Structure,
            "A poset entry's `id`, `before` and `after` are written strings: the compiler sorts them.",
        ),
        (
            "E0438",
            Code::Type,
            "`matches` needs a pattern written as `/…/`.",
        ),
        (
            "E0502",
            Code::Type,
            "A module mounted into a standalone Home Manager reads a name only NixOS binds.",
        ),
        (
            "E0503",
            Code::Structure,
            "A standalone Home Manager is built from a package set, so the declaration has to say `env = <environment>`.",
        ),
        (
            "E0504",
            Code::Name,
            "The framework's input has to be declared: the message names the input `@std/flake` states for the constructor.",
        ),
        (
            "E0506",
            Code::Name,
            "A configuration constructor is one `@std/flake` states; a name it does not state is reported rather than read as another framework.",
        ),
        (
            "E0508",
            Code::Name,
            "A slot of configurations states what a module it mounts may read as a `Context_<slot>` type in `@std/flake`; a slot with no context would drop the names its modules read.",
        ),
        (
            "E117",
            Code::Name,
            "An option is declared twice in one module. A module has one declaration per option path; a template and its use site cannot both declare the same option.",
        ),
        (
            "E0439",
            Code::Structure,
            "A refinement uses `under(…)` or `length` where the checker cannot read the value: `under` needs a path and a literal directory, `length` a string or a list.",
        ),
        (
            "E0440",
            Code::Structure,
            "An import names a file the tree does not hold. A directory import needs `default.nxl` or `default.nix`.",
        ),
        (
            "E0441",
            Code::Structure,
            "`before`/`after` names a step inside a `phase`; at the package's top level there is nothing to order.",
        ),
        (
            "E0442",
            Code::Name,
            "An abstract type member uses a builtin type name. Rename it so `Unit`, `Str` and the like stay the builtin types.",
        ),
        (
            "E0443",
            Code::Structure,
            "A test is named by one word, which becomes `passthru.tests.<name>`.",
        ),
        (
            "E0444",
            Code::Structure,
            "A package is its `pname`, its `version`, its `src` and its `builder`; those four are written at the top of the body, and nothing else is.",
        ),
        (
            "E0445",
            Code::Structure,
            "`+=`, `-=` and `&=` rewrite an attribute the derivation already carries, so they belong to `build` and `deps`; the other sections take `=`.",
        ),
        (
            "E0446",
            Code::Structure,
            "`-=` removes elements from a list. A string has no element to remove by, so write the attribute the string sets; a single element is written as `[ … ]`.",
        ),
        (
            "E0453",
            Code::Structure,
            "`&=` joins a record with the value the attribute already holds, so the value written is an attribute set. `=` replaces the attribute with any value instead.",
        ),
        (
            "E0448",
            Code::Structure,
            "A package body holds items: the top fields, the six sections, `phase`, `let`, `use`, and an `if` around them. A value on its own line is not one.",
        ),
        (
            "E0449",
            Code::Name,
            "`old` names the derivation being patched, which only a package that starts `from` something has.",
        ),
        (
            "E0450",
            Code::Structure,
            "`version` and `src` are what the package is, not what it says about itself: they are top-level fields of the body, not `meta`.",
        ),
        (
            "E0451",
            Code::Structure,
            "`args` overrides the arguments of the derivation underneath, so it needs `from prev.<name>`.",
        ),
        (
            "E0452",
            Code::Structure,
            "A library in `deps.lib` is linked into the same closure as the main package set, so it may not come from another one. A `tool`, a `runtime` or a `path` runs as its own process and may.",
        ),
        (
            "E0457",
            Code::Structure,
            "`as overlay` publishes a package under its own name, and a package written as a value has none.",
        ),
        (
            "E0461",
            Code::Structure,
            "A file is its declarations and one value: the expression a file ends with is what the file evaluates to, so a second bare expression has nowhere to go.",
        ),
    ];

    /// The class a rule number belongs to, and what the rule reports.
    pub fn rule(query: &str) -> Option<(&'static str, Code, &'static str)> {
        Code::RULES
            .iter()
            .find(|(number, _, _)| number.eq_ignore_ascii_case(query))
            .copied()
    }

    /// What the class means, what usually causes it, and what fixes it.
    pub fn explain(self) -> &'static str {
        match self {
            Code::Syntax => {
                "The lexer or the parser rejected the text.\n\n\
                 The usual causes are a missing `}` or `]`, a `,` between record fields \
                 that are joined by newlines instead, and a v1 spelling this compiler no \
                 longer reads (`signature`, `mount … at`, `instantiate`). The parser \
                 recovers at `emit`, `let` and option-field boundaries, so one run reports \
                 every such place rather than the first."
            }
            Code::Name => {
                "A name resolves to nothing, or two definitions claim one name.\n\n\
                 A name is visible only if it is bound earlier in the same block, is a \
                 parameter of the enclosing function, or is one of the module's injected \
                 names (`config`, `lib`, `pkgs`, `self`). A template's body is checked at \
                 its `use` site, so a missing binding is reported there."
            }
            Code::Structure => {
                "The module, interface or option structure is one the language does not \
                 allow.\n\n\
                 Examples: an option declared twice at the same path, `emit` outside a \
                 module, a record that closes a row another module must extend, a \
                 `match` that does not name every member."
            }
            Code::Type => {
                "A type does not fit.\n\n\
                 The message names both types. A mismatch is often a stage (`Static τ` \
                 cannot stand where `τ` runs at build time) or a row (a closed record \
                 where an open one is needed). `?τ` absorbs `τ`, so a missing `?` is a \
                 common cause when one module may leave a value unset."
            }
            Code::Stage => {
                "A value belongs to one of two stages and stands where the other is required.\n\n\
                 A build-time value (`Static τ`) is what a derivation attribute may hold; a\
                 configuration value (`τ`) is what a module computes. `Static τ` satisfies\
                 `τ`, never the other way, so this reports the direction that would need the\
                 value earlier than it exists."
            }
            Code::Row => {
                "A record does not carry the fields the place needs, or carries ones it must\
                 not.\n\n\
                 Rows are open or closed: an option a later module may extend has to be\
                 declared open, and a record passed where a closed one is expected may not\
                 add fields. `missing field(s)` and `unexpected field(s)` name the difference."
            }
            Code::Refinement => {
                "A value does not satisfy the refinement its type states.\n\n\
                 `Port = Int where self > 0 and self < 65536` is checked where the value is\
                 known: a literal that fails is an error here, and a value that arrives at\
                 evaluation time becomes an assertion in the generated module."
            }
            Code::Secret => {
                "A secret reached a position that is public.\n\n\
                 Secrets are `mode secret τ` values; they may enter a secret position, a \
                 template expansion, and nothing else. Writing one into a `meta` field or \
                 a derivation attribute is what this reports."
            }
            Code::Merge => {
                "Two definitions cannot be joined.\n\n\
                 `emit` merges by the value's type: lists concatenate, records merge, \
                 scalars must agree. Two different strings at one path are a conflict, and \
                 the answer is a refinement or a guard, not a priority."
            }
            Code::Order => {
                "An ordering has a cycle.\n\n\
                 `before`/`after` and priority are a partial order; if `a` is before `b` \
                 and `b` is before `a` there is no order to emit in, and the report names \
                 the cycle."
            }
            Code::Effect => {
                "An item carries an effect its position does not allow.\n\n\
                 Effects come from the path: `build.*` items inside a package are Build \
                 effects, and a Build effect cannot stand in a module body that runs at \
                 evaluation time. Moving the item into the package's `build { … }` is the \
                 fix."
            }
            Code::Lock => {
                "A source cannot be pinned.\n\n\
                 `track(…)` needs a provider that answers, and a hash needs a witness: \
                 either written inline or recorded in `nxl.lock` beside the package. \
                 `nxl update` writes a missing witness, `nxl settle` builds to find one."
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

/// A secondary position with its own message, such as the other side of a conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub span: Span,
    pub message: String,
}

/// A replacement the compiler can apply on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub span: Span,
    pub replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: Code,
    /// The narrower rule this diagnostic reports, when the class has one: `E113` inside
    /// `E1`. Absent means the class alone is the answer.
    pub rule: Option<&'static str>,
    pub severity: Severity,
    pub span: Span,
    pub message: String,
    pub labels: Vec<Label>,
    pub notes: Vec<String>,
    pub fixes: Vec<Fix>,
}

impl Diagnostic {
    pub fn error(code: Code, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            code,
            rule: None,
            severity: Severity::Error,
            span,
            message: message.into(),
            labels: Vec::new(),
            notes: Vec::new(),
            fixes: Vec::new(),
        }
    }

    pub fn warning(code: Code, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            severity: Severity::Warning,
            ..Diagnostic::error(code, span, message)
        }
    }

    pub fn with_label(mut self, span: Span, message: impl Into<String>) -> Diagnostic {
        self.labels.push(Label {
            span,
            message: message.into(),
        });
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Diagnostic {
        self.notes.push(note.into());
        self
    }

    /// Names the narrower rule this diagnostic reports, for a class that holds several.
    pub fn with_rule(mut self, rule: &'static str) -> Diagnostic {
        self.rule = Some(rule);
        self
    }

    /// The number a reader looks the rule up by.
    pub fn number(&self) -> &'static str {
        self.rule.unwrap_or_else(|| self.code.as_str())
    }

    pub fn with_fix(mut self, span: Span, replacement: impl Into<String>) -> Diagnostic {
        self.fixes.push(Fix {
            span,
            replacement: replacement.into(),
        });
        self
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    /// The diagnostic as a reader sees it: the line it points at with the span under it, and
    /// what its labels and notes add.
    ///
    /// The first line is the one [`Diagnostic::render`] writes, so a tool that reads the
    /// header alone keeps working.
    pub fn render_detail(&self, text: &str) -> String {
        const INDENT: &str = "    ";
        let mut out = self.render(text);
        let (line, column) = self.span.line_col(text);
        let source = text.lines().nth(line.saturating_sub(1) as usize);
        if let Some(source) = source {
            let source = source.trim_end();
            out.push('\n');
            out.push_str(INDENT);
            out.push_str(source);
            // The span under the line, clamped to it: a span that runs past the line's end
            // still says where it starts, and a span that is empty still gets one caret.
            let line_start = text
                .char_indices()
                .take(self.span.start as usize)
                .filter(|(_, character)| *character == '\n')
                .last()
                .map_or(0, |(index, _)| index + 1);
            let line_end = line_start + source.chars().count();
            let from = column.saturating_sub(1) as usize;
            let to = (self.span.end as usize)
                .min(line_end)
                .max(self.span.start as usize)
                .saturating_sub(line_start)
                .max(from + 1);
            out.push('\n');
            out.push_str(INDENT);
            out.push_str(&" ".repeat(from));
            out.push_str(&"^".repeat(to.saturating_sub(from)));
        }
        // A label is a second place that explains the same report, so it carries the position
        // it points at; a note is only text.
        for label in &self.labels {
            let (line, column) = label.span.line_col(text);
            out.push_str(&format!(
                "\n  = {} ({}:{}:{})",
                label.message,
                label.span.file().display(),
                line,
                column
            ));
        }
        for note in &self.notes {
            out.push_str(&format!("\n  = note: {note}"));
        }
        out
    }

    /// One line, for tests and for a list a tool consumes without a terminal.
    pub fn render(&self, text: &str) -> String {
        let (line, column) = self.span.line_col(text);
        // The class travels with the message so a reader can look the rule up with
        // `nxl explain` without leaving the terminal.
        format!(
            "{}:{}:{}: {}[{}]: {}",
            self.span.file.display(),
            line,
            column,
            self.severity.as_str(),
            self.number(),
            self.message
        )
    }
}

/// Diagnostics are collected in source order before they are shown, so a pass that walks a
/// tree in another order still reports top-down.
pub fn sort(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(|a, b| {
        a.span
            .file
            .as_path()
            .cmp(b.span.file.as_path())
            .then(a.span.start.cmp(&b.span.start))
            .then(a.span.end.cmp(&b.span.end))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: u32, end: u32) -> Span {
        Span::new(Arc::new(PathBuf::from("a.nxl")), start, end)
    }

    #[test]
    fn line_and_column_are_one_based() {
        let text = "let a = 1\nlet b = 2\n";
        assert_eq!(span(0, 1).line_col(text), (1, 1));
        assert_eq!(span(10, 11).line_col(text), (2, 1));
        assert_eq!(span(14, 15).line_col(text), (2, 5));
    }

    #[test]
    fn a_diagnostic_renders_with_its_class() {
        let diagnostic = Diagnostic::error(Code::Type, span(10, 11), "expected Int");
        // The class is part of the line, so `nxl explain E3` is one step away.
        assert_eq!(
            diagnostic.render("let a = 1\nlet b = 2\n"),
            "a.nxl:2:1: error[E3]: expected Int"
        );
    }

    #[test]
    fn a_diagnostic_details_the_line_and_the_span() {
        let diagnostic = Diagnostic::error(Code::Type, span(10, 11), "expected Int");
        assert_eq!(
            diagnostic.render_detail("let a = 1\nlet b = 2\n"),
            "a.nxl:2:1: error[E3]: expected Int\n    let b = 2\n    ^"
        );
    }

    #[test]
    fn a_span_of_several_lines_is_clamped_to_the_first() {
        let diagnostic = Diagnostic::error(Code::Type, span(4, 16), "expected Str");
        assert_eq!(
            diagnostic.render_detail("let a = 1\nlet b = 2\n"),
            "a.nxl:1:5: error[E3]: expected Str\n    let a = 1\n        ^^^^^"
        );
    }

    #[test]
    fn a_label_and_a_note_are_rendered_below_the_span() {
        let diagnostic = Diagnostic::error(Code::Merge, span(0, 3), "cannot merge")
            .with_label(span(10, 13), "the first write")
            .with_note("`a` is written twice");
        assert_eq!(
            diagnostic.render_detail("let a = 1\nlet b = 2\n"),
            "a.nxl:1:1: error[E5]: cannot merge\n    let a = 1\n    ^^^\n  = the first write (a.nxl:2:1)\n  = note: `a` is written twice"
        );
    }

    #[test]
    fn a_span_past_the_text_still_renders_its_header() {
        let diagnostic = Diagnostic::error(Code::Type, span(99, 120), "outside");
        assert_eq!(
            diagnostic.render_detail("let a = 1\n"),
            "a.nxl:2:1: error[E3]: outside"
        );
    }

    #[test]
    fn sorting_puts_positions_in_source_order() {
        let mut diagnostics = vec![
            Diagnostic::error(Code::Type, span(20, 21), "second"),
            Diagnostic::error(Code::Type, span(3, 4), "first"),
        ];
        sort(&mut diagnostics);
        assert_eq!(diagnostics[0].message, "first");
    }

    #[test]
    fn a_code_is_found_by_number_or_by_name() {
        assert_eq!(Code::from_query("E3"), Some(Code::Type));
        assert_eq!(Code::from_query("e3"), Some(Code::Type));
        assert_eq!(Code::from_query("3"), Some(Code::Type));
        assert_eq!(Code::from_query("type"), Some(Code::Type));
        assert_eq!(Code::from_query("TYPE"), Some(Code::Type));
        assert_eq!(Code::from_query("nonsense"), None);
    }

    #[test]
    fn every_class_explains_itself() {
        for code in Code::ALL {
            let text = code.explain();
            assert!(text.len() > 80, "{}: {text}", code.as_str());
            assert!(
                text.contains(char::is_lowercase),
                "{}: {text}",
                code.as_str()
            );
        }
    }
}
