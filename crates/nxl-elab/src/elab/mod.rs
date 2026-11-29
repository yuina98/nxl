//! Type-directed elaboration: walking the AST while checking, producing Core.
//!
//! The pass refuses to build a node whose type it cannot state, so a Core expression is
//! well-typed by construction. Where a shape is unknown — a value read from `pkgs`, an
//! attribute the option row does not declare — the checker takes `Any` and records a
//! contract point rather than guessing, which is what keeps the gradual boundary in one
//! place.
//!
//! This module holds the elaborator's state, the file-level dispatch and the vocabulary a
//! diagnostic is written in; every other concern lives in a submodule of its own.

use nxl_core::{Effect, EffectRow, Label, Row, Stage, Type};
use nxl_diagnostics::{Code, Diagnostic, Severity, Span};
use nxl_syntax::ast;

use crate::core::*;
use crate::core::{CoreBuild, CoreEntry, CorePackage, HostUsers, HostValue};
use crate::env::Env;
use crate::resolve::World;

/// A `type` alias as it was written: the names it takes and the body they stand for.
#[derive(Debug, Clone)]
pub(crate) struct AliasSource {
    pub(crate) generics: Vec<String>,
    pub(crate) body: ast::Type,
}

pub struct Elaborator<'a> {
    file: &'a ast::File,
    env: Env,
    world: &'a World,
    /// The witnesses for the package this file declares.
    lock: &'a nxl_lock::Lockfile,
    /// The lock nodes a fetch has already taken, so a package with several of them hands
    /// each source its own.
    spent_fetches: std::collections::BTreeSet<String>,
    /// The package being elaborated, which names its lock nodes.
    package_name: Option<String>,
    /// Whether the package being elaborated starts from a derivation underneath, which is
    /// what `old` names inside it.
    package_base: Option<bool>,
    /// The package sets the package being elaborated names, `Sys` first.
    package_generics: Vec<String>,
    /// The option namespace of the module being elaborated, if it has one.
    self_path: Option<String>,
    /// Whether a module body is what is being elaborated, which is where `self` names the
    /// module's own place. A value file and a package body bind nothing called `self`.
    in_module_body: bool,
    /// What `self` means where an option's assertion is checked: the value the apply receives.
    self_override: Option<TypedExpr>,
    /// The effects the surrounding declaration handles. A `use` may only bring in a template
    /// whose effects are all handled here.
    handled: EffectRow,
    /// `type HostConfig = { … }`, by the name the body binds it to. The core type says what
    /// the name means, and an option's rendering also needs the defaults the written type
    /// states, which live in the syntax; that is why the source is kept beside it.
    /// A `type` alias's parameters and body, kept as syntax: `Pair<A, B>` is expanded where it
    /// is used, with the arguments the use site wrote put in place of the parameters.
    type_sources: std::collections::BTreeMap<String, AliasSource>,
    /// The aliases being expanded, so a cycle stops instead of recurring.
    expanding_aliases: Vec<String>,
    /// Templates being instantiated, so a template that uses itself is reported instead of
    /// recursing forever.
    instantiating: Vec<String>,
    /// The options the current body declares, in source order.
    declared_options: Vec<DeclaredOption>,
    /// Generic parameters bound to an adapter: `use F2<HomeHost>` binds `H` to `HomeHost`.
    adapter_bindings: std::collections::BTreeMap<String, crate::resolve::Adapter>,
    /// Adapters whose record the product does not carry: a module body's
    /// `let Name: Interface = { … }` is compile-time only, while a file-level one is a value
    /// the product binds, so only these may not be read as one.
    compile_only_adapters: std::collections::BTreeSet<String>,
    /// A `let` bound to a function that writes configuration, by the identity of its
    /// binding, with the body a call is inlined from: the writes have to land in the
    /// caller's statement list, and the identity keeps a rebinding of the name apart.
    writers: std::collections::BTreeMap<nxl_core::SymbolId, ast::LambdaExpr>,
    /// Parameters whose declared type is an interface, innermost last. An operation is
    /// inlined only on an adapter the compiler knows, so a call on one of these would write
    /// nothing; the stack is what lets the call site say so instead.
    interface_parameters: Vec<std::collections::BTreeMap<String, String>>,
    /// Whether an unbound name is a mistake. In a configuration body it is; in a package
    /// body the builder's own vocabulary (`track`, `fetchGitHub`, `build`, …) is in scope, so
    /// a free name there is a name the builder resolves.
    strict_names: bool,
    /// Whether the `options` block being read is a `private options` one.
    options_private: bool,
    /// Whether the expression being read sits where a module is expected — an `imports` entry
    /// or a `mount`. There a directory or a `.nix` names a module; elsewhere it is a path.
    module_list: bool,
    /// The `before`/`after` a phase step states, collected while its body is walked.
    ordering: Vec<(bool, String)>,
    /// The symbol each `let` of the body being walked writes, by where it was written and the
    /// source name it binds: a body that rebinds a name writes two statements, each with a
    /// name of its own.
    body_symbols: Vec<std::collections::BTreeMap<u32, Vec<(String, String)>>>,
    /// Where the file's one placed module is, so a second is reported.
    placed_module: Option<Span>,
    /// Where the file's one value is, so a second top-level expression is reported instead of
    /// being read as a value that takes the first one's place.
    placed_value: Option<Span>,
    /// Whether the body being walked belongs to a template: a mixin's body is a package's
    /// (`build`, `deps`, `builder`), while a placed module's body is a configuration.
    in_template: bool,
    /// The frames of the bodies being walked, innermost last. A frame is one statement list,
    /// and it is what a reassignment may reach: the `let`s declared in it, with the version
    /// each of them is at now.
    frames: Vec<Frame>,
    /// The next name a joined version is given, so two joins never share one.
    next_join: u32,
    /// Whether the block about to be walked is the branch of an `if` in statement position.
    /// Such a branch acts on the enclosing body's locals, so it keeps that frame; the flag is
    /// consumed by the first block that reads it, so a block nested inside the branch is a
    /// frame of its own again.
    shares_frame: bool,
    next_var: u32,
    /// Whether the expression being read is the value of a `let`. Only there does an
    /// unannotated parameter become a variable: a callback written in place stays gradual,
    /// which is what the corpus of module bodies expects.
    in_let_value: bool,
    /// The bindings unification has made between type variables and the types they stand
    /// for. Every read of a stored type is zonked through this list, so a variable bound by
    /// one use is the same type at the next.
    substitutions: Vec<(nxl_core::TypeVar, Type)>,
    /// The labels a row variable instantiated from another file's scheme may not gain. A
    /// scheme carries the constraints its exporter derived, and they are enforced here
    /// because this is the file whose unifier binds the variable.
    row_lacks: Vec<(nxl_core::TypeVar, Label)>,
    /// The `.nxl` files this file imports for their value and whose type is not known yet.
    /// The driver compiles them for their scheme, so the next check of this file reads a
    /// record instead of `Any`.
    value_imports: Vec<std::path::PathBuf>,
    pub diagnostics: Vec<Diagnostic>,
    /// Every place where `Any` met a shape, so a later pass can emit a contract.
    pub contracts: usize,
    /// Every read of a local name, paired with the declaration it resolved to. This is what
    /// an editor's definition and reference requests read, so the visibility rule lives here
    /// and nowhere else.
    pub resolutions: Vec<(Span, Span, crate::core::BindingKind)>,
    /// Every expression the flake pass elaborated. A flake declaration is not a top-level
    /// item, so these are what a hover inside its exports reads.
    flake_values: Vec<TypedExpr>,
}

mod adapter;
mod expr;
pub mod flake;
mod frame;
mod module;
mod options;
mod package;
mod pattern;
mod string_path;
mod types;
mod writer;

// Re-exported so the crate's other modules keep naming these through `elab`.
pub(crate) use frame::Frame;
pub use module::render_path;
pub use pattern::{pattern_names, pattern_names_at, pattern_span, projected, with_default};
pub(crate) use string_path::inner_path;
pub use types::{base_of_literal, literal_of_written, type_of};

/// A top-level item after checking.
#[derive(Debug, Clone)]
pub enum TopItem {
    Module(CoreModule),
    Package(CorePackage),
    Let {
        ty: Type,
        value: TypedExpr,
        /// The names the pattern binds: `let { a, b } = record` binds the *fields*, and each
        /// name carries the projection that reads it where the value is bound.
        bindings: Vec<Binding>,
    },
    Value(TypedExpr),
    Interface {
        name: String,
        operations: Vec<(String, Type)>,
    },
    Alias,
    /// `import "./x.nxl" as L`: the file's value under the alias, so a value file may read
    /// what another one exports.
    Import {
        name: String,
        source: String,
    },
}

#[derive(Debug, Clone)]
pub struct CoreModule {
    pub statements: Vec<Statement>,
    pub options: Vec<DeclaredOption>,
    /// The path the module places itself at, if it has one.
    pub self_path: Option<String>,
    /// The module arguments it reads, in written order: the generated function takes these.
    pub params: Vec<String>,
    /// Where the module keyword sits, so `_file` can name the line.
    pub span: Span,
    /// Where the head sits: from the keyword to the brace that opens the body, which is what
    /// a diagnostic about the declaration itself points at.
    pub head: Span,
    /// Whether this is a template rather than a placed module: a template is a library its
    /// `use` sites supply, so it has no place in the configuration tree.
    pub template: bool,
    pub effects: EffectRow,
}

/// What checking one file produced.
pub struct FileElaboration {
    pub items: Vec<TopItem>,
    pub diagnostics: Vec<Diagnostic>,
    pub contracts: usize,
    /// Every read of a local name and the declaration it resolved to.
    pub resolutions: Vec<(Span, Span, crate::core::BindingKind)>,
    /// Every name the file declares, with the region it is visible in.
    pub bindings: Vec<crate::core::ScopedBinding>,
    /// The bindings unification made, so the file's value type is read as it stands.
    pub substitutions: Vec<(nxl_core::TypeVar, Type)>,
    /// The `.nxl` files imported for their value whose type is not known yet, keyed the way
    /// `Declared::values` keys a scheme.
    pub value_imports: Vec<std::path::PathBuf>,
}

/// The narrowest class a failure belongs to, for a reader who wants the rule rather than
/// "types do not fit".
pub(crate) fn class_of(error: &nxl_core::unify::UnifyError) -> nxl_diagnostics::Code {
    use nxl_core::unify::UnifyError as E;
    match error {
        E::StageMismatch { .. } => nxl_diagnostics::Code::Stage,
        E::MissingFields { .. } | E::ExtraFields { .. } | E::DuplicateFields { .. } => {
            nxl_diagnostics::Code::Row
        }
        _ => nxl_diagnostics::Code::Type,
    }
}

pub(crate) fn describe(error: &nxl_core::unify::UnifyError) -> String {
    use nxl_core::unify::UnifyError as E;
    match error {
        E::Mismatch { expected, found } => format!("{expected} does not meet {found}"),
        E::MissingFields { missing } => {
            let names: Vec<String> = missing.iter().map(|label| label.0.clone()).collect();
            format!("missing field(s) {}", names.join(", "))
        }
        E::ExtraFields { extra } => {
            let names: Vec<String> = extra.iter().map(|label| label.0.clone()).collect();
            format!("unexpected field(s) {}", names.join(", "))
        }
        // A row variable stands for the fields a record adds, so it may not already hold one
        // of them: `{ a } & { a }` is one field written twice, not two.
        E::DuplicateFields { duplicated } => {
            let names: Vec<String> = duplicated.iter().map(|label| label.0.clone()).collect();
            format!("field(s) {} written in both records", names.join(", "))
        }
        E::StageMismatch {
            expected_stage,
            found_stage,
        } => format!(
            "a {expected_stage:?} value cannot stand where a {found_stage:?} value is required"
        ),
        E::EffectMismatch { expected, found } => format!(
            "effects {:?} do not meet {:?}",
            expected.effects(),
            found.effects()
        ),
        E::Occurs(id, _) => format!("the type variable t{id} would contain itself"),
    }
}

/// The candidate closest to a written name, when it is close enough to be a typo.
pub(crate) fn nearest<'a>(
    candidates: impl IntoIterator<Item = &'a str>,
    written: &str,
) -> Option<String> {
    let mut best: Option<(usize, &str)> = None;
    for candidate in candidates {
        if candidate == written {
            continue;
        }
        let distance = edit_distance(written, candidate);
        if distance > 2 {
            continue;
        }
        if best.is_none_or(|(closest, _)| distance < closest) {
            best = Some((distance, candidate));
        }
    }
    best.map(|(_, candidate)| candidate.to_string())
}

/// The members as borrowed names, so `nearest` can take them.
pub(crate) fn written_among(members: &[String]) -> impl Iterator<Item = &str> {
    members.iter().map(String::as_str)
}

/// How many single-character insertions, deletions or replacements turn one word into the
/// other.
pub(crate) fn edit_distance(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0; right.len() + 1];
    for (row, character) in left.iter().enumerate() {
        current[0] = row + 1;
        for (column, other) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(character != other);
            current[column + 1] = substitution
                .min(previous[column + 1] + 1)
                .min(current[column] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

/// How many edits turn one name into the other, counting insertions, deletions and
/// substitutions. Both strings are short (an option or hook name), so the table is two rows.

/// How many edits a name of this length may be off by before it is no longer a misspelling
/// of a known name. Names of three characters allow one; longer ones allow two, which covers
/// a swapped pair (`prot` for `port`) as well as a dropped letter.
pub(crate) fn misspellings(name: &str) -> usize {
    if name.chars().count() <= 3 { 1 } else { 2 }
}

impl<'a> Elaborator<'a> {
    pub fn new(
        file: &'a ast::File,
        env: Env,
        world: &'a World,
        lock: &'a nxl_lock::Lockfile,
    ) -> Elaborator<'a> {
        Elaborator {
            file,
            env,
            world,
            lock,
            spent_fetches: std::collections::BTreeSet::new(),
            package_name: None,
            package_base: None,
            package_generics: Vec::new(),
            self_path: None,
            in_module_body: false,
            self_override: None,
            handled: EffectRow::of([Effect::Config, Effect::Fail, Effect::Order]),
            type_sources: std::collections::BTreeMap::new(),
            expanding_aliases: Vec::new(),
            next_var: 1,
            in_let_value: false,
            substitutions: Vec::new(),
            row_lacks: Vec::new(),
            value_imports: Vec::new(),
            frames: Vec::new(),
            next_join: 1,
            shares_frame: false,
            diagnostics: Vec::new(),
            contracts: 0,
            resolutions: Vec::new(),
            flake_values: Vec::new(),
            instantiating: Vec::new(),
            declared_options: Vec::new(),
            adapter_bindings: std::collections::BTreeMap::new(),
            compile_only_adapters: std::collections::BTreeSet::new(),
            writers: std::collections::BTreeMap::new(),
            interface_parameters: Vec::new(),
            strict_names: true,
            options_private: false,
            module_list: false,
            ordering: Vec::new(),
            body_symbols: Vec::new(),
            placed_module: None,
            placed_value: None,
            in_template: false,
        }
    }

    pub(crate) fn fresh(&mut self) -> Type {
        let id = self.next_var;
        self.next_var += 1;
        Type::Variable(id)
    }

    /// A type with the substitutions made so far applied: a variable that has been bound is
    /// the type it stands for.
    pub(crate) fn zonk(&self, ty: &Type) -> Type {
        nxl_core::unify::substitute(ty, &self.substitutions)
    }

    /// Generalizes a type: the variables it states that nothing else in scope mentions are
    /// quantified, and each read of the binding gets fresh ones. A variable another binding
    /// already mentions stays shared, so one read cannot fix what another means.
    pub(crate) fn generalize(&self, ty: &Type) -> crate::env::Scheme {
        let ty = self.zonk(ty);
        let mut vars = std::collections::BTreeSet::new();
        crate::env::type_variables(&ty, &mut vars);
        let environment = self.env.free_variables();
        vars.retain(|var| !environment.contains(var));
        // The labels the rows beside a quantified row variable write are the constraint the
        // unifier would keep if the variable stayed one: a read of the binding makes the
        // variable fresh, so the constraint has to travel with it.
        let lacks = crate::summary::row_lacks(&ty)
            .into_iter()
            .filter(|(var, _)| vars.contains(var))
            .collect();
        crate::env::Scheme {
            ty,
            vars: vars.into_iter().collect(),
            lacks,
        }
    }

    /// A use of a generalized binding: each quantified variable becomes a fresh one, which
    /// is what lets `id` be read at one type here and another there.
    pub(crate) fn instantiate(&mut self, scheme: &crate::env::Scheme) -> Type {
        let mut fresh = Vec::with_capacity(scheme.vars.len());
        for var in &scheme.vars {
            fresh.push((*var, self.fresh()));
        }
        let lacks: Vec<(nxl_core::TypeVar, nxl_core::Label)> = scheme
            .lacks
            .iter()
            .filter_map(|(var, label)| {
                let index = scheme.vars.iter().position(|known| known == var)?;
                match &fresh[index].1 {
                    Type::Variable(id) => Some((*id, label.clone())),
                    _ => None,
                }
            })
            .collect();
        self.row_lacks.extend(lacks);
        let ty = if fresh.is_empty() {
            scheme.ty.clone()
        } else {
            nxl_core::unify::substitute(&scheme.ty, &fresh)
        };
        self.zonk(&ty)
    }

    /// A scheme another file exported, read here: every variable the scheme binds becomes a
    /// variable of this file, and the lacks constraints follow it.
    pub(crate) fn instantiate_scheme(&mut self, scheme: &crate::summary::TypeScheme) -> Type {
        let mut next = self.next_var;
        let (body, lacks) = {
            let mut fresh = || {
                let id = next;
                next += 1;
                id
            };
            scheme.instantiate(&mut fresh)
        };
        self.next_var = next;
        self.row_lacks.extend(lacks);
        self.zonk(&body)
    }

    /// Unifies two types and keeps the bindings, so the variables in them stay solved for
    /// whatever reads them next. Both sides are zonked first: a variable that already
    /// stands for a shape takes part as that shape.
    pub(crate) fn unify_types(
        &mut self,
        expected: &Type,
        found: &Type,
    ) -> Result<nxl_core::unify::Outcome, nxl_core::unify::UnifyError> {
        let expected = self.zonk(expected);
        let found = self.zonk(found);
        let outcome = nxl_core::unify::unify(&expected, &found)?;
        // A row variable an imported scheme generalized may not gain a label its exporter
        // wrote beside it: `{ name: Str, ..r }` is one `name`, not two. Both sides were
        // zonked above, so only a binding this meeting made can introduce the label.
        let gained = self.lacking_fields(&outcome);
        if !gained.is_empty() {
            return Err(nxl_core::unify::UnifyError::DuplicateFields { duplicated: gained });
        }
        self.substitutions.extend(outcome.substitutions.clone());
        Ok(outcome)
    }

    /// The labels this meeting gave a row variable that its scheme said it may not hold.
    fn lacking_fields(&self, outcome: &nxl_core::unify::Outcome) -> Vec<Label> {
        let mut gained = Vec::new();
        for (id, label) in &self.row_lacks {
            let bound = match outcome
                .substitutions
                .iter()
                .rev()
                .find(|(var, _)| var == id)
            {
                Some((_, bound)) => nxl_core::unify::substitute(bound, &outcome.substitutions),
                None => continue,
            };
            if let Type::Record(row) = bound
                && row.fields.contains_key(label)
            {
                gained.push(label.clone());
            }
        }
        gained.sort();
        gained.dedup();
        gained
    }

    /// The type a label has through a record's tail: the field a value wrote there when the
    /// row was opened with `..rest`.
    ///
    /// The tail is read through the substitutions: a row that came back from a call still
    /// names the variable it was written with, and the argument the call was given is what
    /// that variable stands for. A row that was already zonked names the tail record
    /// directly. `None` means the tail states nothing about the label — an unbound
    /// variable, a tail that met `Any`, a map's value type or a closed row — so the read
    /// stays gradual.
    pub(crate) fn tail_field(&mut self, written: &Type, label: &nxl_core::Label) -> Option<Type> {
        let Type::Record(row) = written.unstage_ref() else {
            return None;
        };
        let rest = self.zonk(row.rest.as_deref()?);
        match rest {
            Type::Record(tail) => tail.fields.get(label).map(|field| self.zonk(field)),
            _ => None,
        }
    }

    /// Reports a diagnostic that names the rule inside its class, for a class that holds
    /// several: `E113` rather than `E1`.
    pub(crate) fn error_rule(
        &mut self,
        code: Code,
        rule: &'static str,
        span: Span,
        message: impl Into<String>,
    ) {
        self.diagnostics
            .push(Diagnostic::error(code, span, message).with_rule(rule));
    }

    pub(crate) fn error(&mut self, code: Code, span: Span, message: impl Into<String>) {
        self.diagnostics
            .push(Diagnostic::error(code, span, message));
    }

    pub(crate) fn warn(&mut self, code: Code, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            ..Diagnostic::error(code, span, message)
        });
    }

    pub(crate) fn warn_rule(
        &mut self,
        code: Code,
        rule: &'static str,
        span: Span,
        message: impl Into<String>,
    ) {
        self.diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            ..Diagnostic::error(code, span, message).with_rule(rule)
        });
    }

    /// Records that `Any` met a shape, which a later pass turns into a contract.
    pub(crate) fn gradual(&mut self) {
        self.contracts += 1;
    }

    /// Elaborates one expression on its own, which is what the flake declaration's `outputs`
    /// needs: it is an expression, not a module body.
    pub fn expression_of(&mut self, expr: &ast::Expr) -> TypedExpr {
        let typed = self.infer(expr);
        self.flake_values.push(typed.clone());
        typed
    }

    /// The expressions the flake pass elaborated, taken so a caller may keep them beside the
    /// declaration's diagnostics.
    pub fn recorded_values(&mut self) -> Vec<TypedExpr> {
        std::mem::take(&mut self.flake_values)
    }

    /// What the environment declares, as the table a definition reads and the bindings a
    /// completion offers: the same two outputs whether the pass was a file's items or a
    /// flake declaration's exports.
    pub fn scopes(
        &mut self,
    ) -> (
        Vec<(Span, Span, crate::core::BindingKind)>,
        Vec<crate::core::ScopedBinding>,
    ) {
        // A name declared here is its own declaration: a request on it is answered by the
        // same table a read is, so nothing has to walk the tree to find it.
        let declarations = self
            .env
            .declarations()
            .iter()
            .map(|(_, span, kind)| (span.clone(), span.clone(), *kind));
        self.resolutions.extend(declarations);
        // What each name a body declares is called, and where it may be written, which is
        // what a completion offers.
        let bindings: Vec<crate::core::ScopedBinding> = self
            .env
            .declarations()
            .iter()
            .zip(self.env.declaration_regions())
            .map(|((name, span, kind), region)| crate::core::ScopedBinding {
                name: name.clone(),
                origin: span.clone(),
                kind: *kind,
                region: region.clone(),
            })
            .collect();
        (std::mem::take(&mut self.resolutions), bindings)
    }

    /// Type-checks every expression in the file and returns the typed top-level items.
    pub fn elaborate_file(mut self) -> FileElaboration {
        let mut items = Vec::new();
        for item in &self.file.items {
            if let Some(item) = self.top_item(item) {
                items.push(item);
            }
        }
        let (resolutions, bindings) = self.scopes();
        FileElaboration {
            items,
            diagnostics: self.diagnostics,
            contracts: self.contracts,
            substitutions: self.substitutions,
            resolutions,
            bindings,
            value_imports: self.value_imports,
        }
    }

    pub(crate) fn top_item(&mut self, item: &ast::Item) -> Option<TopItem> {
        match &item.kind {
            ast::ItemKind::Module(module) => {
                let item = self.module_item(module);
                if !item.template {
                    if self.placed_module.is_some() {
                        self.error_rule(
                            Code::Structure,
                            "E0433",
                            module.span.clone(),
                            "a file holds one module: the output of this file is the module it declares, so a second one has nowhere to go",
                        );
                    } else {
                        self.placed_module = Some(module.span.clone());
                    }
                }
                Some(TopItem::Module(item))
            }
            ast::ItemKind::Package(package) => Some(TopItem::Package(self.package(package))),
            ast::ItemKind::Let(let_item) => {
                let names = pattern_names(&let_item.pattern);
                for name in &names {
                    if name == nxl_core::reserved::SELF {
                        self.error_rule(
                            Code::Name,
                            "E0416",
                            item.span.clone(),
                            "`self` is a reserved name and cannot be bound".to_string(),
                        );
                    }
                }
                let mut written: Vec<(String, String)> = Vec::new();
                for (name, span) in pattern_names_at(&let_item.pattern) {
                    let symbol = self.env.bind_parameter_at(
                        name.clone(),
                        Type::Any,
                        &span,
                        crate::core::BindingKind::Let,
                    );
                    written.push((name, symbol));
                }
                let expected = let_item.ty.as_ref().map(|ty| self.ty(ty));
                // `let HomeHost: ServiceHost = { … }`: an interface annotation is checked
                // member by member, which is the one place an adapter is verified.
                if let (
                    Some(ast::Type {
                        kind: ast::TypeKind::Named { name, .. },
                        ..
                    }),
                    Some(_),
                ) = (let_item.ty.as_ref(), expected.as_ref())
                    && let Some(interface) = self.world.interface(name).cloned()
                {
                    let interface_name = name.clone();
                    self.check_adapter(name, &interface, &let_item.value);
                    for name in &names {
                        self.env.bind(name.clone(), self.interface_type(&interface));
                        // `let NixosHost: Host = { … }` is an adapter like the one a `use`
                        // supplies, so an operation it names is inlined where it is called —
                        // not only under `use Tpl<Adapter>`.
                        if let ast::ExprKind::Record(record) = &let_item.value.kind {
                            let mut fields = std::collections::BTreeMap::new();
                            let mut types = std::collections::BTreeMap::new();
                            for entry in &record.entries {
                                match (&entry.key, &entry.value) {
                                    (ast::RecordKey::Path(path), ast::RecordValue::Expr(value)) => {
                                        if let [ast::Segment::Name(field)] = path.as_slice() {
                                            fields.insert(field.clone(), value.clone());
                                        }
                                    }
                                    (
                                        ast::RecordKey::Type(type_name),
                                        ast::RecordValue::Type(ty),
                                    ) => {
                                        types.insert(type_name.clone(), ty.clone());
                                    }
                                    _ => {}
                                }
                            }
                            self.adapter_bindings.insert(
                                name.clone(),
                                crate::resolve::Adapter {
                                    fields,
                                    types,
                                    interface: interface_name.clone(),
                                    signatures: interface.operations.clone(),
                                    file: std::sync::Arc::new(self.file.clone()),
                                    source: std::path::PathBuf::new(),
                                },
                            );
                        }
                    }
                    let previous = self.in_let_value;
                    self.in_let_value = true;
                    let value = self.infer(&let_item.value);
                    self.in_let_value = previous;
                    let bindings = self.pattern_bindings(&let_item.pattern, &value.ty);
                    return Some(TopItem::Let {
                        ty: value.ty.clone(),
                        value,
                        bindings,
                    });
                }
                let previous = self.in_let_value;
                self.in_let_value = true;
                let value = self.check(&let_item.value, expected.as_ref());
                self.in_let_value = previous;
                self.warn_unused_effects(expected.as_ref(), &value, &item.span);
                // The names were bound before the value was read, so a recursive `let` sees
                // itself; the file writes the symbol each binding chose.
                let planned: Vec<crate::core::Binding> =
                    self.pattern_bindings(&let_item.pattern, &value.ty);
                // Generalized before the names are bound, so a name's own type is not part
                // of the environment it is generalized against.
                let schemes: Vec<crate::env::Scheme> = planned
                    .iter()
                    .map(|binding| self.generalize(&binding.ty))
                    .collect();
                let bindings: Vec<crate::core::Binding> = planned
                    .into_iter()
                    .zip(schemes)
                    .map(|(binding, scheme)| {
                        // The placeholder becomes the value's type; the symbol stays the one
                        // the pre-bind chose.
                        self.env.bind(binding.name.clone(), binding.ty.clone());
                        self.env.set_scheme(binding.name.clone(), scheme);
                        // A file-level `let` bound to a function that writes configuration is
                        // inlined where it is called, so the call has to find its body.
                        if binding.path.is_empty() {
                            self.bind_writer(&binding.name, &binding.ty, &let_item.value);
                        }
                        crate::core::Binding {
                            name: written
                                .iter()
                                .find(|(source, _)| *source == binding.name)
                                .map(|(_, symbol)| symbol.clone())
                                .unwrap_or(binding.name),
                            ..binding
                        }
                    })
                    .collect();
                Some(TopItem::Let {
                    ty: value.ty.clone(),
                    value,
                    bindings,
                })
            }
            // An `inputs { … }` entry names a flake input: the compiler reads it whole, and
            // it produces no value for a caller.
            ast::ItemKind::Inputs(_) => None,
            // An `export` names a flake output: it produces no value for a caller, and is
            // elaborated in the flake pass, where `self` is the anchor.
            ast::ItemKind::Export(_) => None,
            // A file is its declarations and one value; a second value has nowhere to go,
            // and keeping the last one would silently drop the first.
            ast::ItemKind::Expr(expr) => {
                if self.placed_value.is_some() {
                    self.error_rule(
                        Code::Structure,
                        "E0461",
                        item.span.clone(),
                        "a file holds one value: the last expression in it is what the file is, so a second one has nowhere to go",
                    );
                } else {
                    self.placed_value = Some(item.span.clone());
                }
                Some(TopItem::Value(self.infer(expr)))
            }
            ast::ItemKind::TypeAlias(alias) => {
                let ty = self.ty(&alias.ty);
                self.env.bind(alias.name.clone(), ty);
                self.type_sources.insert(
                    alias.name.clone(),
                    AliasSource {
                        generics: alias.generics.iter().map(|g| g.name.clone()).collect(),
                        body: alias.ty.clone(),
                    },
                );
                Some(TopItem::Alias)
            }
            ast::ItemKind::Interface(interface) => {
                let mut operations = Vec::new();
                for member in &interface.members {
                    if let ast::InterfaceMember::Operation { name, ty, .. } = member {
                        let declared = self.ty(ty);
                        operations.push((name.clone(), declared));
                    }
                }
                for (name, ty) in &operations {
                    self.env.bind(name.clone(), ty.clone());
                }
                Some(TopItem::Interface {
                    name: interface.name.clone(),
                    operations,
                })
            }
            // The flake declaration is the repository's entry point; it is read by the
            // generator rather than elaborated into a module.
            ast::ItemKind::Flake(_) => None,
            // `import "./x.nxl" as L` binds the alias: the file's value is a name this file
            // reads, which is what a value file needs to share what another one holds.
            ast::ItemKind::Import(import) => {
                let alias = import.alias.clone()?;
                // `import "./x.nxl" as X` reads the file's value, so the alias carries the
                // same type an expression-position import would, instantiated here.
                let target = crate::resolve::import_key(&crate::resolve::import_path(
                    item.span.file.as_path(),
                    &import.source,
                ));
                let ty = match self.world.values.get(&target).cloned() {
                    Some(scheme) => self.instantiate_scheme(&scheme),
                    None => {
                        if target
                            .extension()
                            .is_some_and(|extension| extension == "nxl")
                        {
                            self.value_imports.push(target);
                        }
                        Type::Any
                    }
                };
                self.env.bind_parameter_at(
                    alias.clone(),
                    ty,
                    &import.span,
                    crate::core::BindingKind::Import,
                );
                Some(TopItem::Import {
                    name: alias,
                    source: import.source.clone(),
                })
            }
            ast::ItemKind::Error => None,
        }
    }

    /// Runs `body` with `name` bound, which is what a loop's variable is for the items it
    /// repeats.
    pub fn with_binding<T>(
        &mut self,
        name: String,
        ty: Type,
        body: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.env.push();
        self.env.bind(name, ty);
        let out = body(self);
        self.env.pop();
        out
    }

    /// The same, for a binding the source states: a loop in a host body binds its name at the
    /// entry it repeats, which is what a request on that name answers with.
    pub(crate) fn with_binding_at<T>(
        &mut self,
        name: String,
        ty: Type,
        span: &Span,
        kind: crate::core::BindingKind,
        body: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.env.push_at(Some(span));
        self.env.bind_parameter_at(name.clone(), ty, span, kind);
        let out = body(self);
        self.env.pop();
        out
    }

    /// The bound name closest to one the source wrote, when it is close enough to be a typo.
    pub(crate) fn nearest_name(&self, written: &str) -> Option<String> {
        let mut best: Option<(usize, &String)> = None;
        for candidate in self.env.names() {
            if candidate == written {
                continue;
            }
            let distance = edit_distance(written, candidate);
            // Two edits is a slip of the fingers; further apart is a different name.
            if distance > 2 {
                continue;
            }
            if best.is_none_or(|(closest, _)| distance < closest) {
                best = Some((distance, candidate));
            }
        }
        best.map(|(_, candidate)| candidate.clone())
    }

    /// Binds the types the program declares, in declaration order.
    ///
    /// A `type` is file-local unless the file that needs it imports the one that writes it;
    /// a type naming another one relies on that one being earlier, which is the order the
    /// files were walked in.
    /// Reads a value where a module is expected — an `imports` entry or a `mount` — which is
    /// what tells a directory or a `.nix` apart from a path a caller reads.
    pub(crate) fn module_list_item(&mut self, expr: &ast::Expr) -> TypedExpr {
        let previous = self.module_list;
        self.module_list = true;
        let value = self.infer(expr);
        self.module_list = previous;
        value
    }

    pub fn bind_types(&mut self, types: &[(String, ast::Type)]) {
        for (name, ty) in types {
            let resolved = self.ty(ty);
            self.env.bind(name.clone(), resolved);
        }
    }
}
