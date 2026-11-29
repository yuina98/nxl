//! The type environment.
//!
//! Three kinds of name exist. A local comes from a `let`, a parameter or a pattern and is
//! scoped. A global is injected by the module system — `config`, `lib`, `pkgs`, `inputs`,
//! `osConfig` — and is `Any`, because its shape is Nix's business until an option type says
//! otherwise. An option name is typed by its declaration, which is what makes `emit port =
//! "x"` an error while `emit services.foo = "x"` is not.

use std::collections::BTreeMap;

use nxl_core::Type;
use nxl_syntax::ast;

use crate::summary::Summary;

/// Which of an option's two shapes a caller asks for: the value a read produces, with its
/// defaults applied and its refinement stated elsewhere, or the declaration a writer fits.
#[derive(Clone, Copy)]
enum Shape {
    Value,
    Written,
}

/// Names the module system injects into every body.
///
/// The list is the library's: `@std/flake` states what a module mounted in a slot may read,
/// and the compiler asks for the default one — the names `evalModules` hands a module, which
/// every module set binds and no framework adds to. A project that mounts a file elsewhere
/// passes that slot's context to the lowering, which is what the generated function's
/// parameters are.
pub fn injected() -> &'static [String] {
    static INJECTED: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    INJECTED.get_or_init(nxl_std::default_context)
}

/// Names the target language always has. They are not module arguments, so they never enter a
/// generated function's parameter list, but they are bound so that reading one is not an
/// error.
pub const BUILTINS: &[&str] = &[
    "builtins",
    "toString",
    "throw",
    "abort",
    "import",
    "map",
    "removeAttrs",
    "derivation",
    "baseNameOf",
    "dirOf",
    "isNull",
    "placeholder",
    "fetchTarball",
    "fetchGit",
    // `fetchurl` is not one of them: the global of that name comes from nixpkgs, so a body
    // that reads it is asking for a package and takes it as an argument.
    // Answered while compiling: the tree is here, and a mount that depends on a file's
    // existence is decided before anything is generated.
    "pathExists",
    "fromTOML",
    "scopedImport",
];

/// A binding whose type variables are quantified: `let id = x => x` is `∀α. α → α`, and
/// every read of `id` gets fresh variables of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scheme {
    pub ty: Type,
    /// The variables this binding generalizes, in order. A variable that also appears in
    /// the environment is not here: generalizing it would let one use fix what another
    /// use means.
    pub vars: Vec<nxl_core::TypeVar>,
    /// The labels a quantified row variable may not gain, by variable. A row variable stands
    /// for the fields its row does not name, so the labels written beside it are ones it
    /// cannot also hold; the constraint follows the variable an instantiation makes.
    pub lacks: Vec<(nxl_core::TypeVar, nxl_core::Label)>,
}

#[derive(Clone)]
pub struct Env {
    scopes: Vec<BTreeMap<String, Type>>,
    /// Where each name in `scopes` was written and what kind of binding it is, so a resolved
    /// read can name its declaration without a second walk over the tree. A name the compiler
    /// supplies has no entry.
    origins: Vec<BTreeMap<String, (nxl_diagnostics::Span, crate::core::BindingKind)>>,
    /// The source each scope covers, where the pass that opened it knew: a block, a lambda's
    /// body, a module. A query asks which names are visible at a position with it.
    regions: Vec<Option<nxl_diagnostics::Span>>,
    /// Every declaration this environment made, in the order it made them: a request on the
    /// declaring name itself answers from here. `regions_of_declarations` is the region each
    /// of them is visible in, kept beside it so a completion can ask what is in scope where.
    regions_of_declarations: Vec<Option<nxl_diagnostics::Span>>,
    declarations: Vec<(String, nxl_diagnostics::Span, crate::core::BindingKind)>,
    /// Names bound by a lambda parameter, which shadow an option of the same name. Options
    /// are bound in the same scopes as locals, so the two are tracked apart.
    locals: Vec<std::collections::BTreeSet<String>>,
    /// The generalized bindings of each scope, keyed by name. A name in `scopes` without an
    /// entry here is monomorphic.
    schemes: Vec<BTreeMap<String, Scheme>>,
    /// The name each `let` of this scope writes. A second `let x` in one scope is a second
    /// binding, and one `let` has one namespace, so the second is written `x__2` — every
    /// binding has a name of its own.
    symbols: Vec<BTreeMap<String, String>>,
    /// Every name a binding has been written as in this file, whatever scope wrote it. A
    /// version a branch leaves is out of scope when the join names its own, so scoping alone
    /// is not enough to keep the product's names apart.
    written: std::collections::BTreeSet<String>,
    /// The identity of each binding, in the same scopes as `symbols`: a reference resolves to
    /// the symbol it was made by, so two bindings of one name stay apart.
    ids: Vec<BTreeMap<String, nxl_core::SymbolId>>,
    /// The last identity handed out, so the next one is new.
    next_symbol: u32,
    /// The option row, keyed by dotted path: `services.gallery.port`.
    options: BTreeMap<String, Type>,
    /// The `where` condition each option states, by the same key. A refinement is a
    /// predicate over the value, so it cannot live in the row's `Type`.
    option_refinements: BTreeMap<String, ast::Expr>,
    /// Types of the interfaces this file imports, by name.
    interfaces: BTreeMap<String, Type>,
    /// `using pkgs [ … ]`: names that are not bound resolve through this scope.
    pub using_scope: Option<Box<crate::core::TypedExpr>>,
    /// Names that stand for a value supplied elsewhere: a mixin's option is the expression
    /// the use site wrote for it.
    pub substitutions: BTreeMap<String, crate::core::TypedExpr>,
    /// What a free name is assumed to be when it is neither local, global nor option.
    pub free_name_type: Type,
    /// The names the framework this file is mounted into binds: the context `@std/flake`
    /// states for its slot, or the default one when nothing says where it is mounted.
    injected: Vec<String>,
}

impl Env {
    pub fn new() -> Env {
        Env::with_injected(injected().to_vec())
    }

    /// An environment whose injected names are the ones a slot binds, rather than the
    /// default: a module mounted into a `nixosConfigurations` entry reads what that context
    /// states, and a file compiled on its own reads the default.
    pub fn with_injected(injected: Vec<String>) -> Env {
        let mut scope = BTreeMap::new();
        for name in injected
            .iter()
            .map(String::as_str)
            .chain(BUILTINS.iter().copied())
        {
            scope.insert((*name).to_string(), Type::Any);
        }
        Env {
            injected,
            scopes: vec![scope],
            schemes: vec![BTreeMap::new()],
            symbols: vec![BTreeMap::new()],
            written: std::collections::BTreeSet::new(),
            ids: vec![BTreeMap::new()],
            next_symbol: 1,
            origins: vec![BTreeMap::new()],
            regions: vec![None],
            declarations: Vec::new(),
            regions_of_declarations: Vec::new(),
            locals: vec![std::collections::BTreeSet::new()],
            options: BTreeMap::new(),
            option_refinements: BTreeMap::new(),
            interfaces: BTreeMap::new(),
            using_scope: None,
            substitutions: BTreeMap::new(),
            free_name_type: Type::Any,
        }
    }

    pub fn from_summary(summary: &Summary) -> Env {
        Env::from_summary_with(summary, injected().to_vec())
    }

    /// The same, with the injected names the slot a file is mounted in states.
    pub fn from_summary_with(summary: &Summary, injected: Vec<String>) -> Env {
        let mut env = Env::with_injected(injected);
        for (name, ty) in &summary.values {
            env.bind(name.clone(), ty.clone());
        }
        for name in summary.interfaces.keys() {
            env.interfaces.insert(name.clone(), Type::Any);
        }
        for (name, shape) in &summary.options.fields {
            env.options.insert(name.0.clone(), shape.clone());
        }
        env
    }

    /// Whether a name is one the framework binds, rather than one the file did.
    pub fn is_injected(&self, name: &str) -> bool {
        self.injected.iter().any(|known| known == name)
    }

    pub fn push(&mut self) {
        self.push_at(None);
    }

    /// Opens a scope that covers a piece of the source, so a name bound in it is visible
    /// exactly there.
    /// The identity of a name's innermost binding, which is what a reference to it carries.
    pub fn id(&self, name: &str) -> Option<nxl_core::SymbolId> {
        self.ids
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    /// Allocates the identity a binding is known by from here on.
    fn fresh_symbol(&mut self) -> nxl_core::SymbolId {
        let id = nxl_core::SymbolId(self.next_symbol);
        self.next_symbol += 1;
        id
    }

    pub fn push_at(&mut self, region: Option<&nxl_diagnostics::Span>) {
        self.scopes.push(BTreeMap::new());
        self.schemes.push(BTreeMap::new());
        self.symbols.push(BTreeMap::new());
        self.ids.push(BTreeMap::new());
        self.origins.push(BTreeMap::new());
        self.regions.push(region.cloned());
        self.locals.push(std::collections::BTreeSet::new());
    }

    pub fn pop(&mut self) {
        self.scopes.pop();
        self.schemes.pop();
        self.symbols.pop();
        self.ids.pop();
        self.origins.pop();
        self.regions.pop();
        self.locals.pop();
    }

    /// Binds a name that shadows an option of the same name: a lambda parameter.
    /// Records the identity of a binding made by the callers that write `symbols` themselves.
    fn record_id(&mut self, name: &str) {
        let id = self.fresh_symbol();
        if let Some(scope) = self.ids.last_mut() {
            scope.insert(name.to_string(), id);
        }
    }

    pub fn bind_parameter(&mut self, name: impl Into<String>, ty: Type) {
        let name = name.into();
        if let Some(scope) = self.locals.last_mut() {
            scope.insert(name.clone());
        }
        self.bind(name, ty);
    }

    /// Binds a name together with where it was written and what kind of binding it is.
    pub fn bind_at(
        &mut self,
        name: impl Into<String>,
        ty: Type,
        span: &nxl_diagnostics::Span,
        kind: crate::core::BindingKind,
    ) {
        let name = name.into();
        if let Some(origins) = self.origins.last_mut() {
            origins.insert(name.clone(), (span.clone(), kind));
        }
        if !span.file().as_os_str().is_empty() {
            let region = self.region().cloned();
            self.declarations.push((name.clone(), span.clone(), kind));
            self.regions_of_declarations.push(region);
        }
        self.bind(name, ty);
    }

    /// Every declaration this environment made, which a request on the declaring name itself
    /// answers with.
    pub fn declarations(&self) -> &[(String, nxl_diagnostics::Span, crate::core::BindingKind)] {
        &self.declarations
    }

    /// The region each declaration in [`Env::declarations`] is visible in, in the same order.
    pub fn declaration_regions(&self) -> &[Option<nxl_diagnostics::Span>] {
        &self.regions_of_declarations
    }

    /// Makes the outermost scope cover the file, so a name bound at the top level is visible
    /// throughout it — a `let` there is recursive, as it is inside a body.
    pub fn set_root_region(&mut self, region: &nxl_diagnostics::Span) {
        if let Some(first) = self.regions.first_mut() {
            *first = Some(region.clone());
        }
    }

    /// The region the innermost enclosing scope covers, looking outward past scopes that were
    /// opened without one.
    pub fn region(&self) -> Option<&nxl_diagnostics::Span> {
        self.regions.iter().rev().flatten().next()
    }

    /// Binds a name a parameter names, together with where it was written and what kind of
    /// binding it is.
    pub fn bind_parameter_at(
        &mut self,
        name: impl Into<String>,
        ty: Type,
        span: &nxl_diagnostics::Span,
        kind: crate::core::BindingKind,
    ) -> String {
        let name = name.into();
        if let Some(scope) = self.locals.last_mut() {
            scope.insert(name.clone());
        }
        // A `let` that writes a name another `let` already wrote is a second binding: it gets
        // a symbol of its own, so the two do not become one attribute in the target language.
        // The body that wrote it may be a scope this one is nested in — a `let` under an `if`
        // of the same body reaches the product's one `let` — so every scope counts, not just
        // the innermost. A name the compiler pre-bound (a file's own declarations) has no
        // symbol yet, so the first `let` keeps it.
        let symbol = if kind == crate::core::BindingKind::Let {
            let taken = self.written.contains(&name)
                || self
                    .symbols
                    .last()
                    .is_some_and(|symbols| symbols.contains_key(&name));
            if taken {
                let fresh = self.fresh_written(&name);
                self.symbols
                    .last_mut()
                    .map(|symbols| symbols.insert(name.clone(), fresh.clone()));
                fresh
            } else {
                self.symbols
                    .last_mut()
                    .map(|symbols| symbols.insert(name.clone(), name.clone()));
                self.written.insert(name.clone());
                name.clone()
            }
        } else {
            name.clone()
        };
        self.bind_at(name, ty, span, kind);
        symbol
    }

    /// The next name the target language can write for `base`: the first of `base__2`,
    /// `base__3`, … that no scope has taken.
    ///
    /// One counter serves both a second `let` of one name and a new version of one local, so
    /// a name is written once and the product has no two bindings called alike.
    pub fn fresh_written(&mut self, base: &str) -> String {
        let mut index = 2;
        loop {
            let candidate = format!("{base}__{index}");
            if !self.written.contains(&candidate)
                && !self
                    .symbols
                    .iter()
                    .any(|scope| scope.values().any(|taken| *taken == candidate))
            {
                self.written.insert(candidate.clone());
                return candidate;
            }
            index += 1;
        }
    }

    /// The name the innermost binding of `name` writes in the target language.
    pub fn symbol(&self, name: &str) -> Option<&String> {
        self.symbols.iter().rev().find_map(|scope| scope.get(name))
    }

    /// Makes `symbol` the name a read of `name` writes from here on: a body binds all its
    /// `let`s before any value is read, so each item states which of them is in force while
    /// its own value is elaborated.
    pub fn set_symbol(&mut self, name: &str, symbol: String) {
        if let Some(scope) = self.symbols.last_mut() {
            scope.insert(name.to_string(), symbol);
        }
    }

    /// Where the name in force was written and what kind of binding it is.
    ///
    /// The scope that holds the binding decides: a name bound without an origin shadows an
    /// outer one that has one, and must not answer with the outer declaration.
    pub fn origin(&self, name: &str) -> Option<&(nxl_diagnostics::Span, crate::core::BindingKind)> {
        let index = self
            .scopes
            .iter()
            .rposition(|scope| scope.contains_key(name))?;
        self.origins.get(index).and_then(|scope| scope.get(name))
    }

    /// How many lexical scopes are open, for a caller that has to explain a resolution.
    pub fn depth(&self) -> usize {
        self.scopes.len()
    }

    /// Whether a lambda parameter holds this name here.
    pub fn is_parameter(&self, name: &str) -> bool {
        self.locals.iter().rev().any(|scope| scope.contains(name))
    }

    /// Whether the innermost binding of `name` is a `let` written in the body. Such a binding
    /// has a value the compiler already holds, so reading the name reads that value.
    pub fn binds_a_let(&self, name: &str) -> bool {
        self.origins
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
            .is_some_and(|(_, kind)| *kind == crate::core::BindingKind::Let)
    }

    pub fn bind(&mut self, name: impl Into<String>, ty: Type) {
        let name = name.into();
        self.record_id(&name);
        // A plain binding hides a generalized one of the same name in an outer scope.
        if let Some(schemes) = self.schemes.last_mut() {
            schemes.remove(&name);
        }
        self.bind_named(name, ty);
    }

    /// Binds a name whose type variables are quantified: the value a `let` named and the
    /// reads of it that may use it at several types.
    pub fn bind_scheme(&mut self, name: impl Into<String>, scheme: Scheme) {
        let name = name.into();
        self.record_id(&name);
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.clone(), scheme.ty.clone());
        }
        if let Some(schemes) = self.schemes.last_mut() {
            schemes.insert(name, scheme);
        }
    }

    /// Marks a binding already made in this scope as generalized.
    pub fn set_scheme(&mut self, name: impl Into<String>, scheme: Scheme) {
        if let Some(schemes) = self.schemes.last_mut() {
            schemes.insert(name.into(), scheme);
        }
    }

    /// The scheme of `name`, when the innermost binding of it has one. A plain binding of the
    /// same name hides it.
    pub fn scheme(&self, name: &str) -> Option<&Scheme> {
        for index in (0..self.scopes.len()).rev() {
            if let Some(scheme) = self.schemes[index].get(name) {
                return Some(scheme);
            }
            if self.scopes[index].contains_key(name) {
                return None;
            }
        }
        None
    }

    /// Every variable the environment's types mention. A `let` generalizes only the
    /// variables that are not here: one that another binding already mentions must stay
    /// shared, or two reads would mean different types of the same value.
    pub fn free_variables(&self) -> std::collections::BTreeSet<nxl_core::TypeVar> {
        let mut vars = std::collections::BTreeSet::new();
        for scope in &self.scopes {
            for ty in scope.values() {
                type_variables(ty, &mut vars);
            }
        }
        for scheme in self.schemes.iter().flat_map(|scope| scope.values()) {
            let mut inner = std::collections::BTreeSet::new();
            type_variables(&scheme.ty, &mut inner);
            for var in inner {
                if !scheme.vars.contains(&var) {
                    vars.insert(var);
                }
            }
        }
        for ty in self.options.values() {
            type_variables(ty, &mut vars);
        }
        for ty in self.interfaces.values() {
            type_variables(ty, &mut vars);
        }
        for value in self.substitutions.values() {
            type_variables(&value.ty, &mut vars);
        }
        vars
    }

    fn bind_named(&mut self, name: String, ty: Type) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.into(), ty);
        }
    }

    /// Declares an option of the file being elaborated, so an emit to it is checked and a
    /// bare name in the body resolves to it.
    pub fn declare_option(&mut self, path: &str, ty: Type) {
        self.options.insert(path.to_string(), ty.clone());
        self.bind(path.to_string(), ty);
    }

    /// Adds an option the surrounding compilation declares, without binding its name: a
    /// file reads another file's options through `config`, not by their own names.
    pub fn seed_option(&mut self, path: String, ty: Type) {
        self.options.insert(path, ty);
    }

    /// Adds the refinement an option declared elsewhere states, so a write to it here is
    /// judged by the same predicate a literal default would be.
    pub fn seed_refinement(&mut self, path: String, refinement: ast::Expr) {
        self.option_refinements.insert(path, refinement);
    }

    pub fn bind_many(&mut self, names: impl IntoIterator<Item = String>, ty: Type) {
        for name in names {
            self.bind(name, ty.clone());
        }
    }

    /// Looks a name up without recording a diagnostic. `None` means the name is not bound
    /// here; the caller decides whether that is an error or a name from the using scope.
    pub fn lookup(&self, name: &str) -> Option<&Type> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
            .or_else(|| self.options.get(name))
            .or_else(|| self.interfaces.get(name))
    }

    /// The type an option path is *written* against: the declaration as it stands, where `?T`
    /// tells a writer it may leave a field out and a refinement is the `apply` the value has
    /// to satisfy. A read takes the other spelling, `option_type`, which sees the value.
    pub(crate) fn option_written(&self, path: &[String]) -> Type {
        self.option_shape_at(path, Shape::Written)
    }

    /// The type of an attribute path read from `config`: the longest declared prefix wins, so
    /// `config.services.x.port` is `Port` while `config.services.x.other` is `Any`. It is the
    /// shape of the value, not the declaration: a refinement is the option's `apply` and a
    /// field with a default is filled, so a reader of the option sees the base type.
    ///
    /// A path that no declaration names exactly but that prefixes some is the group those
    /// options sit in: `config.services` is a record of what `services.*` declares, with an
    /// open rest so a read of a name nothing declares is still gradual.
    pub fn option_type(&self, path: &[String]) -> Type {
        self.option_shape_at(path, Shape::Value)
    }

    fn option_shape_at(&self, path: &[String], shape: Shape) -> Type {
        let mut best: Option<&Type> = None;
        for length in 1..=path.len() {
            let key = path[..length].join(".");
            if let Some(ty) = self.options.get(&key) {
                best = Some(ty);
            }
        }
        if let Some(ty) = best {
            return match shape {
                Shape::Value => ty.value_shape(),
                Shape::Written => ty.clone(),
            };
        }
        if path.is_empty() || self.option_prefix(&path.join(".")) {
            return self.option_group_at(path, shape);
        }
        Type::Any
    }

    /// The group as a writer sees it, where a field with a default may be left out.
    pub(crate) fn option_group_written(&self, path: &[String]) -> Type {
        self.option_group_at(path, Shape::Written)
    }

    /// The record a group of options denotes: one field per name written below `path`, each in
    /// the shape the caller asked for. The rest is open, because the option trees of the target
    /// language are larger than the ones this compilation declares.
    fn option_group_at(&self, path: &[String], shape: Shape) -> Type {
        count_group(path);
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{}.", path.join("."))
        };
        // The names written directly below `path`, each typed once: asking per key would
        // type a child's group once for every key below it, and a record's cost would then
        // multiply by the depth of the tree.
        let mut children: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for key in self.options.keys() {
            let Some(rest) = key.strip_prefix(&prefix) else {
                continue;
            };
            let first = rest.split('.').next().unwrap_or(rest);
            if first.is_empty() {
                continue;
            }
            children.insert(first);
        }
        let mut fields = std::collections::BTreeMap::new();
        for first in children {
            let mut child: Vec<String> = path.to_vec();
            child.push(first.to_string());
            fields.insert(
                nxl_core::Label::new(first.to_string()),
                self.option_shape_at(&child, shape),
            );
        }
        Type::Record(nxl_core::Row::open(fields, Type::Any))
    }

    pub fn option_names(&self) -> impl Iterator<Item = &String> {
        self.options.keys()
    }

    /// Every name this environment binds, for a caller that has to suggest one.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.scopes
            .iter()
            .flat_map(|scope| scope.keys())
            .chain(self.options.keys())
            .chain(self.substitutions.keys())
            .chain(self.interfaces.keys())
    }

    pub fn substitution(&self, name: &str) -> Option<&crate::core::TypedExpr> {
        self.substitutions.get(name)
    }

    pub fn substitute(&mut self, name: impl Into<String>, value: crate::core::TypedExpr) {
        self.substitutions.insert(name.into(), value);
    }

    /// The value a name stands for, when it is a substitution.
    pub fn substitute_of(&self, name: &str) -> Option<crate::core::TypedExpr> {
        self.substitutions.get(name).cloned()
    }

    /// Drops a substitution, which is how a binding that covered one piece of source is taken
    /// back: what the name meant before it stands again.
    pub fn forget_substitute(&mut self, name: &str) {
        self.substitutions.remove(name);
    }

    /// Whether a path names an option or a group of options of this body.
    pub fn option_prefix(&self, path: &str) -> bool {
        let prefix = format!("{path}.");
        self.options
            .keys()
            .any(|key| key == path || key.starts_with(&prefix))
    }

    pub fn is_option(&self, path: &[String]) -> bool {
        self.options.contains_key(&path.join("."))
    }

    /// The `where` condition an option states, when its declaration wrote one.
    pub fn option_refinement(&self, path: &[String]) -> Option<&ast::Expr> {
        self.option_refinements.get(&path.join("."))
    }
}

/// Every type variable a type mentions, into `out`.
pub fn type_variables(ty: &Type, out: &mut std::collections::BTreeSet<nxl_core::TypeVar>) {
    use nxl_core::Type::*;
    match ty {
        Variable(id) => {
            out.insert(*id);
        }
        Optional(inner) | List(inner) | NonEmptyList(inner) | Unique(inner) | Dynamic(inner)
        | Static(inner) | Secret(inner) => type_variables(inner, out),
        OneOf(members) => {
            for member in members {
                type_variables(member, out);
            }
        }
        Either(left, right) => {
            type_variables(left, out);
            type_variables(right, out);
        }
        Map { key, val } => {
            type_variables(key, out);
            type_variables(val, out);
        }
        Record(row) => {
            for field in row.fields.values() {
                type_variables(field, out);
            }
            if let Some(rest) = &row.rest {
                type_variables(rest, out);
            }
        }
        Variant(members) => {
            for member in members {
                if let Some(payload) = &member.payload {
                    type_variables(payload, out);
                }
            }
        }
        Function { params, result, .. } => {
            for (_, param) in params {
                type_variables(param, out);
            }
            type_variables(result, out);
        }
        Named { arguments, .. } => {
            for argument in arguments {
                type_variables(argument, out);
            }
        }
        Union { base, .. } => type_variables(base, out),
        Refined { base, .. } => type_variables(base, out),
        _ => {}
    }
}

impl Default for Env {
    fn default() -> Env {
        Env::new()
    }
}

#[cfg(test)]
thread_local! {
    // How many groups a test has typed, so a test can state that reading the root of the
    // option tree costs one visit per group rather than one per key below each group.
    static GROUPS_TYPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn count_group(_path: &[String]) {
    GROUPS_TYPED.with(|count| count.set(count.get() + 1));
}

#[cfg(not(test))]
fn count_group(_path: &[String]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locals_shadow_and_scopes_pop() {
        let mut env = Env::new();
        env.bind("x", Type::Int);
        assert_eq!(env.lookup("x"), Some(&Type::Int));
        env.push();
        env.bind("x", Type::Str);
        assert_eq!(env.lookup("x"), Some(&Type::Str));
        env.pop();
        assert_eq!(env.lookup("x"), Some(&Type::Int));
    }

    #[test]
    fn an_injected_name_is_dynamic() {
        let env = Env::new();
        assert_eq!(env.lookup("config"), Some(&Type::Any));
        assert_eq!(env.lookup("nothing"), None);
    }

    #[test]
    fn the_longest_option_prefix_wins() {
        let mut row = nxl_core::Row::default();
        row.fields.insert(
            nxl_core::Label::new("services.x"),
            Type::Record(nxl_core::Row::open(
                [(nxl_core::Label::new("port"), Type::Port)],
                Type::Any,
            )),
        );
        let summary = Summary {
            options: row,
            ..Summary::default()
        };
        let env = Env::from_summary(&summary);
        assert_eq!(
            env.option_type(&["services".into(), "x".into()]),
            Type::Record(nxl_core::Row::open(
                [(nxl_core::Label::new("port"), Type::Port)],
                Type::Any
            ))
        );
        assert_eq!(env.option_type(&["services".into(), "y".into()]), Type::Any);
    }

    #[test]
    fn a_group_of_options_is_a_record_of_what_is_below_it() {
        let mut row = nxl_core::Row::default();
        row.fields
            .insert(nxl_core::Label::new("services.a.port"), Type::Port);
        row.fields
            .insert(nxl_core::Label::new("services.a.on"), Type::Bool);
        let summary = Summary {
            options: row,
            ..Summary::default()
        };
        let env = Env::from_summary(&summary);
        let group = env.option_type(&["services".into(), "a".into()]);
        let Type::Record(row) = group else {
            panic!("a group is a record: {group:?}");
        };
        assert_eq!(
            row.fields.get(&nxl_core::Label::new("port")),
            Some(&Type::Port)
        );
        assert_eq!(
            row.fields.get(&nxl_core::Label::new("on")),
            Some(&Type::Bool)
        );
        // A name nothing declares is gradual even inside the group: the target language's
        // option tree is larger than the ones this compilation declares.
        assert_eq!(row.rest.as_deref(), Some(&Type::Any));
        assert_eq!(
            env.option_type(&["services".into(), "a".into(), "port".into()]),
            Type::Port
        );
    }

    /// A read of an option sees the value; a write fits the declaration. The two differ for a
    /// refinement, which is the option's `apply` and not a shape, and for a field a record type
    /// gives a default, which a read always has and a writer may leave out.
    #[test]
    fn an_option_reads_as_its_value_and_is_written_against_its_declaration() {
        let declared = Type::Refined {
            base: Box::new(Type::Record(nxl_core::Row::closed([(
                nxl_core::Label::new("workers"),
                Type::Optional(Box::new(Type::Int)),
            )]))),
            refinement: "self.workers > 0".into(),
        };
        let mut row = nxl_core::Row::default();
        row.fields
            .insert(nxl_core::Label::new("demo.e"), declared.clone());
        let env = Env::from_summary(&Summary {
            options: row,
            ..Summary::default()
        });
        let path = ["demo".to_string(), "e".to_string()];
        let read = env.option_type(&path);
        let Type::Record(fields) = &read else {
            panic!("a read is the record itself: {read:?}");
        };
        assert_eq!(
            fields.fields.get(&nxl_core::Label::new("workers")),
            Some(&Type::Int)
        );
        assert_eq!(env.option_written(&path), declared);
    }

    /// The root record is typed once per file a module body reads `config` in, so typing it
    /// has to cost what the tree holds. Typing a group per key below it instead multiplies a
    /// level's work by its siblings, which is what made a tree of 69 options take a third of a
    /// second to read `config` in.
    #[test]
    fn typing_the_root_option_record_visits_each_group_once() {
        let regions = ["services", "programs", "home", "system", "security"];
        let mut row = nxl_core::Row::default();
        for region in regions {
            for module in ["alpha", "beta", "gamma", "delta"] {
                for option in ["enable", "port", "package", "settings.theme"] {
                    row.fields.insert(
                        nxl_core::Label::new(format!("{region}.{module}.{option}")),
                        Type::Any,
                    );
                }
            }
        }
        let keys = row.fields.len();
        let env = Env::from_summary(&Summary {
            options: row,
            ..Summary::default()
        });
        GROUPS_TYPED.with(|count| count.set(0));
        let root = env.option_type(&[]);
        let groups = GROUPS_TYPED.with(|count| count.get());
        assert!(
            matches!(root, Type::Record(_)),
            "the root is a record: {root:?}"
        );
        assert!(
            groups <= keys,
            "{groups} groups typed for {keys} options: a group is typed per key below it"
        );
    }
}
