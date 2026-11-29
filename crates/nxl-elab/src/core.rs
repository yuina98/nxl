//! Core expressions: what elaboration produces.
//!
//! Every node carries the type the checker derived for it, so a later pass never has to
//! infer again. The shape is deliberately close to the source: normalization is a separate
//! concern, and keeping the two apart is what lets a merge be a lattice operation instead of
//! string concatenation.

use nxl_core::{EffectRow, Type};
use nxl_diagnostics::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct TypedExpr {
    pub ty: Type,
    pub kind: ExprKind,
    pub effects: EffectRow,
    pub span: Span,
}

impl TypedExpr {
    /// The spelling a reference was written with, whether it names a lexical binding or one
    /// the surroundings supply. `None` for any other expression.
    pub fn reference(&self) -> Option<&str> {
        match &self.kind {
            ExprKind::Local { name, .. } | ExprKind::Ambient(name) => Some(name),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Null,
    Str(Vec<Part>),
    Path(CorePath),
    /// A reference to a module the tree holds: the compiler builds it, and the id says where a
    /// bundle keeps it. Which paths are modules is a fact of the file set, so it is decided
    /// here rather than by a later pass matching a spelling.
    ImportModule {
        target: ModuleId,
        /// The `.nxl` the reference names, which a standalone output reads beside it.
        target_file: std::sync::Arc<std::path::PathBuf>,
    },
    /// A `.nix` written by hand, read as it stands.
    ImportNix {
        path: CorePath,
    },
    /// A name that resolved to a lexical binding, by the identity of that binding: two
    /// bindings of one spelling are two symbols, and the lowering says them apart.
    Local {
        id: nxl_core::SymbolId,
        name: String,
    },
    /// A name read out of a scope: `pkgs.sshfs` from `using pkgs [ sshfs ]`.
    FromScope {
        scope: Box<TypedExpr>,
        name: String,
    },
    /// A name the surroundings supply rather than this file: `config`, `pkgs`, a builtin. It
    /// has one meaning wherever it is read, so its spelling is its name.
    Ambient(String),
    /// `host("x86_64-linux") { … }`: a configuration constructor applied to a body. Its value
    /// is the framework's own call, so a function may return it and an export may place it.
    Host(Box<HostValue>),
    /// `env { base = …; config { … }; overlays = [ … ] }`: a package set as a value. It is a
    /// function of the system, so a host applies it.
    Env(Box<EnvValue>),
    /// `package { … }`: the body of a package where a value is expected, and the derivation
    /// it builds is that value.
    Package(Box<CorePackage>),
    /// A name that resolves to an option this module declares; the lowering reads it from
    /// `config.<module path>`.
    Option(String),
    Record(Vec<Field>),
    List(Vec<TypedExpr>),
    Lambda {
        params: Vec<ParamShape>,
        body: Box<TypedExpr>,
    },
    Call {
        callee: Box<TypedExpr>,
        arguments: Vec<TypedExpr>,
    },
    Field {
        base: Box<TypedExpr>,
        name: String,
        /// `base.${expr}`: the field name is only known when the expression runs.
        dynamic: Option<Box<TypedExpr>>,
    },
    Index {
        base: Box<TypedExpr>,
        index: Box<TypedExpr>,
    },
    Binary {
        op: Binary,
        left: Box<TypedExpr>,
        right: Box<TypedExpr>,
    },
    Unary {
        op: Unary,
        operand: Box<TypedExpr>,
    },
    If {
        condition: Box<TypedExpr>,
        then_branch: Box<TypedExpr>,
        else_branch: Option<Box<TypedExpr>>,
    },
    Match {
        scrutinee: Box<TypedExpr>,
        arms: Vec<Arm>,
    },
    For {
        bindings: Vec<Binding>,
        iterable: Box<TypedExpr>,
        body: Box<TypedExpr>,
    },
    /// A block: statements plus the value they end with.
    Block {
        body: Box<TypedBlock>,
    },
    /// `a |> f` and `pipe a { f; g }`: the value handed through each step in turn. The steps
    /// are one list whatever the source spelling was, so a chain lowers to one `lib.pipe`.
    /// An empty list is the value itself and is never written.
    Pipe {
        init: Box<TypedExpr>,
        steps: Vec<TypedExpr>,
    },
    /// `e ? path`: whether an attribute exists. A segment may be computed
    /// (`declared ? ${name}`), and the target language accepts that form, so the expression
    /// is kept rather than the answer assumed.
    HasAttr {
        base: Box<TypedExpr>,
        path: Vec<(String, Option<Box<TypedExpr>>)>,
    },
    /// `e :: T`: a contract point the source asked for.
    Coerce {
        value: Box<TypedExpr>,
        contract: Type,
    },
    /// Two writes at one path and priority whose values differ only at run time.
    ///
    /// The join cannot keep one of them without deciding the result by the order the writes
    /// were read in, so the product compares them where it runs: equal values pass, and two
    /// different ones are a `throw` naming the path and both source positions.
    Check {
        left: Box<TypedExpr>,
        right: Box<TypedExpr>,
        /// What the failure says, written where the two positions are still known.
        message: String,
    },
    /// A value the checker could not type. Kept so one error does not cascade.
    Error,
}

/// The identifier a module file has in a bundle.
///
/// The path below the tree root without its extension, with a directory's module at
/// `<directory>/default`. It is fixed where the file set is known, so a module reference is a
/// fact of elaboration rather than a string a later pass matches against a list.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleId(pub String);

impl ModuleId {
    /// The id a path below the tree root is keyed by.
    pub fn of(file: &std::path::Path) -> ModuleId {
        let text = file.with_extension("").display().to_string();
        ModuleId(text.trim_start_matches("./").to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A path literal together with the file that wrote it.
///
/// `./x` means "beside the source", and a generated file may sit somewhere else, so which
/// directory the literal names is a fact about the source rather than about the output. The
/// lowering resolves it once, against the file the target writes.
#[derive(Debug, Clone, PartialEq)]
pub struct CorePath {
    /// The file the literal is written in.
    pub source: std::sync::Arc<std::path::PathBuf>,
    /// The literal as written: `./` included, `@/` still anchored at the tree root.
    pub literal: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CorePackage {
    /// The name the declaration wrote. A package written as a value has none, so nothing
    /// publishes it and no `pname` is bound for it.
    pub name: Option<String>,
    pub generics: Vec<String>,
    /// `@witness("id")` on the `version` entry: the lock node the rendering reads the
    /// resolved version from, instead of the binding's node.
    pub version_witness: Option<String>,
    /// The binding the `version` entry reads: the `let` that states the tracked value, or
    /// `version` itself. A tracked version's answer is recorded under `<package>.<binding>`,
    /// which is what the rendering asks the lock for.
    pub version_binding: Option<String>,
    /// `package x … as overlay { … }`: the package says it replaces the upstream attribute
    /// of its own name.
    pub overlay: bool,
    pub entries: Vec<CoreBuild>,
    pub effects: EffectRow,
}

impl CorePackage {
    /// The name the declaration wrote. A package written as a value has none.
    pub fn declared_name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }
}

/// One `name op value` of a section, and of the dotted line that writes one.
#[derive(Debug, Clone, PartialEq)]
pub struct CoreEntry {
    /// `platforms`, or the role of a dependency: `tool`, `lib`, `runtime`, `path`, `test`,
    /// `dev`.
    pub path: Vec<String>,
    pub op: nxl_syntax::ast::UpdateOp,
    pub value: TypedExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreBuild {
    /// `meta { … }`, `build.patches += [ … ]`, `deps.tool = [ … ]`: one section of the body.
    Section {
        section: nxl_syntax::ast::Section,
        entries: Vec<CoreEntry>,
    },
    /// `phase build { … }`, `phase raw build { … }`, `phase postInstall.x { … }`
    Phase {
        /// `hook.step`, as written.
        name: String,
        /// `raw`: the phase is written whole, with no `runHook` calls wrapped around it.
        raw: bool,
        statements: Vec<Statement>,
        value: Option<TypedExpr>,
        /// `before "other"` / `after "other"` inside the step: the step's place among its
        /// siblings in the same hook.
        order: Vec<(bool, String)>,
    },
    /// `builder = <expr>`: the call the derivation comes from, and whether the value is a
    /// builder record — one implementing `DerivationBuilder` — rather than a call.
    Builder { value: TypedExpr, interface: bool },
    /// `main <expr>`
    Main(TypedExpr),
    /// `from <target> { … }` and `from <expr>`
    From {
        target: Option<Vec<String>>,
        statements: Vec<Statement>,
        value: Option<TypedExpr>,
    },
    /// Anything else the body holds, such as a `let`.
    Other(Statement),
}

/// Visits an expression and everything it holds: every child a node carries, the defaults a
/// pattern states, and the pieces of a configuration at whatever depth they nest. A reader
/// that looks for one node — a module reference under the cursor, a name inside a body —
/// walks with this rather than with a traversal of its own, so a field added to `ExprKind`
/// reaches every such reader at once.
pub fn visit(expr: &TypedExpr, seen: &mut dyn FnMut(&TypedExpr) -> bool) -> bool {
    if seen(expr) {
        return true;
    }
    match &expr.kind {
        ExprKind::Str(parts) => parts
            .iter()
            .filter_map(|part| part.value.as_ref())
            .any(|value| visit(value, seen)),
        ExprKind::FromScope { scope, .. } => visit(scope, seen),
        ExprKind::Host(host) => {
            visit(&host.system, seen)
                || host.environment.as_ref().is_some_and(|v| visit(v, seen))
                || host.args.as_ref().is_some_and(|v| visit(v, seen))
                || host.overlays.iter().any(|value| visit(value, seen))
                || visit_pieces(&host.modules, seen)
                || host
                    .home_users
                    .as_ref()
                    .is_some_and(|users| visit_users(users, seen))
        }
        ExprKind::Env(env) => {
            visit(&env.base, seen)
                || env.config.as_ref().is_some_and(|v| visit(v, seen))
                || env.overlays.iter().any(|value| visit(value, seen))
        }
        ExprKind::Package(package) => package.entries.iter().any(|entry| visit_build(entry, seen)),
        ExprKind::Record(fields) => fields.iter().any(|field| {
            field
                .dynamic_name
                .as_ref()
                .is_some_and(|name| visit(name, seen))
                || visit(&field.value, seen)
        }),
        ExprKind::List(items) => items.iter().any(|item| visit(item, seen)),
        ExprKind::Lambda { params, body } => {
            params
                .iter()
                .any(|param| visit_bindings(&param.bindings, seen))
                || visit(body, seen)
        }
        ExprKind::Call { callee, arguments } => {
            visit(callee, seen) || arguments.iter().any(|argument| visit(argument, seen))
        }
        ExprKind::Field { base, dynamic, .. } => {
            visit(base, seen) || dynamic.as_ref().is_some_and(|name| visit(name, seen))
        }
        ExprKind::Index { base, index } => visit(base, seen) || visit(index, seen),
        ExprKind::Binary { left, right, .. } => visit(left, seen) || visit(right, seen),
        ExprKind::Unary { operand, .. } => visit(operand, seen),
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            visit(condition, seen)
                || visit(then_branch, seen)
                || else_branch.as_ref().is_some_and(|value| visit(value, seen))
        }
        ExprKind::Match { scrutinee, arms } => {
            visit(scrutinee, seen)
                || arms
                    .iter()
                    .any(|arm| visit_pattern(&arm.pattern, seen) || visit(&arm.body, seen))
        }
        ExprKind::For {
            bindings,
            iterable,
            body,
        } => visit_bindings(bindings, seen) || visit(iterable, seen) || visit(body, seen),
        ExprKind::Block { body } => {
            body.statements
                .iter()
                .any(|statement| visit_statement(statement, seen))
                || body.value.as_ref().is_some_and(|value| visit(value, seen))
        }
        ExprKind::Pipe { init, steps } => {
            visit(init, seen) || steps.iter().any(|step| visit(step, seen))
        }
        ExprKind::HasAttr { base, path } => {
            visit(base, seen)
                || path
                    .iter()
                    .any(|(_, dynamic)| dynamic.as_ref().is_some_and(|value| visit(value, seen)))
        }
        ExprKind::Coerce { value, .. } => visit(value, seen),
        ExprKind::Check { left, right, .. } => visit(left, seen) || visit(right, seen),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Path(_)
        | ExprKind::ImportModule { .. }
        | ExprKind::ImportNix { .. }
        | ExprKind::Local { .. }
        | ExprKind::Ambient(_)
        | ExprKind::Option(_)
        | ExprKind::Error => false,
    }
}

/// The defaults a pattern states: `name ? value` reads a value in the pattern itself, and a
/// pattern is not an expression, so these are walked from the binding side.
fn visit_bindings(bindings: &[Binding], seen: &mut dyn FnMut(&TypedExpr) -> bool) -> bool {
    bindings
        .iter()
        .filter_map(|binding| binding.default.as_deref())
        .any(|value| visit(value, seen))
}

fn visit_pattern(pattern: &PatternShape, seen: &mut dyn FnMut(&TypedExpr) -> bool) -> bool {
    match pattern {
        PatternShape::Wildcard { bindings } | PatternShape::Variant { bindings, .. } => {
            visit_bindings(bindings, seen)
        }
        PatternShape::Error => false,
    }
}

/// The expressions one statement holds: its value, and the keys a dynamic emit segment stands
/// for, or the text of an assertion beside its condition.
/// The expressions one build entry of a package carries: the values of a section, the script
/// and the value of a phase, the call a builder names, and what `main` or `from` states.
pub fn visit_build(entry: &CoreBuild, seen: &mut dyn FnMut(&TypedExpr) -> bool) -> bool {
    match entry {
        CoreBuild::Section { entries, .. } => entries.iter().any(|entry| visit(&entry.value, seen)),
        CoreBuild::Phase {
            statements, value, ..
        } => {
            statements
                .iter()
                .any(|statement| visit_statement(statement, seen))
                || value.as_ref().is_some_and(|value| visit(value, seen))
        }
        CoreBuild::Builder { value, .. } | CoreBuild::Main(value) => visit(value, seen),
        CoreBuild::From {
            statements, value, ..
        } => {
            statements
                .iter()
                .any(|statement| visit_statement(statement, seen))
                || value.as_ref().is_some_and(|value| visit(value, seen))
        }
        CoreBuild::Other(statement) => visit_statement(statement, seen),
    }
}

pub fn visit_statement(statement: &Statement, seen: &mut dyn FnMut(&TypedExpr) -> bool) -> bool {
    match statement {
        Statement::Let { value, .. } | Statement::Bind { value, .. } | Statement::Expr(value) => {
            visit(value, seen)
        }
        // `emit systemd.services.${name} = …`: the keys a dynamic segment stands for are
        // expressions of their own.
        Statement::Emit { dynamic, value, .. } => {
            dynamic.iter().any(|(_, key)| visit(key, seen)) || visit(value, seen)
        }
        Statement::Assert {
            condition, message, ..
        } => visit(condition, seen) || message.as_ref().is_some_and(|text| visit(text, seen)),
        Statement::Opaque { .. } => false,
    }
}

/// The expressions one declared option carries: its default, the defaults its type states at
/// every depth, its own assertions, and the arguments of `@nixType`, `@example` and
/// `@defaultText`.
pub fn visit_option(option: &DeclaredOption, seen: &mut dyn FnMut(&TypedExpr) -> bool) -> bool {
    option
        .default
        .as_ref()
        .is_some_and(|value| visit(value, seen))
        || visit_defaults(&option.field_defaults, seen)
        || option.asserts.iter().any(|(condition, failure)| {
            visit(condition, seen)
                || match failure {
                    Failure::Composed(_) | Failure::Bare => false,
                    Failure::Written(text) => visit(text, seen),
                }
        })
        || [
            option.nix_type.as_ref(),
            option.example.as_ref(),
            option.default_text.as_ref(),
        ]
        .into_iter()
        .flatten()
        .any(|value| visit(value, seen))
}

fn visit_defaults(
    defaults: &std::collections::BTreeMap<String, FieldDefault>,
    seen: &mut dyn FnMut(&TypedExpr) -> bool,
) -> bool {
    defaults.values().any(|default| {
        default
            .value
            .as_ref()
            .is_some_and(|value| visit(value, seen))
            || visit_defaults(&default.children, seen)
    })
}

/// A configuration's module list, at whatever depth it nests: a `for` inside a `for` repeats
/// the pieces written directly in it rather than only the mounts.
fn visit_pieces(pieces: &[HostPiece], seen: &mut dyn FnMut(&TypedExpr) -> bool) -> bool {
    pieces.iter().any(|piece| match piece {
        HostPiece::One(value) | HostPiece::EmittedOnce { value, .. } => visit(value, seen),
        HostPiece::Mapped { source, body, .. } => visit(source, seen) || visit_pieces(body, seen),
        HostPiece::Optional { condition, body } => {
            visit(condition, seen) || visit_pieces(body, seen)
        }
        HostPiece::Emitted {
            source,
            dynamic,
            value,
            ..
        } => visit(source, seen) || visit(dynamic, seen) || visit(value, seen),
    })
}

/// A `homeUsers(…) { … }` block: the settings it states and the modules of every user in it.
fn visit_users(users: &HostUsers, seen: &mut dyn FnMut(&TypedExpr) -> bool) -> bool {
    users
        .options
        .as_ref()
        .is_some_and(|value| visit(value, seen))
        || users
            .loop_source
            .as_ref()
            .is_some_and(|value| visit(value, seen))
        || users
            .users
            .iter()
            .any(|(_, modules)| modules.iter().any(|module| visit(module, seen)))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    /// A key written as `${expr}`: the name is only known when the expression runs.
    pub dynamic_name: Option<Box<TypedExpr>>,
    pub value: TypedExpr,
    /// Whether the source wrote `name = value` or the pun `name`.
    pub punned: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub text: Option<String>,
    pub value: Option<TypedExpr>,
}

/// One read out of a value a pattern matched: a field, or a position in a list. A pattern
/// reaches a name through a chain of them, because the target language's parameter
/// patterns are flat and a `let` reads one path.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Field(String),
    Index(i64),
}

/// What a binding is, which decides where else its name is written: a `let` and a `for` are
/// the file's own, while a parameter is what a caller supplies and a destructured field is
/// what a value carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingKind {
    /// A `let`, in a file or a body.
    Let,
    /// A `for` binding, which only its own entry sees.
    For,
    /// An `import … as L` alias.
    Import,
    /// A lambda's own parameter, written positionally.
    Parameter,
    /// `_` in a step of `pipe value { … }`: the value the step is handed. Nothing writes the
    /// name, so it is a declaration an editor can answer with and not one it can rename.
    PipeStep,
    /// A name a pattern destructures, which a caller or an iterable writes.
    Field,
    /// A module's parameter, which the module system supplies by name.
    ModuleParameter,
    /// A type alias, an interface, a package, an env or an input.
    Declaration,
}

/// A name a file declares: where it was written, what kind of binding it is, and the source
/// it is visible in. A definition asks the span, a completion the region.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopedBinding {
    pub name: String,
    pub origin: Span,
    pub kind: BindingKind,
    /// The region the name is visible in; `None` when the pass that bound it knew none.
    pub region: Option<Span>,
}

impl BindingKind {
    /// Whether every place the name is written is in this file, so that renaming it is a
    /// local edit.
    pub fn renamable(self) -> bool {
        matches!(
            self,
            BindingKind::Let | BindingKind::For | BindingKind::Import | BindingKind::Parameter
        )
    }
}

/// A name a pattern binds, with the reads that reach it and the default its field wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    pub name: String,
    /// Empty when the pattern binds the matched value itself.
    pub path: Vec<Step>,
    /// `name ? default`: the last read falls back when the field is absent.
    pub default: Option<Box<TypedExpr>>,
    /// The type the read has, which is what the checker binds the name to.
    pub ty: Type,
    /// Where the name or the field it came from was written; `Span::builtin` for a binding
    /// the compiler made up rather than read.
    pub span: Span,
    /// What the pattern alone says about the name: a bare name is a parameter, a field a name
    /// a caller writes. The binder overrides it where the context decides (`let`, `for`).
    pub kind: BindingKind,
}

impl Binding {
    pub fn plain(name: impl Into<String>) -> Binding {
        Binding {
            name: name.into(),
            path: Vec::new(),
            default: None,
            span: Span::builtin(),
            kind: BindingKind::Parameter,
            ty: Type::Any,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParamShape {
    /// The names the parameter binds; a record pattern binds several. Each carries the reads
    /// that reach it, so a nested or renamed field is written where the body reads it.
    pub bindings: Vec<Binding>,
    pub ty: Type,
    /// Whether the source wrote `{ … }`, which stays a record pattern even when it binds
    /// one name: `({ pkgs, ... }) => …` takes a set, not a positional argument.
    pub record: bool,
    /// Whether the pattern ended with `...`, which the generated one has to keep: the
    /// caller passes more than the pattern names.
    pub rest: bool,
    /// Whether the source wrote `[ … ]`: the argument is a list and the names bind by
    /// position, which the target language has no pattern for.
    pub list: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Arm {
    pub pattern: PatternShape,
    pub body: TypedExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatternShape {
    /// Matches anything, and binds the whole value under the name the arm wrote, if any.
    Wildcard {
        bindings: Vec<Binding>,
    },
    /// Matches a variant member and binds the names its payload pattern carries.
    Variant {
        name: String,
        bindings: Vec<Binding>,
    },
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binary {
    Pipe,
    Range,
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Concat,
    Merge,
    Mul,
    Div,
    /// `mod`: the remainder of an integer division.
    Mod,
    Coalesce,
    HasAttr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unary {
    Not,
    Neg,
}

/// A default the type states for one field of a record, and what it states for that field's
/// own records: `Map<Str, Submodule { port: Port = 80 }>` is one field whose entries state
/// one.
///
/// A default is an expression, and a type cannot hold one; the two travel side by side so
/// the target submodule states the same defaults the source did.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDefault {
    /// The value the field falls back to, when the type gives one.
    pub value: Option<TypedExpr>,
    /// The defaults the field's own records state, by their field names. A field may state
    /// these without stating one of its own.
    pub children: std::collections::BTreeMap<String, FieldDefault>,
}

/// The text a failing option contract throws.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// `where 1..10`: the compiler writes the sentence, and the position of the declaration
    /// is put in front of it where the contract is rendered.
    Composed(String),
    /// `assert cond else "…"`: the source chose the words, which stand as written.
    Written(TypedExpr),
    /// `assert cond`: nothing was written, so the renderer states the fact itself.
    Bare,
}

/// An option a body declares, as the module wrapper needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredOption {
    pub path: Vec<String>,
    pub ty: Type,
    /// Defaults the type states for the fields of a record it holds, by field name. The
    /// type carries the shape, and an expression cannot live in it; the option's own
    /// rendering needs both, so they travel beside it.
    pub field_defaults: std::collections::BTreeMap<String, FieldDefault>,
    pub default: Option<TypedExpr>,
    pub docs: Vec<String>,
    /// `private options { … }`: the option is the module's own, and the target language is
    /// told so with `internal`.
    pub private: bool,
    /// `port: Port where 1..65535`: the conditions the value must satisfy, each with the text
    /// a failure names.
    pub asserts: Vec<(TypedExpr, Failure)>,
    /// `@nixType(lib.types.listOf(…))`: the target option type, written rather than derived.
    pub nix_type: Option<TypedExpr>,
    /// `@internal`: the option is the module's own, as `private options` says.
    pub internal: bool,
    /// `@example(8080)`: what the documentation shows as a value.
    pub example: Option<TypedExpr>,
    /// `@defaultText("pkgs.gallery")`: what the documentation shows instead of the
    /// default's value, which cannot be read out of a derivation.
    pub default_text: Option<TypedExpr>,
    pub span: Span,
}

/// `emit xs += { value = "b", id = "b", after = ["c"] }`: one entry of a list whose order is
/// a partial order over the ids. The ids are written literals, so the compiler sorts them.
#[derive(Debug, Clone, PartialEq)]
pub struct Order {
    pub id: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

/// A block: a sequence of statements whose value is the last expression, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct TypedBlock {
    pub statements: Vec<Statement>,
    pub value: Option<Box<TypedExpr>>,
}

/// A statement inside a block or a module body.
#[derive(Debug, Clone, PartialEq)]
pub enum Statement {
    Let {
        names: Vec<String>,
        ty: Type,
        value: TypedExpr,
        span: Span,
    },
    /// A local of the frame taking a new value: `x = x + 1`.
    ///
    /// The name the replacement is written as is a version of the declared one
    /// (`x__2`), decided where the assignment was read, so a read above it still names the
    /// version in force there. A `let` declares; this replaces.
    Bind {
        target: String,
        ty: Type,
        value: TypedExpr,
        span: Span,
    },
    Emit {
        path: Vec<nxl_core::unit::Segment>,
        /// The keys a dynamic segment stands for, by the label the path uses. A quoted
        /// segment with an interpolation is one of these.
        dynamic: Vec<(String, TypedExpr)>,
        value: TypedExpr,
        /// `+=`: the value joins with what is there instead of replacing it. A list
        /// concatenates and a record merges; a string is concatenated with `+`.
        append: bool,
        /// `emit xs += { value, id, after [ … ] }`: the entry's place among the others
        /// written to the same path, as a partial order over the ids.
        order: Option<Order>,
        span: Span,
    },
    Expr(TypedExpr),
    Assert {
        condition: TypedExpr,
        /// The `else` text: what the target language reports when the check fails.
        message: Option<TypedExpr>,
        span: Span,
    },
    /// A construct whose handling belongs to a later stage; it is kept opaque so the shape
    /// of the program is still visible.
    Opaque {
        what: String,
        span: Span,
    },
}

/// A package set as a value, elaborated.
#[derive(Debug, Clone, PartialEq)]
pub struct EnvValue {
    pub base: TypedExpr,
    pub config: Option<TypedExpr>,
    pub overlays: Vec<TypedExpr>,
}

/// A configuration constructor's body, elaborated.
#[derive(Debug, Clone, PartialEq)]
pub struct HostValue {
    /// `host`, `home` or `darwin`.
    pub constructor: String,
    /// The system, as written or computed.
    pub system: TypedExpr,
    /// `env = <package set>`: the set the configuration is built in, as a function of the
    /// system.
    pub environment: Option<TypedExpr>,
    /// `args { … }`.
    pub args: Option<TypedExpr>,
    /// `overlays += [ … ]`.
    pub overlays: Vec<TypedExpr>,
    /// `mount …` and `import nix …`.
    pub modules: Vec<HostPiece>,
    /// `homeUsers(…) { … }`.
    pub home_users: Option<HostUsers>,
    /// `checks { "<name>" = <derivation>; }`: what this host adds to `flake.checks.<its
    /// system>`. A member may read `self`, which is the host's own configuration.
    pub checks: Vec<(String, TypedExpr)>,
}

/// One piece of a configuration's module list.
#[derive(Debug, Clone, PartialEq)]
pub enum HostPiece {
    One(TypedExpr),
    Mapped {
        binding: String,
        source: TypedExpr,
        /// The body, which may hold further pieces: a `for` inside a `for` repeats what the
        /// inner one produces, not only the mounts written directly in it.
        body: Vec<HostPiece>,
    },
    /// `if <cond> { … }` whose condition is only known at evaluation time: the body is
    /// present or absent, so it is `lib.optionals`.
    Optional {
        condition: TypedExpr,
        body: Vec<HostPiece>,
    },
    /// `emit a.b = value` at the top of a host: one attribute of the configuration.
    EmittedOnce {
        path: Vec<String>,
        value: TypedExpr,
    },
    /// `for v in xs { emit a.${v.name}.b = value }`: one attribute set, built from the list.
    Emitted {
        binding: String,
        source: TypedExpr,
        /// The static names before the segment that runs at evaluation time.
        prefix: Vec<String>,
        /// That segment.
        dynamic: TypedExpr,
        /// The static names after it, with the value at its end.
        suffix: Vec<String>,
        value: TypedExpr,
    },
}

/// A configuration's Home Manager block.
#[derive(Debug, Clone, PartialEq)]
pub struct HostUsers {
    pub options: Option<TypedExpr>,
    /// User name to the modules it mounts. A name bound by a loop arrives as `None`, with
    /// the loop's binding beside it.
    pub users: Vec<(Option<String>, Vec<TypedExpr>)>,
    pub loop_binding: Option<String>,
    pub loop_source: Option<TypedExpr>,
}

/// The priority a write carries when the value is a `lib.mkForce` or `lib.mkDefault` call.
///
/// The name alone is not enough: a record of one's own may hold a field called `mkDefault`,
/// and reading that call as a priority would drop every argument but the first. The base
/// must be the `lib` a module or a package body has as a parameter.
pub fn priority_call(expr: &TypedExpr) -> Option<&str> {
    let ExprKind::Call { callee, .. } = &expr.kind else {
        return None;
    };
    let ExprKind::Field { base, name, .. } = &callee.kind else {
        return None;
    };
    if name != "mkForce" && name != "mkDefault" {
        return None;
    }
    match &base.kind {
        ExprKind::Ambient(base) | ExprKind::Local { name: base, .. } if base == "lib" => Some(name),
        _ => None,
    }
}

/// The value a priority call wraps: `lib.mkDefault v` is `v` at a lower priority.
pub fn priority_argument(expr: &TypedExpr) -> Option<&TypedExpr> {
    priority_call(expr)?;
    let ExprKind::Call { arguments, .. } = &expr.kind else {
        return None;
    };
    arguments.first()
}
