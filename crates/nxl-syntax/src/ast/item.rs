//! The declarations a file holds: a module, a package, an interface, the flake's own.

use nxl_diagnostics::Span;

use super::expr::{BlockExpr, Expr, PathLit, RecordExpr};
use super::pattern::{Param, Pattern};
use super::ty::Type;
use super::{AttrPath, Attribute, Docs, ImportItem, Segment, Text};

#[derive(Debug, Clone, PartialEq)]
pub struct InterfaceDecl {
    pub name: Text,
    pub members: Vec<InterfaceMember>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InterfaceMember {
    /// `type ServiceUnit`: a type the implementation chooses.
    Abstract { name: Text, docs: Docs, span: Span },
    /// `unit: (name: Str) -> Unit`.
    Operation {
        name: Text,
        ty: Type,
        docs: Docs,
        attrs: Vec<Attribute>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Generic {
    pub name: Text,
    /// The bound after the colon, which is a name such as `BuildEnv` or `ServiceHost`.
    pub bound: Option<Type>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ModuleHeader {
    /// `module(params) users.alice { … }` and `module a.b { … }`: this file contributes at
    /// that path.
    Placed {
        params: Vec<Param>,
        path: Option<AttrPath>,
    },
    /// `module Name<T> implements I { … }`: a template or an adapter.
    Template {
        name: Text,
        generics: Vec<Generic>,
        params: Vec<Param>,
        implements: Vec<Type>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModuleDecl {
    pub header: ModuleHeader,
    pub body: Vec<ModuleItem>,
    pub span: Span,
    /// Where the head sits: from the keyword to the brace that opens the body. A diagnostic
    /// about the declaration points there rather than at the body it holds.
    pub head: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlakeDecl {
    pub description: Option<Expr>,
    pub outputs: Option<Expr>,
    /// `systems = [ … ]`: the systems every exported product is produced for.
    pub systems: Option<Expr>,
    /// `inputs { … }`: the external inputs. It sits in the block because the block is what
    /// the inputs are read by: a declaration outside it has no inputs to name.
    pub inputs: Option<InputsDecl>,
    /// `export <target>`: what the flake hands out. They sit here rather than at the top of
    /// the file, so one block says everything a flake is.
    pub exports: Vec<ExportDecl>,
    /// `let name = …`: a helper the exports read, scoped to the block.
    pub bindings: Vec<LetItem>,
    pub span: Span,
}

/// One thing a flake exports.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportDecl {
    pub target: ExportTarget,
    pub docs: Docs,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExportTarget {
    /// `export packages from ./packages/** { derive checks = true; exclude = [ … ] }`
    Packages {
        /// The directory the packages are discovered under, as written.
        from: Expr,
        /// The options after the glob: `env`, `bind`, `derive …`, `exclude`.
        options: Vec<ExportOption>,
    },
    /// `export nixosConfigurations { host1 = host("x86_64-linux") { … } }`
    Configs {
        /// `nixosConfigurations`, `homeConfigurations` or `darwinConfigurations`.
        slot: Text,
        entries: Vec<ConfigEntry>,
    },
    /// `export overlays { default = self.repoOverlay }` or `export overlays.default = …`
    Named {
        /// The slot: `overlays`, `nixosModules`, `apps`, `checks`, or any other output.
        slot: Text,
        /// The one entry a dotted target names, as in `overlays.default`.
        name: Option<Text>,
        /// A record of entries, or one expression for a single-entry slot.
        value: Expr,
    },
}

/// One configuration a `Configs` export names.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigEntry {
    pub name: Text,
    /// `host1 = mkHost(cfg)`: the configuration as a value, when it is not a constructor.
    pub value: Option<Expr>,
    /// The target the configuration evaluates for.
    pub system: Text,
    /// The framework constructor: `host`, `home` or `darwin`.
    pub constructor: Text,
    pub items: Vec<ExportOption>,
    pub span: Span,
}

/// One option of an export: words, then a value or a record.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportOption {
    /// `derive checks` is two words; `env` is one.
    pub head: Vec<Text>,
    pub value: Option<Expr>,
    pub record: Option<RecordExpr>,
    /// `homeUsers(useGlobalPkgs = true) { … }`: the words in the parentheses.
    pub options: Option<RecordExpr>,
    /// `overlays += [ … ]`, as opposed to `overlays = [ … ]`.
    pub appended: bool,
    /// `emit a.${b}.c = …`: the target, one segment at a time, so a segment that runs at
    /// evaluation time stays an expression.
    pub path: Vec<Segment>,
    /// `homeUsers(…) { alice = { … } }`: one body of items per user. The key is a segment so
    /// `[u] = { … }` can name a user the enclosing loop binds.
    pub users: Vec<(Segment, Vec<ExportOption>)>,
    /// `if <expr> { … }`: items a compile-time condition selects.
    pub condition: Option<Expr>,
    pub branch: Vec<ExportOption>,
    /// `for name in <expr> { … }`: items repeated for every element of a list.
    pub loop_binding: Option<Text>,
    pub loop_source: Option<Expr>,
    pub span: Span,
}

/// The external inputs a flake declares, in the typed form.
#[derive(Debug, Clone, PartialEq)]
pub struct InputsDecl {
    pub entries: Vec<InputEntry>,
    pub span: Span,
}

/// One input: `shared nixpkgs = flake("github:NixOS/nixpkgs/nixos-unstable")`.
#[derive(Debug, Clone, PartialEq)]
pub struct InputEntry {
    /// `shared` aligns this input's dependants to it; `isolated` keeps it out of that.
    pub qualifier: Option<InputQualifier>,
    /// `flake` or `source`; the constructor says the same when it is left out.
    pub kind: Option<InputKind>,
    pub name: Text,
    pub source: Expr,
    /// A record after the source, merged into the input's attributes: the follows a
    /// `shared` input does not cover, and anything else the target language accepts.
    pub extra: Option<RecordExpr>,
    pub docs: Docs,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputQualifier {
    Shared,
    Isolated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Flake,
    Source,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PackageDecl {
    pub name: Text,
    pub generics: Vec<Generic>,
    /// `package x from prev.x { … }`.
    pub from: Option<AttrPath>,
    /// `package x … as overlay { … }`: the package replaces the upstream attribute of the
    /// same name rather than standing beside it.
    pub overlay: bool,
    pub body: Vec<ModuleItem>,
    pub docs: Docs,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeAlias {
    pub name: Text,
    pub generics: Vec<Generic>,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LetItem {
    pub pattern: Pattern,
    pub ty: Option<Type>,
    pub value: Expr,
    pub span: Span,
}

/// One reassignment: a single name, and the value that replaces the version in force.
#[derive(Debug, Clone, PartialEq)]
pub struct AssignItem {
    pub name: Text,
    /// The name alone, which is what an editor's request about `x` in `x = value` means.
    pub name_span: Span,
    pub value: Expr,
    pub span: Span,
}

// ---------------------------------------------------------------- module bodies

#[derive(Debug, Clone, PartialEq)]
pub enum ModuleItem {
    Let(LetItem),
    /// `x = value`: the local a `let` declared above takes a new value. It is not a
    /// declaration, so the name has to be one this frame already binds mutably.
    Assign(AssignItem),
    Options(OptionsBlock),
    Imports {
        modules: Vec<Expr>,
        span: Span,
    },
    /// `mount ./modules/**`: a module set, expanded where it stands.
    Mount(MountItem),
    Emit(EmitItem),
    Use(UseItem),
    Assert(AssertItem),
    Build(BuildItem),
    Import(ImportItem),
    TypeAlias(TypeAlias),
    Expr(Expr),
    Error {
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptionsBlock {
    pub private: bool,
    pub entries: Vec<OptionEntry>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OptionEntry {
    Field(OptionField),
    /// `hardware.monitors { … }`: the entries below live under the prefix. A
    /// `private options { … }` written inside a block is the same shape with no prefix: its
    /// entries stay out of the documented interface, like the module body's own form.
    Group {
        path: AttrPath,
        entries: Vec<OptionEntry>,
        private: bool,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptionField {
    pub name: Text,
    pub ty: Type,
    pub default: Option<Expr>,
    // A `where` clause belongs to the type: `port: Int where 1..65535`.
    pub asserts: Vec<AssertClause>,
    pub docs: Docs,
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssertClause {
    pub condition: Expr,
    /// The `else` text, which is a value the compiler keeps for the failure message.
    pub message: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmitOp {
    /// `emit path = value`
    Set,
    /// `emit path += value`
    Append,
    /// `emit path { … }`: the value is the record written after the target.
    Record,
    /// `emit Host.service("x", { … })`: the call is the statement and yields `Unit`.
    Call,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmitItem {
    pub target: Expr,
    pub op: EmitOp,
    /// Absent for [`EmitOp::Call`], where the call itself carries the value.
    pub value: Option<Expr>,
    pub poset: Option<PosetBlock>,
    /// `@root emit …`: the target is a path in the configuration tree, not an option of this
    /// module.
    pub root: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PosetBlock {
    pub value: Expr,
    pub id: Option<Expr>,
    pub before: Vec<Expr>,
    pub after: Vec<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnvExpr {
    pub items: Vec<ExportOption>,
    pub span: Span,
}

/// `package { … }` where a value is expected: the body of a package, and the derivation it
/// builds is the value. It has no name, so nothing publishes it and nothing names it in
/// `packages.<system>`.
#[derive(Debug, Clone, PartialEq)]
pub struct PackageExpr {
    /// `package from <anything but prev> { … }`: the derivation to transform.
    pub from: Option<AttrPath>,
    /// `package { … } as overlay`: parsed so the value can say why it is refused.
    pub overlay: bool,
    pub body: Vec<ModuleItem>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HostExpr {
    /// `host`, `home` or `darwin`.
    pub constructor: Text,
    /// The system the configuration is evaluated for. It may be written out or computed,
    /// because the framework takes it as a value.
    pub system: Option<Box<Expr>>,
    pub items: Vec<ExportOption>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MountItem {
    /// The path as written, stars included.
    pub path: Text,
    /// Whether the path ends in `/**`, which takes every `.nxl` file under it.
    pub glob: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UseItem {
    /// The file the template is declared in, when the use names it: `use ./x.nxl { … }`.
    /// Naming the source here is what keeps a template out of a global namespace.
    pub source: Option<PathLit>,
    pub target: AttrPath,
    pub generics: Vec<Type>,
    pub arguments: Option<RecordExpr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssertItem {
    pub condition: Expr,
    pub message: Option<Expr>,
    pub span: Span,
}

/// The partition of a package body an attribute belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// `pname`, `version`, `src`, `builder`: what the package is, before any derivation.
    Identity,
    Meta,
    Args,
    Build,
    /// `deps { tool += … }`: what the derivation is built against.
    Deps,
    /// `tests { name = … }`: verification derivations.
    Tests,
    Passthru,
}

impl Section {
    pub fn name(self) -> &'static str {
        match self {
            Section::Identity => "identity",
            Section::Meta => "meta",
            Section::Args => "args",
            Section::Build => "build",
            Section::Deps => "deps",
            Section::Tests => "tests",
            Section::Passthru => "passthru",
        }
    }
}

/// `=`, `+=`, `-=` and `&=`: what an entry does with the value it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateOp {
    Assign,
    Add,
    Remove,
    /// `&=`: the record the attribute already holds, joined with the one written.
    Merge,
}

/// One `name op value` of a section, and of the dotted shorthand that writes one.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionEntry {
    /// `platforms`, or the role of a dependency: `tool`, `lib`, `runtime`, `path`, `test`,
    /// `dev`.
    pub path: Vec<Text>,
    pub op: UpdateOp,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BuildItem {
    /// `meta { … }`, `build.patches += [ … ]`: one section of the body, with the entries it
    /// was written as.
    Section {
        section: Section,
        entries: Vec<SectionEntry>,
        span: Span,
    },
    /// `builder = <expr>`: the call the derivation comes from, such as
    /// `rustPlatform.buildRustPackage`.
    Builder(Expr),
    /// `phase build { … }`, `phase postInstall.completions { … }`, `phase raw build { … }`.
    Phase {
        name: AttrPath,
        /// `raw`: the phase is written whole, with no `runHook` calls wrapped around it.
        raw: bool,
        body: BlockExpr,
    },
    From {
        target: Option<AttrPath>,
        body: Option<BlockExpr>,
        value: Option<Expr>,
    },
    Run(Expr),
    Order {
        before: bool,
        target: Expr,
    },
    Main(Expr),
}
