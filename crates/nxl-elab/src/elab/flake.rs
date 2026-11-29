//! The flake declaration: `inputs { … }`, `flake { … }` and the `export`s it holds.
//!
//! A flake says what the repository hands out, so it is read once for the whole tree rather
//! than per file: its exports are expressions, and the package sets it names are what the
//! generated `flake.nix` reads. None of it is a module, which is why this pass stands beside
//! the file-level elaboration in the crate root instead of inside it.

use nxl_core::Type;
use nxl_diagnostics::{Diagnostic, Span};
use nxl_syntax::ast;

use super::{Elaborator, TopItem, inner_path, pattern_names, pattern_names_at};
use crate::core;
use crate::core::{BindingKind, ScopedBinding, TypedExpr};
use crate::env::Env;
use crate::interface_checks;
use crate::resolve::World;
use crate::summary::Summary;

/// One package set the declaration names, elaborated.
pub struct FlakeEnvironment {
    pub name: String,
    pub base: TypedExpr,
    pub config: Option<TypedExpr>,
    /// The overlay chain, one entry per value written in `overlays = [ … ]`; the anchor is
    /// one of them. An environment with none is still an environment: the base and the
    /// config are what make it one.
    pub overlays: Vec<TypedExpr>,
}

/// One configuration an `export <slot>` block names, elaborated.
pub struct FlakeConfig {
    pub slot: String,
    pub name: String,
    /// `host1 = mkHost(cfg)`: the configuration as a value, when it is not a constructor.
    pub value: Option<TypedExpr>,
    pub system: String,
    /// `host`, `home` or `darwin`.
    pub constructor: String,
    /// `env = <package set>`: the set the configuration is built in, a function of system.
    pub environment: Option<TypedExpr>,
    /// `args { … }`, which becomes `specialArgs` or `extraSpecialArgs` by dialect.
    pub args: Option<TypedExpr>,
    /// `mount …` and `import nix …`, in source order. A `for` contributes the same list once
    /// per element, which is a `map` in the output rather than a splice.
    pub modules: Vec<ModulePiece>,
    /// `overlays += [ … ]`: extensions the host's package set takes.
    pub overlays: Vec<TypedExpr>,
    /// `homeUsers(…) { … }`, which this compiler does not lower yet.
    pub home_users: Option<FlakeHomeUsers>,
}

/// One piece of a configuration's module list.
pub enum ModulePiece {
    One(TypedExpr),
    /// `for name in source { mount … }`: the mounts repeat once per element.
    Mapped {
        binding: String,
        source: TypedExpr,
        mounts: Vec<TypedExpr>,
    },
}

/// A host's `homeUsers` block, elaborated.
pub struct FlakeHomeUsers {
    /// The options in the parentheses: `useGlobalPkgs`, `backupFileExtension`, …
    pub options: Option<TypedExpr>,
    /// User key to the modules it mounts. The key is a segment, so a loop's variable can
    /// name the user.
    pub users: Vec<(nxl_syntax::ast::Segment, Vec<TypedExpr>)>,
    /// The list a `for` around the users iterates, when there is one.
    pub loop_source: Option<TypedExpr>,
    pub loop_binding: Option<String>,
}

/// `export packages from … { … }`, elaborated.
pub struct FlakePackages {
    /// The name the generated flake reads the package set by.
    pub environment: String,
    /// Whether the declaration's own `let` binds that name. A name the compiler made is
    /// bound by the export itself.
    pub environment_bound: bool,
    /// Slot to package set: the other sets a package may name.
    pub bindings: Vec<(String, TypedExpr)>,
    pub dev_shells: bool,
    pub checks: bool,
    /// How a check is named, with `{package}` and `{check}` standing for the two halves.
    pub check_name: String,
    /// Package names the export leaves out, as `exclude = [ … ]` says.
    pub excluded: Vec<String>,
    /// Whether the export publishes `overlays.default`; `overlay = false` keeps it out.
    pub overlay: bool,
}

/// The parts of a `flake { … }` declaration, elaborated.
pub struct Flake {
    pub description: Option<TypedExpr>,
    /// The `inputs { … }` declaration, when the file has one.
    pub input_declarations: Option<Vec<FlakeInput>>,
    pub outputs: Option<TypedExpr>,
    /// `export <slot> = …` / `export <slot> { … }` / `export <slot>.<name> = …`: outputs the
    /// declaration adds to the ones the module set produces. A dotted target names one entry
    /// of the slot, which is what `name` holds.
    pub slots: Vec<(String, Option<String>, TypedExpr)>,
    pub environments: Vec<FlakeEnvironment>,
    pub packages: Option<FlakePackages>,
    /// Every configuration the file exports.
    pub configs: Vec<FlakeConfig>,
    /// The file's top-level `let` bindings, which a flake-level expression may call.
    pub bindings: Vec<(String, TypedExpr)>,
    /// `systems = [ … ]`, when the declaration states it.
    pub systems: Option<TypedExpr>,
    /// What elaborating the declaration reported. A consumer that writes the flake has to
    /// read this before it writes: a diagnostic means the output would be wrong.
    pub diagnostics: Vec<nxl_diagnostics::Diagnostic>,
    /// The `.nxl` files a flake-level expression reads the value of whose type was not known
    /// while it was checked, so the driver can work that type out and check the file again.
    pub value_imports: Vec<std::path::PathBuf>,
    /// Every expression the declaration elaborated, which is what a hover inside its exports
    /// reads.
    pub values: Vec<TypedExpr>,
    /// Every read of a name and the declaration it resolved to, inside the declaration.
    pub resolutions: Vec<(Span, Span, crate::core::BindingKind)>,
    /// Every name the declaration binds, with the region it is visible in.
    pub scopes: Vec<crate::core::ScopedBinding>,
}

/// One input of an `inputs { … }` declaration, elaborated.
pub struct FlakeInput {
    pub qualifier: Option<ast::InputQualifier>,
    pub kind: Option<ast::InputKind>,
    pub name: String,
    pub source: TypedExpr,
    /// A record after the source, merged into the input's attributes.
    pub extra: Option<TypedExpr>,
    pub docs: Vec<String>,
}

/// The items of a body with its compile-time branches resolved.
///
/// `if pathExists(…) { … }` is decided here: the tree is present, so which items exist is a
/// fact about the repository rather than about the evaluation.
fn selected(
    items: &[ast::ExportOption],
    elaborator: &mut Elaborator<'_>,
) -> Vec<ast::ExportOption> {
    let mut out = Vec::new();
    for item in items {
        match &item.condition {
            // The condition is elaborated here, so `pathExists` has already answered with a
            // literal: a branch nobody takes contributes nothing.
            Some(condition) => {
                let decision = elaborator.expression_of(condition);
                if matches!(decision.kind, core::ExprKind::Bool(true)) {
                    out.extend(selected(&item.branch, elaborator));
                }
            }
            None => out.push(item.clone()),
        }
    }
    out
}

/// The name the compiler gives a package set written inside `export packages`. It is not a
/// name the declaration knows, so no `let` can collide with it by accident.
const PACKAGES_ENVIRONMENT: &str = "packagesEnv";

/// The package set `export packages` builds in, as a name and whether the declaration's own
/// `let` binds it.
///
/// A name a `let` holds is preferred: the generated flake then reads that binding rather than
/// building a second copy of the same set. An `env { … }` written in the export is named here
/// and bound by the export. Anything else — a call that returns a set — leaves the compiler
/// without the overlay chain, and `prev` is cut at the anchor inside it.
fn packages_environment(
    options: &[ast::ExportOption],
    span: &nxl_diagnostics::Span,
    environments: &mut Vec<FlakeEnvironment>,
    elaborator: &mut Elaborator<'_>,
) -> (String, bool) {
    let Some(value) = options
        .iter()
        .find(|option| option.head.join(".") == "env")
        .and_then(|option| option.value.as_ref())
    else {
        elaborator.diagnostics.push(
            Diagnostic::error(
                nxl_diagnostics::Code::Structure,
                span.clone(),
                "`export packages` needs `env = <package set>`",
            )
            .with_rule("E0424"),
        );
        return (String::new(), false);
    };
    if let ast::ExprKind::Name(name) = &value.kind
        && environments
            .iter()
            .any(|environment| &environment.name == name)
    {
        return (name.clone(), true);
    }
    if let core::ExprKind::Env(env) = &elaborator.expression_of(value).kind {
        environments.push(FlakeEnvironment {
            name: PACKAGES_ENVIRONMENT.to_string(),
            base: env.base.clone(),
            config: env.config.clone(),
            overlays: env.overlays.clone(),
        });
        return (PACKAGES_ENVIRONMENT.to_string(), false);
    }
    elaborator.diagnostics.push(
        Diagnostic::error(
            nxl_diagnostics::Code::Structure,
            value.span.clone(),
            "the package set's overlay chain has to be written out: name a `let` that holds an `env { … }` value, or write one here",
        )
        .with_rule("E0425"),
    );
    (String::new(), false)
}

/// The default name of a derived check: the package, then the test it carries.
/// The pattern a derived check is named by when the declaration states none; the library
/// states it, and this is what a caller reads when it cannot ask the library.
pub const DEFAULT_CHECK_NAME: &str = "{package}-{check}";

/// `checkName = "…"`, when the declaration states it.
fn text_option(options: &[ast::ExportOption], name: &str) -> Option<String> {
    options
        .iter()
        .find(|option| option.head.join(".") == name)
        .and_then(|option| option.value.as_ref())
        .and_then(|value| match &value.kind {
            // The literal keeps its quotes; a plain one is what a naming pattern is.
            ast::ExprKind::Str(text) => Some(
                text.raw
                    .trim_start_matches('"')
                    .trim_end_matches('"')
                    .to_string(),
            ),
            _ => None,
        })
}

/// `derive <name> = true`.
fn flag(options: &[ast::ExportOption], name: &str) -> bool {
    let wanted = format!("derive.{name}");
    options
        .iter()
        .find(|option| option.head.join(".") == wanted)
        .and_then(|option| option.value.as_ref())
        .and_then(|value| match &value.kind {
            ast::ExprKind::Bool(value) => Some(*value),
            _ => None,
        })
        .unwrap_or(false)
}

/// The declaration's own bindings: the file's top-level `let`s and the ones the block holds.
/// A name both declare is the block's, because the block is where an export is written.
///
/// Each value is elaborated here and its name then stands for the type it produced, so the
/// exports below are checked against what the binding holds rather than against `Any`. The
/// bindings are written once and in order: a binding read by a later one is typed, which is
/// the shape `hosts = import(…)({ hostConfigs, … })` needs.
fn declared_bindings(
    file: &ast::File,
    declaration: &ast::FlakeDecl,
    elaborator: &mut Elaborator<'_>,
) -> Vec<(String, TypedExpr)> {
    let mut bindings: Vec<(String, TypedExpr)> = Vec::new();
    let file_bindings = file.items.iter().filter_map(|item| match &item.kind {
        ast::ItemKind::Let(let_item) => Some((&let_item.pattern, &let_item.value)),
        _ => None,
    });
    let block_bindings = declaration
        .bindings
        .iter()
        .map(|binding| (&binding.pattern, &binding.value));
    for (pattern, written) in file_bindings.chain(block_bindings) {
        let mut names = pattern_names(pattern);
        let name = names.pop().unwrap_or_default();
        let value = elaborator.flake_value(written);
        for bound in pattern_names(pattern) {
            elaborator.env.bind(bound, value.ty.clone());
        }
        match bindings.iter_mut().find(|(known, _)| *known == name) {
            Some(entry) => entry.1 = value,
            None => bindings.push((name, value)),
        }
    }
    bindings
}

/// What a member of an export slot has to be, where the language can state it.
///
/// A member of `packages`, `devShells` or `checks` is a derivation the flake hands out, and a
/// member of `overlays` is what the target language calls an overlay: a function of the two
/// package sets. Nothing here says what a package set holds, so it is `Attrs` on both sides.
fn slot_member(slot: &str) -> Option<Type> {
    match slot {
        "packages" | "devShells" | "checks" => Some(Type::Derivation),
        "overlays" => Some(Type::Function {
            params: vec![(None, Type::Attrs)],
            result: Box::new(Type::Function {
                params: vec![(None, Type::Attrs)],
                result: Box::new(Type::Attrs),
                effects: nxl_core::EffectRow::empty(),
            }),
            effects: nxl_core::EffectRow::empty(),
        }),
        _ => None,
    }
}

/// What a slot written without entries has to be: `formatter` is a derivation the target
/// language builds, and no other slot states one type for the whole value.
fn slot_whole(slot: &str) -> Option<Type> {
    match slot {
        "formatter" => Some(Type::Derivation),
        _ => None,
    }
}

/// The row an `export <slot> { … }` writes, every entry holding what the slot's members are.
/// A key that is not a written name is a shape this row cannot state, so the block is then
/// elaborated without one.
fn member_row(record: &ast::RecordExpr, member: &Type) -> Option<nxl_core::Row> {
    let mut fields = Vec::new();
    for entry in &record.entries {
        let ast::RecordKey::Path(path) = &entry.key else {
            return None;
        };
        match path.as_slice() {
            [ast::Segment::Name(name)] => {
                fields.push((nxl_core::Label::new(name.clone()), member.clone()))
            }
            [ast::Segment::Quoted(name)] if !name.contains("${") => {
                fields.push((nxl_core::Label::new(name.clone()), member.clone()))
            }
            _ => return None,
        }
    }
    Some(nxl_core::Row::closed(fields))
}

/// Elaborates the flake declaration of a file, when it has one.
pub fn elaborate_flake(
    file: &ast::File,
    imports: &Summary,
    world: &World,
    lock: &nxl_lock::Lockfile,
) -> Option<Flake> {
    let declaration = file.items.iter().find_map(|item| match &item.kind {
        ast::ItemKind::Flake(flake) => Some(flake),
        _ => None,
    })?;
    let mut environment = Env::from_summary(imports);
    for name in world.templates.keys() {
        environment.bind(name.clone(), Type::Any);
    }
    // `self` is the namespace a flake declaration names the anchor through, and its members
    // are the whole of it: a closed record, so a member that does not exist is an error with
    // the list of what does.
    // A flake-level expression is emitted inside the `outputs` lambda, so the names it reads
    // from there — the inputs above all — are in scope for the checker too.
    environment.bind("inputs".to_string(), Type::Any);
    // The declaration's own `let`s are all within the block, so each is visible throughout
    // it: a definition inside an export answers at the binding that declares it.
    environment.set_root_region(&file.span);
    // A top-level `let` is the assembler a repository writes (`let mkHost = cfg => …`), and a
    // flake-level expression calls it: the name is bound here the way an `env` name is.
    for item in &file.items {
        if let ast::ItemKind::Let(let_item) = &item.kind {
            for (name, span) in pattern_names_at(&let_item.pattern) {
                environment.bind_parameter_at(
                    name,
                    Type::Any,
                    &span,
                    crate::core::BindingKind::Let,
                );
            }
        }
    }
    // `flake { let x = … }`: a helper the block's exports read, in scope the same way.
    for binding in &declaration.bindings {
        for (name, span) in pattern_names_at(&binding.pattern) {
            environment.bind_parameter_at(name, Type::Any, &span, crate::core::BindingKind::Let);
        }
    }
    environment.bind(
        nxl_core::reserved::SELF.to_string(),
        Type::Record(nxl_core::Row::closed([(
            nxl_core::Label::new(nxl_core::reserved::REPO_OVERLAY.to_string()),
            Type::Any,
        )])),
    );
    // An input's source may be one of the fetchers, which are bound here so that a source
    // written that way elaborates instead of becoming a placeholder.
    for name in [
        "fetchGitHub",
        "fetchFromGitHub",
        "fetchGit",
        "fetchTarball",
        "fetchurl",
        "fetchTree",
    ] {
        environment.bind(name.to_string(), Type::Any);
    }
    let mut elaborator = Elaborator::new(file, environment, world, lock);
    elaborator.bind_types(&world.types);
    let input_declarations = declaration
        .inputs
        .as_ref()
        .map(|declaration| {
            declaration
                .entries
                .iter()
                .map(|entry| {
                    // `flake("url")`, `raw("url")`, `flake("url", { … })`: the constructor
                    // names the kind its head may also state, and the record after the comma
                    // is the input's options.
                    let (source, options) = match &entry.source.kind {
                        ast::ExprKind::Call {
                            callee, arguments
                        } if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "flake" || name == "raw") =>
                        {
                            let url = arguments.first().cloned();
                            (url, arguments.get(1).cloned())
                        }
                        _ => (Some(entry.source.clone()), None),
                    };
                    let options = match (options, &entry.extra) {
                        (Some(ast::Expr {
                            kind: ast::ExprKind::Record(record),
                            ..
                        }), _) => Some(record.clone()),
                        (_, Some(record)) => Some(record.clone()),
                        (_, None) => None,
                    };
                    FlakeInput {
                        qualifier: entry.qualifier,
                        kind: entry.kind,
                        name: entry.name.clone(),
                        source: source
                            .as_ref()
                            .map(|source| elaborator.expression_of(source))
                            .unwrap_or_else(|| elaborator.expression_of(&entry.source)),
                        extra: options.as_ref().map(|record| {
                            elaborator.expression_of(&ast::Expr {
                                kind: ast::ExprKind::Record(record.clone()),
                                span: record.span.clone(),
                            })
                        }),
                        docs: entry.docs.lines.clone(),
                    }
                })
                .collect()
        });
    // The declaration's own bindings, which a flake-level expression may call.
    let bindings = declared_bindings(file, declaration, &mut elaborator);
    // A package set a `let` names is a value like any other: the flake pass reads the four
    // dimensions out of the binding it wrote, which is what lets `export packages` cut `prev`
    // at the anchor. A binding that computes its set from arguments stays a function the
    // compiler cannot look into, and only a position that needs the whole chain says so.
    let mut environments: Vec<FlakeEnvironment> = bindings
        .iter()
        .filter_map(|(name, value)| match &value.kind {
            core::ExprKind::Env(env) => Some(FlakeEnvironment {
                name: name.clone(),
                base: env.base.clone(),
                config: env.config.clone(),
                overlays: env.overlays.clone(),
            }),
            _ => None,
        })
        .collect();
    let packages = declaration
        .exports
        .iter()
        .find_map(|export| match &export.target {
            ast::ExportTarget::Packages { options, .. } => Some((options, &export.span)),
            _ => None,
        })
        .map(|(options, span)| {
            // The set the packages are built in. A name a `let` holds is the declaration's
            // own; an `env { … }` written here becomes one the compiler names.
            let (environment, environment_bound) =
                packages_environment(options, span, &mut environments, &mut elaborator);
            FlakePackages {
                environment,
                environment_bound,
                bindings: options
                    .iter()
                    // `bind environments { … }` is two words; a declaration may also write the
                    // dotted form, and both say the same thing.
                    .find(|option| {
                        let head = option.head.join(".");
                        head == "bind.environments" || head == "bind"
                    })
                    .and_then(|option| option.record.as_ref())
                    .map(|record| {
                        record
                            .entries
                            .iter()
                            .filter_map(|entry| match (&entry.key, &entry.value) {
                                (ast::RecordKey::Path(path), ast::RecordValue::Expr(value)) => {
                                    match path.as_slice() {
                                        // The slot is a record key, so the name is the one the
                                        // overlay scope is read by; the value is the set.
                                        [ast::Segment::Name(name)] => {
                                            Some((name.clone(), elaborator.expression_of(value)))
                                        }
                                        _ => None,
                                    }
                                }
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                dev_shells: flag(options, "devShells"),
                checks: flag(options, "checks"),
                check_name: text_option(options, "checkName")
                    .unwrap_or_else(|| nxl_std::check_name()),
                excluded: options
                    .iter()
                    .find(|option| option.head.join(".") == "exclude")
                    .and_then(|option| option.value.as_ref())
                    .and_then(|value| match &value.kind {
                        ast::ExprKind::List(items) => Some(
                            items
                                .iter()
                                .filter_map(|item| match &item.kind {
                                    ast::ExprKind::Str(text) => Some(
                                        text.raw
                                            .trim_start_matches('"')
                                            .trim_end_matches('"')
                                            .to_string(),
                                    ),
                                    _ => None,
                                })
                                .collect(),
                        ),
                        _ => None,
                    })
                    .unwrap_or_default(),
                overlay: options
                    .iter()
                    .find(|option| option.head.join(".") == "overlay")
                    .and_then(|option| option.value.as_ref())
                    .map(|value| matches!(value.kind, ast::ExprKind::Bool(true)))
                    .unwrap_or(true),
            }
        });
    // Every export's expressions are elaborated with `self` in scope, which is the anchor a
    // flake-level expression reads: a name or a member that does not exist is a mistake, not
    // a feature to add later. A named slot's value is compared with what the slot holds.
    let mut slots: Vec<(String, Option<String>, TypedExpr)> = Vec::new();
    for export in &declaration.exports {
        match &export.target {
            ast::ExportTarget::Named { slot, name, value } => {
                let typed = elaborator.flake_export(slot, value);
                slots.push((slot.clone(), name.clone(), typed));
            }
            ast::ExportTarget::Packages { from, options } => {
                elaborator.expression_of(from);
                for option in options {
                    if let Some(value) = &option.value {
                        elaborator.expression_of(value);
                    }
                }
            }
            ast::ExportTarget::Configs { entries, .. } => {
                for entry in entries {
                    if let Some(value) = &entry.value {
                        elaborator.expression_of(value);
                    }
                    for item in &entry.items {
                        if let Some(value) = &item.value {
                            elaborator.expression_of(value);
                        }
                    }
                }
            }
        }
    }
    let configs_vec = declaration
        .exports
        .iter()
        .filter_map(|export| match &export.target {
            ast::ExportTarget::Configs { slot, entries } => Some((slot.clone(), entries)),
            _ => None,
        })
        .flat_map(|(slot, entries)| {
            entries
                .iter()
                .map(|entry| (slot.clone(), entry))
                .collect::<Vec<_>>()
        })
        .map(|(slot, entry)| FlakeConfig {
            slot,
            name: entry.name.clone(),
            value: entry
                .value
                .as_ref()
                .map(|value| elaborator.expression_of(value)),
            system: entry.system.clone(),
            constructor: entry.constructor.clone(),
            environment: selected(&entry.items, &mut elaborator)
                .iter()
                .find(|item| item.head.join(".") == "env")
                .and_then(|item| item.value.as_ref())
                .map(|value| elaborator.expression_of(value)),
            args: selected(&entry.items, &mut elaborator)
                .iter()
                .find(|item| item.head.join(".") == "args")
                .and_then(|item| item.record.as_ref())
                .map(|record| {
                    elaborator.expression_of(&ast::Expr {
                        kind: ast::ExprKind::Record(record.clone()),
                        span: record.span.clone(),
                    })
                }),
            modules: {
                let mut pieces = Vec::new();
                for item in &selected(&entry.items, &mut elaborator) {
                    // `for u in cfg.users { mount … }`: the mounts repeat, so the piece is a
                    // `map` over the source rather than a splice.
                    if let (Some(binding), Some(source)) = (&item.loop_binding, &item.loop_source) {
                        // The loop's variable is in scope for the body it repeats.
                        let source = elaborator.expression_of(source);
                        let mounts: Vec<core::TypedExpr> = elaborator.with_binding(
                            binding.clone(),
                            nxl_core::Type::Any,
                            |elaborator| {
                                item.branch
                                    .iter()
                                    .filter(|inner| inner.head.join(".") == "mount")
                                    .filter_map(|inner| inner.value.as_ref())
                                    .map(|value| elaborator.expression_of(value))
                                    .collect()
                            },
                        );
                        if mounts.is_empty() {
                            // A loop that repeats nothing is a body this compiler cannot
                            // read yet; emitting an empty map would hide that.
                            elaborator.diagnostics.push(
                                nxl_diagnostics::Diagnostic::error(
                                    nxl_diagnostics::Code::Structure,
                                    item.span.clone(),
                                    "a `for` in a configuration body is not lowered yet",
                                )
                                .with_rule("E0420"),
                            );
                            continue;
                        }
                        pieces.push(ModulePiece::Mapped {
                            binding: binding.clone(),
                            source,
                            mounts,
                        });
                        continue;
                    }
                    let head = item.head.join(".");
                    if head == "mount" || head == "import.nix" {
                        if let Some(value) = item.value.as_ref() {
                            pieces.push(ModulePiece::One(elaborator.module_list_item(value)));
                        }
                    }
                }
                pieces
            },
            overlays: selected(&entry.items, &mut elaborator)
                .iter()
                .filter(|item| item.head.join(".") == "overlays")
                .filter_map(|item| item.value.as_ref())
                .map(|value| elaborator.expression_of(value))
                .collect(),
            // `homeUsers` may sit inside a `for`: the loop's source is what names the users,
            // so it travels with the block.
            home_users: {
                let items = selected(&entry.items, &mut elaborator);
                let direct = items
                    .iter()
                    .find(|item| item.head.join(".") == "homeUsers")
                    .map(|item| (item, None::<&ast::Expr>, None::<&String>));
                let looped = items.iter().find_map(|item| {
                    let binding = item.loop_binding.as_ref()?;
                    let source = item.loop_source.as_ref()?;
                    item.branch
                        .iter()
                        .find(|inner| inner.head.join(".") == "homeUsers")
                        .map(|inner| (inner, Some(source), Some(binding)))
                });
                direct
                    .or(looped)
                    .map(|(item, source, binding)| FlakeHomeUsers {
                        loop_binding: binding.cloned(),
                        loop_source: source.map(|source| elaborator.expression_of(source)),
                        options: item.options.as_ref().map(|options| {
                            elaborator.expression_of(&ast::Expr {
                                kind: ast::ExprKind::Record(options.clone()),
                                span: options.span.clone(),
                            })
                        }),
                        users: item
                            .users
                            .iter()
                            .map(|(key, items)| {
                                (
                                    key.clone(),
                                    items
                                        .iter()
                                        .filter(|item| item.head.join(".") == "mount")
                                        .filter_map(|item| item.value.as_ref())
                                        .map(|value| elaborator.expression_of(value))
                                        .collect(),
                                )
                            })
                            .collect(),
                    })
            },
        })
        .collect();
    // The declaration's own expressions are elaborated before the diagnostics are read:
    // `outputs` is a lambda a reader writes, and a name it does not bind is reported here.
    // `description` and `systems` are compared with what the generated file states rather than
    // checked against it: a value the checker could not shape (`import(inputs.systems)`)
    // stays the expression a reader wrote, and only a written mistake is reported.
    let systems = declaration.systems.as_ref().map(|value| {
        let typed = elaborator.infer(value);
        elaborator.require(&typed, &Type::List(Box::new(Type::Str)));
        typed
    });
    let description = declaration.description.as_ref().map(|value| {
        let typed = elaborator.infer(value);
        elaborator.require(&typed, &Type::Str);
        typed
    });
    // `outputs` is a lambda, so the expected type is pushed into it: its parameter is the
    // inputs and its result is the flake the target language reads.
    let outputs = declaration.outputs.as_ref().map(|value| {
        elaborator.check(
            value,
            Some(&Type::Function {
                params: vec![(None, Type::Attrs)],
                result: Box::new(Type::Attrs),
                effects: nxl_core::EffectRow::empty(),
            }),
        )
    });
    // The declaration is not a top-level item, so its typed expressions and its scopes are
    // kept here for the language server: nothing else carries them.
    let mut values = elaborator.recorded_values();
    values.extend(
        systems
            .iter()
            .chain(description.iter())
            .chain(outputs.iter())
            .cloned(),
    );
    let (resolutions, scopes) = elaborator.scopes();
    let mut diagnostics = std::mem::take(&mut elaborator.diagnostics);
    diagnostics.extend(interface_checks::check(file));
    Some(Flake {
        value_imports: elaborator.value_imports.clone(),
        values,
        resolutions,
        scopes,
        bindings,
        configs: configs_vec,
        slots,
        environments,
        packages,
        systems,
        input_declarations,
        description,
        outputs,
        diagnostics,
    })
}

pub struct Elaborated {
    pub items: Vec<TopItem>,
    pub summary: Summary,
    pub diagnostics: Vec<Diagnostic>,
    /// Every read of a local name and the declaration it resolved to, which is the answer a
    /// definition or reference request needs without walking the tree again.
    pub resolutions: Vec<(Span, Span, BindingKind)>,
    /// Every name the file declares, with the region it is visible in, which is what a
    /// completion offers.
    pub bindings: Vec<ScopedBinding>,
    /// How many places needed a runtime contract because `Any` met a shape.
    pub contracts: usize,
    /// The `.nxl` files the file imports for their value whose type was not known while it
    /// was checked, so the driver can work that type out and check the file again.
    pub value_imports: Vec<std::path::PathBuf>,
    /// The expressions a flake declaration's exports elaborated. They are not top-level
    /// items, so this is the only place their types are kept for the language server.
    pub flake_values: Vec<TypedExpr>,
}

impl Elaborator<'_> {
    /// One binding of the declaration, elaborated where the block binds it.
    ///
    /// A binding of a declaration is a value, not a body: nothing at this level handles an
    /// effect, so a call that would write configuration has nowhere to write it, and a value
    /// that performs one is reported here. The name then stands for the type it produced.
    pub(crate) fn flake_value(&mut self, value: &ast::Expr) -> TypedExpr {
        let handled = std::mem::replace(&mut self.handled, nxl_core::EffectRow::empty());
        let typed = self.infer(value);
        self.flake_values.push(typed.clone());
        self.handled = handled;
        // A block that writes reports the effect in its own row rather than through a call,
        // so the row of the binding is what says whether the value kept `! Empty`.
        if !typed.effects.is_empty() {
            let performed: Vec<&str> = typed
                .effects
                .effects()
                .iter()
                .map(|effect| effect.as_str())
                .collect();
            self.error_rule(
                nxl_diagnostics::Code::Effect,
                "E0447",
                typed.span.clone(),
                format!(
                    "a flake-level `let` is a value, so it performs no effects: this one performs {}",
                    performed.join(", ")
                ),
            );
        }
        typed
    }

    /// One `export <slot>` value: elaborated, and compared with what the slot holds where the
    /// language can state it. A slot whose members it cannot state is read with no
    /// requirement, which is the gradual boundary and not a claim that anything fits.
    pub(crate) fn flake_export(&mut self, slot: &str, value: &ast::Expr) -> TypedExpr {
        let required = match &value.kind {
            // `export <slot> { <entry> = <value> }`: every entry is a member of the slot, so
            // the record is checked against a row whose fields are what a member is.
            ast::ExprKind::Record(record) => slot_member(slot)
                .and_then(|member| member_row(record, &member))
                .map(Type::Record),
            _ => slot_whole(slot),
        };
        let typed = match required {
            Some(required) => self.check(value, Some(&required)),
            None => self.infer(value),
        };
        self.flake_values.push(typed.clone());
        typed
    }

    pub(crate) fn host_pieces(
        &mut self,
        items: &[ast::ExportOption],
        loop_context: Option<(String, TypedExpr)>,
    ) -> Vec<core::HostPiece> {
        let mut pieces = Vec::new();
        for item in items {
            if let Some(condition) = &item.condition {
                let decision = self.infer(condition);
                match decision.kind {
                    core::ExprKind::Bool(true) => {
                        pieces.extend(self.host_pieces(&item.branch, loop_context.clone()))
                    }
                    core::ExprKind::Bool(false) => {}
                    _ => pieces.push(core::HostPiece::Optional {
                        condition: decision,
                        body: self.host_pieces(&item.branch, loop_context.clone()),
                    }),
                }
                continue;
            }
            if let (Some(binding), Some(source)) = (&item.loop_binding, &item.loop_source) {
                let source = self.infer(source);
                let body = self.with_binding_at(
                    binding.clone(),
                    Type::Any,
                    &item.span,
                    crate::core::BindingKind::For,
                    |elaborator| {
                        elaborator
                            .host_pieces(&item.branch, Some((binding.clone(), source.clone())))
                    },
                );
                if !body.is_empty() {
                    pieces.push(core::HostPiece::Mapped {
                        binding: binding.clone(),
                        source,
                        body,
                    });
                }
                continue;
            }
            if item.head.first().map(String::as_str) == Some("emit") {
                let Some(value) = item.value.as_ref() else {
                    continue;
                };
                let dynamic: Vec<&ast::Segment> = item
                    .path
                    .iter()
                    .filter(|segment| matches!(segment, ast::Segment::Dynamic(_)))
                    .collect();
                match (dynamic.as_slice(), &loop_context) {
                    // `a.${b}.c = v` inside a loop: one attribute set, paired from the list.
                    ([ast::Segment::Dynamic(segment)], Some((binding, source))) => {
                        let split = item
                            .path
                            .iter()
                            .position(|segment| matches!(segment, ast::Segment::Dynamic(_)))
                            .unwrap_or(0);
                        let names = |segments: &[ast::Segment]| -> Vec<String> {
                            segments
                                .iter()
                                .filter_map(|segment| match segment {
                                    ast::Segment::Name(name) => Some(name.clone()),
                                    ast::Segment::Quoted(name) => Some(name.clone()),
                                    ast::Segment::Dynamic(_) => None,
                                })
                                .collect()
                        };
                        let dynamic = self.infer(&ast::Expr {
                            kind: segment.kind.clone(),
                            span: segment.span.clone(),
                        });
                        let value = self.infer(value);
                        pieces.push(core::HostPiece::Emitted {
                            binding: binding.clone(),
                            source: source.clone(),
                            prefix: names(&item.path[..split]),
                            dynamic,
                            suffix: names(&item.path[split + 1..]),
                            value,
                        });
                    }
                    ([], _) => {
                        if let Some(names) = inner_path(&item.path) {
                            let value = self.infer(value);
                            pieces.push(core::HostPiece::EmittedOnce { path: names, value });
                        }
                    }
                    _ => self.error_rule(
                        nxl_diagnostics::Code::Structure,
                        "E0425",
                        item.span.clone(),
                        "an `emit` with a segment that runs at evaluation time needs a loop around it",
                    ),
                }
                continue;
            }
            match item.head.join(".").as_str() {
                // `checks { … }`: the host's own members of `flake.checks`; they are read where
                // the host value is built, so nothing is dropped here.
                "checks" => {}
                "mount" | "import.nix" => {
                    if let Some(value) = item.value.as_ref() {
                        pieces.push(core::HostPiece::One(self.module_list_item(value)));
                    }
                }
                // The four statements the call reads itself: at the top of the body the loop
                // above has already taken them, and inside a loop they cannot be repeated.
                "env" | "args" | "overlays" | "homeUsers" => {
                    if loop_context.is_some() {
                        self.error_rule(
                            nxl_diagnostics::Code::Structure,
                            "E0426",
                            item.span.clone(),
                            format!(
                                "`{}` configures the call itself, so it cannot sit in a loop",
                                item.head.join(".")
                            ),
                        );
                    }
                }
                // A statement that adds no module is a statement the compiler would have to
                // drop, which is what it must not do silently.
                _ => self.error_rule(
                    nxl_diagnostics::Code::Structure,
                    "E0427",
                    item.span.clone(),
                    format!(
                        "`{}` is not a statement of a configuration body: a host holds `mount`, `import nix`, `emit`, `for`, `if`, `checks`, and the four settings `env`, `args`, `overlays`, `homeUsers`",
                        item.head.join(".")
                    ),
                ),
            }
        }
        pieces
    }
}
