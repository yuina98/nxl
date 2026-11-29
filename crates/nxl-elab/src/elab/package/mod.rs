//! `package` declarations, `build` statements and the lock witnesses a fetch fills.
//!
//! The package body writes into the builder call rather than into a value, so its statements
//! are collected as build entries; a fetch's answer is read from the lock, and the lock is
//! only consulted for the attributes a build cannot settle on its own.

use super::module::render_path;
use super::pattern::{pattern_names, pattern_names_at};
use super::*;

/// Whether a written expression is a value rather than a computation: a literal, or a list or
/// record of them. A name bound to one can be read as the value it holds.
pub(crate) fn is_written_value(expr: &ast::Expr) -> bool {
    match &expr.kind {
        ast::ExprKind::Bool(_)
        | ast::ExprKind::Int(_)
        | ast::ExprKind::Float(_)
        | ast::ExprKind::Null
        | ast::ExprKind::Str(_) => true,
        ast::ExprKind::List(items) => items.iter().all(is_written_value),
        ast::ExprKind::Record(record) => record.entries.iter().all(|entry| match &entry.value {
            ast::RecordValue::Expr(value) => is_written_value(value),
            _ => false,
        }),
        _ => false,
    }
}

/// Whether a body states `pname` itself, which is what a package written as a value has to
/// do: nothing else gives it a name.
fn writes_pname(body: &[ast::ModuleItem]) -> bool {
    body.iter().any(|item| match item {
        ast::ModuleItem::Build(ast::BuildItem::Section {
            section, entries, ..
        }) => {
            *section == ast::Section::Identity
                && entries
                    .iter()
                    .any(|entry| entry.path.as_slice() == ["pname".to_string()])
        }
        _ => false,
    })
}

/// Whether a body names its own derivation: `pname`, `build.name`, a `main` value that is one
/// already, or a `from` clause over a derivation that has a name. A body that does is never
/// lent the name its place would give it, because two names would meet in one derivation.
pub(crate) fn names_its_derivation(body: &[ast::ModuleItem]) -> bool {
    body.iter().any(|item| match item {
        ast::ModuleItem::Build(ast::BuildItem::Section {
            section, entries, ..
        }) => match section {
            ast::Section::Identity => entries
                .iter()
                .any(|entry| entry.path.as_slice() == ["pname".to_string()]),
            ast::Section::Build => entries
                .iter()
                .any(|entry| entry.path.as_slice() == ["name".to_string()]),
            _ => false,
        },
        ast::ModuleItem::Build(ast::BuildItem::Main(_) | ast::BuildItem::From { .. }) => true,
        _ => false,
    })
}

/// Whether a body already says how its derivation is installed: a `phase install`, an
/// `installPhase` attribute, a builder that states its own phases, or a derivation it takes
/// whole or transforms.
fn installs_something(entries: &[CoreBuild]) -> bool {
    entries.iter().any(|entry| match entry {
        CoreBuild::Phase { name, .. } => name == "install" || name.starts_with("install."),
        CoreBuild::Section {
            section: ast::Section::Build,
            entries,
        } => entries
            .iter()
            .any(|entry| entry.path.first().is_some_and(|key| key == "installPhase")),
        CoreBuild::Builder { .. } | CoreBuild::Main(_) | CoreBuild::From { .. } => true,
        _ => false,
    })
}

/// A test that runs to its end is a check that passed: nothing installs the derivation it
/// builds. A package written in a `tests` entry that says nothing about installing therefore
/// gets `installPhase = "touch $out"`, so the two tests of a package are written the same way
/// and neither carries that line. A body that installs something — `phase install`, an
/// `installPhase` attribute, a builder, a `main` derivation, a `from` — keeps what it says.
pub(crate) fn lend_default_install(package: &mut CorePackage, span: &Span) {
    if installs_something(&package.entries) {
        return;
    }
    package.entries.push(CoreBuild::Phase {
        name: "install".to_string(),
        raw: false,
        statements: vec![Statement::Expr(TypedExpr {
            ty: Type::Str,
            kind: ExprKind::Str(vec![Part {
                text: Some("touch $out".to_string()),
                value: None,
            }]),
            effects: EffectRow::empty(),
            span: span.clone(),
        })],
        value: None,
        order: Vec::new(),
    });
}

/// Whether a default expression is the literal `null`.
pub(crate) fn is_null_literal(expr: &ast::Expr) -> bool {
    matches!(expr.unannotated().kind, ast::ExprKind::Null)
}

/// Whether a value asks for something only a build can settle: `fromBuild` alone, or
/// `fromBuild("attribute")` naming the attribute to record.
///
/// This reads a core expression, which is what elaboration produced; the written form is
/// `ast::Expr::settles_by_build`.
pub(crate) fn settles_by_build(expr: &TypedExpr) -> bool {
    match &expr.kind {
        ExprKind::Ambient(name) => name == "fromBuild",
        ExprKind::Call { callee, .. } => {
            matches!(&callee.kind, ExprKind::Ambient(name) if name == "fromBuild")
        }
        _ => false,
    }
}

/// The attribute name `fromBuild("name")` asks for, when it names one.
pub(crate) fn settled_attribute(expr: &TypedExpr) -> Option<String> {
    let ExprKind::Call { arguments, .. } = &expr.kind else {
        return None;
    };
    match &arguments.first()?.kind {
        ExprKind::Str(parts) => parts.iter().find_map(|part| part.text.clone()),
        _ => None,
    }
}

mod statement;
mod witness;

/// What a package body is written with, whether a declaration named it or a value did not.
pub(crate) struct PackageBody<'a> {
    /// The name the package has: the declaration's, or the one the place a value stands in
    /// lends it. `None` when nothing names the derivation.
    pub name: Option<&'a str>,
    /// Whether a declaration wrote this body. Its name and its generics are its own; a value
    /// borrows the enclosing package's.
    pub declaration: bool,
    pub generics: &'a [ast::Generic],
    pub from: Option<&'a ast::AttrPath>,
    pub overlay: bool,
    pub body: &'a [ast::ModuleItem],
    pub span: &'a Span,
}

impl Elaborator<'_> {
    pub(crate) fn package(&mut self, package: &ast::PackageDecl) -> CorePackage {
        self.package_body(PackageBody {
            name: Some(&package.name),
            declaration: true,
            generics: &package.generics,
            from: package.from.as_ref(),
            overlay: package.overlay,
            body: &package.body,
            span: &package.span,
        })
    }

    /// `package { … }` where a value is expected. Its derivation is the value it stands for,
    /// so a test may name one and a `let` may bind one.
    ///
    /// `lent` is the name the place a value stands in gives it — a `tests` entry states
    /// `<package>-<test>`, the name the flake exports the check under — and is used only when
    /// the body names its derivation through none of `pname`, `build.name`, `main` or `from`.
    pub(crate) fn package_value(
        &mut self,
        package: &ast::PackageExpr,
        span: &Span,
        lent: Option<String>,
    ) -> TypedExpr {
        let typed = |ty: Type, kind: ExprKind| TypedExpr {
            ty,
            kind,
            effects: EffectRow::empty(),
            span: span.clone(),
        };
        if package.overlay {
            self.error_rule(
                Code::Structure,
                "E0457",
                span.clone(),
                "`as overlay` says a package takes the upstream attribute of its name, and a value has no name to publish: write the declaration at the top of the file",
            );
        }
        let (name, base, handled, strict_names) = (
            self.package_name.clone(),
            self.package_base,
            self.handled.clone(),
            self.strict_names,
        );
        // A `from` clause names the derivation it transforms, so it is a name the body
        // states, in the header rather than in an item.
        let lent = lent.filter(|_| package.from.is_none() && !names_its_derivation(&package.body));
        let built = self.package_body(PackageBody {
            name: lent.as_deref(),
            declaration: false,
            generics: &[],
            from: package.from.as_ref(),
            overlay: false,
            body: &package.body,
            span,
        });
        self.package_name = name;
        self.package_base = base;
        self.handled = handled;
        self.strict_names = strict_names;
        typed(Type::Derivation, ExprKind::Package(Box::new(built)))
    }

    fn package_body(&mut self, package: PackageBody<'_>) -> CorePackage {
        // A declaration owns its name and its generics; a value is written inside the package
        // that encloses it and reads `Sys` from there, so those two stay as they are.
        if package.declaration {
            self.package_name = package.name.map(str::to_string);
            self.package_generics = package
                .generics
                .iter()
                .map(|generic| generic.name.clone())
                .collect();
        }
        // `old` names the derivation being patched, which only a package with a `from` has.
        self.package_base = Some(package.from.is_some());
        // A package handles Build; a configuration module does not. This is what a `use`
        // compares a template's effects against. A package body also asserts while it
        // compiles the derivation, and it orders entries with `before`/`after`, so `Fail`
        // and `Order` are handled here as they are in a module body.
        self.handled = EffectRow::of([Effect::Build, Effect::Fail, Effect::Order]);
        // The builder's vocabulary is in scope in a package body.
        self.strict_names = false;
        self.env.push_at(Some(package.span));
        // A package body is a statement list of its own, so its `let`s are what an assignment
        // in it replaces.
        self.frames.push(Frame::new(self.env.depth()));
        // `pname` is the name the generated package binds, and a body reads it. A value has
        // no name to bind, so only one that writes `pname` itself may read it.
        if package.name.is_some() || writes_pname(package.body) {
            self.env.bind("pname", Type::Str);
        }
        for generic in package.generics {
            self.env.bind(generic.name.clone(), Type::Any);
        }
        if package.from.is_some() {
            self.env.bind_parameter_at(
                "old".to_string(),
                Type::Any,
                package.span,
                crate::core::BindingKind::Let,
            );
        }
        // The values a body writes out, by name: a condition that names one is decided.
        let written_out: std::collections::BTreeMap<String, ast::Expr> = package
            .body
            .iter()
            .filter_map(|item| match item {
                ast::ModuleItem::Let(let_item) => match &let_item.pattern {
                    ast::Pattern::Ident { name, .. } if is_written_value(&let_item.value) => {
                        Some((name.clone(), let_item.value.clone()))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let mut entries = Vec::new();
        // The names a body binds are visible to its `from` clause, which may name one
        // (`from inner`), so they are bound before the base is elaborated. The name each of
        // them writes is decided here, once: a body that binds a name twice (or reassigns it)
        // writes a second binding under a name of its own, as a module body does.
        self.body_symbols.push(Default::default());
        self.prebind_lets(package.body);
        // `package x from prev.x { … }` starts from the derivation the layer below defines,
        // so the base is the first entry: everything the body writes is applied to it.
        // A `from` that names anything else — a generic's field (`from Sys.gnomeExtensions."x"`)
        // or a name the body binds (`from inner`) — is an expression.
        if let Some(from) = &package.from {
            let below = matches!(
                from.first(),
                Some(ast::Segment::Name(name)) if name == "prev"
            );
            let base = if below {
                CoreBuild::From {
                    // The lowering writes the leading `prev` itself, so the path it is
                    // given is the rest of it: `from prev.libtorrent` names one segment.
                    target: Some(
                        from.iter()
                            .filter_map(|segment| match segment {
                                ast::Segment::Name(name) | ast::Segment::Quoted(name) => {
                                    Some(name.clone())
                                }
                                ast::Segment::Dynamic(_) => None,
                            })
                            .skip(1)
                            .collect(),
                    ),
                    statements: Vec::new(),
                    value: None,
                }
            } else {
                let mut expression = self.expression_path(from);
                let _ = &mut expression;
                CoreBuild::From {
                    target: None,
                    statements: Vec::new(),
                    value: expression,
                }
            };
            entries.push(base);
        }
        // `version = @witness("id", probe) "1.2.3"`: the lock holds the resolved version
        // under that id, so the rendering reads it there rather than under the binding.
        let version = version_entry(package.body);
        let version_witness = version.and_then(ast::Expr::witness_id);
        let version_binding = version.and_then(|value| version_binding(package.body, value));
        for item in package.body {
            match item {
                ast::ModuleItem::Build(build) => {
                    entries.push(self.build_item(build));
                }
                // `emit <section>.<name> = …` writes the derivation: the sections a package
                // body states are the ones an `emit` may name, and a path outside them has
                // nowhere to go.
                ast::ModuleItem::Emit(emit) => {
                    let first = match &emit.target.kind {
                        ast::ExprKind::Name(name) => Some(name.clone()),
                        // `build.<attribute>`: the head of the path is what names the
                        // derivation, however deep the attribute goes.
                        ast::ExprKind::Field { base, .. } => match &base.kind {
                            ast::ExprKind::Name(name) => Some(name.clone()),
                            _ => None,
                        },
                        _ => None,
                    };
                    let sections = ["build", "deps", "meta", "passthru", "tests", "args"];
                    if !first
                        .as_deref()
                        .is_some_and(|first| sections.contains(&first))
                    {
                        self.error_rule(
                            Code::Structure,
                            "E0432",
                            emit.span.clone(),
                            "an `emit` in a package body writes `build`, `deps`, `meta`, `passthru`, `tests` or `args`: a derivation has no configuration tree",
                        );
                        continue;
                    }
                    let mut statements = Vec::new();
                    self.one_body_item(item, &mut statements);
                    for statement in statements {
                        entries.push(CoreBuild::Other(statement));
                    }
                }
                ast::ModuleItem::Use(use_item) => self.use_in_package(use_item, &mut entries),
                // `options` declares parameters of a module, and a package body has none: a
                // derivation takes what it needs from the package set it names.
                ast::ModuleItem::Options(block) => self.error_rule(
                    Code::Structure,
                    "E0430",
                    block.span.clone(),
                    "a package body has no `options`; a dependency is `need`, and an attribute of the derivation is `build { … }`",
                ),
                // `if <static> { … }` selects the entries it holds; a condition only evaluation
                // knows has no place in a derivation's attribute set.
                ast::ModuleItem::Expr(ast::Expr {
                    kind: ast::ExprKind::If(branch),
                    span,
                }) => {
                    // `let flag = true` above `if flag { … }`: the binding's value is what
                    // the condition says, so the branch is decided here rather than left to a
                    // target language that has no `if` in an attribute set.
                    let condition = match &branch.condition.kind {
                        ast::ExprKind::Name(name) => written_out
                            .get(name)
                            .cloned()
                            .unwrap_or_else(|| (*branch.condition).clone()),
                        _ => (*branch.condition).clone(),
                    };
                    let taken = match &self.infer(&condition).kind {
                        ExprKind::Bool(true) => Some(&*branch.then_branch),
                        ExprKind::Bool(false) => branch.else_branch.as_deref(),
                        _ => {
                            self.error_rule(
                                Code::Structure,
                                "E0431",
                                span.clone(),
                                "an `if` in a package body needs a condition the compiler can decide",
                            );
                            None
                        }
                    };
                    if let Some(block) = taken
                        && let ast::ExprKind::Block(body) = &block.kind
                    {
                        // The compiler decided the condition, so the branch is walked where it
                        // stands and its items are the body's own: a `let` there is a binding
                        // of this body, and an assignment replaces one of them. The branch is a
                        // statement list of its own, so its `let`s are pre-bound here or a name
                        // they shadow would be written twice into the body's `let`.
                        self.body_symbols.push(Default::default());
                        self.prebind_lets(&body.items);
                        for inner in &body.items {
                            match inner {
                                ast::ModuleItem::Build(build) => {
                                    entries.push(self.build_item(build))
                                }
                                other => {
                                    let mut statements = Vec::new();
                                    self.one_body_item(other, &mut statements);
                                    entries.extend(
                                        statements.into_iter().map(CoreBuild::Other),
                                    );
                                }
                            }
                        }
                        self.body_symbols.pop();
                    }
                }
                // A package body is a list of items, and a value on its own line says
                // nothing about the derivation. It used to be dropped, which turned a
                // mistyped section into a package that quietly lacked what it declared.
                ast::ModuleItem::Expr(value) => {
                    self.error_rule(
                        Code::Structure,
                        "E0448",
                        value.span.clone(),
                        "a package body holds items: `meta`, `args`, `build`, `deps`, `tests`, `passthru`, `phase`, `let`, `use`, or an `if` around them; a value on its own line is none of these",
                    );
                }
                other => {
                    let mut statements = Vec::new();
                    self.one_body_item(other, &mut statements);
                    for statement in statements {
                        entries.push(CoreBuild::Other(statement));
                    }
                }
            }
        }
        self.body_symbols.pop();
        self.env.pop();
        self.frames.pop();
        self.package_base = None;
        CorePackage {
            name: package.name.map(str::to_string),
            generics: package.generics.iter().map(|g| g.name.clone()).collect(),
            version_witness,
            version_binding,
            overlay: package.overlay,
            entries,
            effects: EffectRow::of([Effect::Build]),
        }
    }

    pub(crate) fn use_in_package(&mut self, use_item: &ast::UseItem, out: &mut Vec<CoreBuild>) {
        let Some(name) = self.template_of(use_item) else {
            return;
        };
        let Some(template) = self.world.template(&name).cloned() else {
            let message = format!("`{name}` is not a module in scope");
            self.error_rule(Code::Name, "E113", use_item.span.clone(), message);
            return;
        };
        if self.instantiating.iter().any(|seen| *seen == name) {
            let message = format!("`{name}` uses itself");
            self.error_rule(Code::Structure, "E112", use_item.span.clone(), message);
            return;
        }
        // The mixin's own state: its generics and the options the record supplies.
        self.env.push();
        if let ast::ModuleHeader::Template { generics, .. } = &template.decl.header {
            for (index, generic) in generics.iter().enumerate() {
                let ty = match use_item.generics.get(index) {
                    Some(ast::Type {
                        kind: ast::TypeKind::Named { name, arguments },
                        ..
                    }) if arguments.is_empty() => {
                        self.bind_adapter(&generic.name, name);
                        self.env.lookup(name).cloned().unwrap_or(Type::Any)
                    }
                    _ => Type::Any,
                };
                self.env.bind(generic.name.clone(), ty);
            }
        }
        let options = crate::resolve::template_options(&template);
        let mut provided: Vec<(String, TypedExpr)> = Vec::new();
        // `cargoHash = @witness("cargo") fromBuild`: the node the answer is recorded under.
        let mut provided_witnesses: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        // A value the lock answers for (`fromBuild`) is checked against nothing here: what it
        // stands for is the hash the lock holds, which the use site's coercion cannot see.
        let mut built: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        if let Some(arguments) = &use_item.arguments {
            for entry in &arguments.entries {
                let ast::RecordKey::Path(path) = &entry.key else {
                    continue;
                };
                let key = render_path(path);
                let witness = match &entry.value {
                    ast::RecordValue::Expr(value) => value.witness_id(),
                    _ => None,
                };
                let value = match &entry.value {
                    ast::RecordValue::Expr(value) => self.infer(value),
                    ast::RecordValue::Punned(name) => self.name(name, &entry.span),
                    ast::RecordValue::Type(_) => continue,
                };
                if let Some(id) = witness {
                    provided_witnesses.insert(key.clone(), id);
                }
                if matches!(&entry.value, ast::RecordValue::Expr(value) if value.settles_by_build())
                {
                    built.insert(key.clone());
                }
                provided.push((key, value));
            }
        }
        for (path, declared_ty) in &options.fields {
            let supplied = provided
                .iter()
                .find(|(key, _)| key == &path.0)
                .map(|(_, value)| value.ty.clone());
            let ty = match &supplied {
                Some(value) => nxl_core::join_types(declared_ty, value),
                None => declared_ty.clone(),
            };
            // A declared option the use site does not fill has to be optional or defaulted,
            // the same rule a module's `use` states: a mixin that needs a tree
            // (`source: Derivation`) says so where it is written, not by failing later.
            let optional = matches!(declared_ty, Type::Optional(_));
            if supplied.is_none()
                && !optional
                && template
                    .find_option(&path.0)
                    .is_some_and(|field| field.default.is_none())
            {
                let message = format!("`{name}` needs a value for `{}`", path.0);
                self.error_rule(Code::Structure, "E115", use_item.span.clone(), message);
            }
            self.env.bind(path.0.clone(), ty);
        }
        // Every field the record supplies is bound, declared as an option or not: a mixin
        // reads names its caller provides, and its own `options { }` only says which ones it
        // wants checked.
        for (name, value) in &provided {
            if !options
                .fields
                .contains_key(&nxl_core::Label::new(name.clone()))
            {
                self.env.bind(name.clone(), value.ty.clone());
                self.env.substitute(name.clone(), value.clone());
            }
        }
        // A mixin without declared options is parameterised by its record.
        if options.fields.is_empty() {
            for (name, value) in &provided {
                let witness = provided_witnesses.get(name).cloned();
                let value = self.resolve_provided(name, witness.as_deref(), value, use_item);
                self.env.bind(name.clone(), value.ty.clone());
                self.env.substitute(name.clone(), value);
            }
        } else {
            // With declared options, each name the body reads stands for the value the use
            // site wrote, or for the declared default, or for `null` when there is neither.
            for path in options.fields.keys() {
                let value = match provided.iter().find(|(key, _)| key == &path.0) {
                    Some((_, value)) => {
                        let witness = provided_witnesses.get(&path.0).cloned();
                        self.resolve_provided(&path.0, witness.as_deref(), value, use_item)
                    }
                    None => match template
                        .find_option(&path.0)
                        .and_then(|field| field.default.clone())
                    {
                        // `cargoHash: ?Str = null` that the use site does not fill is the
                        // witness the lock file holds, if it has one. A mixin may name the
                        // node its answer is recorded under.
                        Some(default) if is_null_literal(&default) => {
                            let witness = default.witness_id();
                            self.lock_answer(&path.0, witness.as_deref(), use_item)
                        }
                        // A mixin says which of its options a build must settle, and
                        // `fromBuild` is that statement: the lock's answer when it has one,
                        // and otherwise the placeholder a build rejects plus the warning that
                        // names the node — reading it as "unset" would leave a build failing
                        // on an attribute that is not there, with nothing saying why.
                        Some(default) if default.settles_by_build() => {
                            let witness = default.witness_id();
                            self.lock_answer_with(&path.0, witness.as_deref(), use_item, false)
                        }
                        Some(default) => self.infer(&default),
                        None => self.lock_answer(&path.0, None, use_item),
                    },
                };
                self.env.bind(path.0.clone(), value.ty.clone());
                self.env.substitute(path.0.clone(), value);
            }
        }
        self.instantiating.push(name.clone());
        for item in &template.decl.body {
            match item {
                ast::ModuleItem::Build(build) => out.push(self.build_item(build)),
                ast::ModuleItem::Let(let_item) => {
                    let names = pattern_names(&let_item.pattern);
                    let expected = let_item.ty.as_ref().map(|ty| self.ty(ty));
                    let previous = self.in_let_value;
                    self.in_let_value = true;
                    let mut value = self.check(&let_item.value, expected.as_ref());
                    self.in_let_value = previous;
                    if let Some(name) = names.first() {
                        let witness = let_item.value.witness_id();
                        self.fill_fetch_fields(
                            witness.as_deref(),
                            name,
                            &mut value,
                            &let_item.value,
                            &let_item.span,
                        );
                    }
                    // A binding whose value is written out stands for that value: `let flag =
                    // true` above `if flag { build … }` is a condition the compiler decides.
                    // The name is bound as a value rather than as a parameter, because a
                    // parameter shadows the substitution and the read would stay opaque.
                    let scheme = self.generalize(&value.ty);
                    for (name, span) in pattern_names_at(&let_item.pattern) {
                        self.env.bind_parameter_at(
                            name.clone(),
                            value.ty.clone(),
                            &span,
                            crate::core::BindingKind::Let,
                        );
                        self.env.set_scheme(name, scheme.clone());
                    }
                    out.push(CoreBuild::Other(Statement::Let {
                        names,
                        ty: value.ty.clone(),
                        value,
                        span: let_item.span.clone(),
                    }));
                }
                ast::ModuleItem::Use(inner) => self.use_in_package(inner, out),
                _ => {}
            }
        }
        self.instantiating.pop();
        self.env.pop();
    }
}

/// The value a package body writes as its `version`.
fn version_entry(body: &[ast::ModuleItem]) -> Option<&ast::Expr> {
    body.iter().find_map(|item| {
        let ast::ModuleItem::Build(ast::BuildItem::Section {
            section, entries, ..
        }) = item
        else {
            return None;
        };
        if *section != ast::Section::Identity {
            return None;
        }
        entries.iter().find_map(|entry| {
            if entry.path.as_slice() != ["version".to_string()] {
                return None;
            }
            Some(&entry.value)
        })
    })
}

/// The name the lock records a body's version under: the `let` binding that states the
/// tracked value, or `version` when the entry states it itself. The updater records a tracked
/// value under the binding around it, so the reader has to ask for the same name.
fn version_binding(body: &[ast::ModuleItem], value: &ast::Expr) -> Option<String> {
    let mut name = "version".to_string();
    let mut current = value;
    // `version = release` reads a binding, and `let release = track(…)` is where the answer
    // is recorded, so the name to ask for is the one that states the value.
    for _ in 0..8 {
        let ast::ExprKind::Name(next) = &current.unannotated().kind else {
            break;
        };
        let Some(initial) = let_value(body, next) else {
            break;
        };
        name = next.clone();
        current = initial;
    }
    Some(name)
}

/// The value a body's `let` binds to `name`.
fn let_value<'a>(body: &'a [ast::ModuleItem], name: &str) -> Option<&'a ast::Expr> {
    body.iter().find_map(|item| {
        let ast::ModuleItem::Let(item) = item else {
            return None;
        };
        match &item.pattern {
            ast::Pattern::Ident { name: bound, .. } if bound == name => Some(&item.value),
            _ => None,
        }
    })
}

/// The package sets a value reads from, by the names the body gives them.
fn used_universes(value: &TypedExpr, generics: &[String], out: &mut Vec<String>) {
    match &value.kind {
        ExprKind::Ambient(name) | ExprKind::Local { name, .. } => {
            if generics.iter().any(|generic| generic == name) {
                out.push(name.clone());
            }
        }
        ExprKind::Str(parts) => {
            for part in parts {
                if let Some(value) = &part.value {
                    used_universes(value, generics, out);
                }
            }
        }
        ExprKind::Record(fields) => {
            for field in fields {
                used_universes(&field.value, generics, out);
            }
        }
        ExprKind::List(items) => {
            for item in items {
                used_universes(item, generics, out);
            }
        }
        ExprKind::Lambda { body, .. } => used_universes(body, generics, out),
        ExprKind::Call { callee, arguments } => {
            used_universes(callee, generics, out);
            for argument in arguments {
                used_universes(argument, generics, out);
            }
        }
        ExprKind::Field { base, dynamic, .. } => {
            used_universes(base, generics, out);
            if let Some(dynamic) = dynamic {
                used_universes(dynamic, generics, out);
            }
        }
        ExprKind::Index { base, index } => {
            used_universes(base, generics, out);
            used_universes(index, generics, out);
        }
        ExprKind::Binary { left, right, .. } => {
            used_universes(left, generics, out);
            used_universes(right, generics, out);
        }
        ExprKind::Unary { operand, .. } => used_universes(operand, generics, out),
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            used_universes(condition, generics, out);
            used_universes(then_branch, generics, out);
            if let Some(else_branch) = else_branch {
                used_universes(else_branch, generics, out);
            }
        }
        ExprKind::Pipe { init, steps } => {
            used_universes(init, generics, out);
            for step in steps {
                used_universes(step, generics, out);
            }
        }
        _ => {}
    }
}
