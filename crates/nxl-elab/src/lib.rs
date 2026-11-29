//! Resolution and type-directed elaboration.
//!
//! [`elaborate`] takes one lowered file and the summaries of the files it imports, and
//! produces typed Core plus the diagnostics the checker found. Everything the later passes
//! read comes from here; nothing after this point infers a type again.

pub mod core;
pub mod elab;
pub mod env;
pub mod flake_checks;
pub mod interface_checks;
pub mod resolve;
pub mod summary;

use std::path::Path;

use nxl_core::Type;
use nxl_diagnostics::Span;
use nxl_syntax::ast;

pub use core::{BindingKind, DeclaredOption, ScopedBinding, Statement, TypedExpr};
pub use core::{CoreBuild, CoreEntry, CorePackage};
pub use elab::flake::{
    DEFAULT_CHECK_NAME, Elaborated, Flake, FlakeConfig, FlakeEnvironment, FlakeHomeUsers,
    FlakeInput, FlakePackages, ModulePiece, elaborate_flake,
};
pub use elab::{CoreModule, FileElaboration, TopItem, type_of};
pub use env::Env;
pub use resolve::{Loader, MemoryFiles, NoFiles, World};
pub use summary::{Interface, ModuleShape, OptionShape, PackageShape, Summary, TypeScheme};

/// The value of a file that is only literals, when its whole content is one expression of
/// them: `[ "x86_64-linux" "aarch64-darwin" ]` is a list the compiler holds, and an import of
/// it is that list rather than a read at evaluation time. A file with a `let`, an import, a
/// module or any read from the surroundings has no value here.
pub fn static_value_of(file: &ast::File) -> Option<resolve::StaticValue> {
    let mut value = None;
    for item in &file.items {
        match &item.kind {
            // A type alias declares nothing at run time.
            ast::ItemKind::TypeAlias(_) => {}
            ast::ItemKind::Expr(expr) if value.is_none() => value = Some(static_of(expr)?),
            _ => return None,
        }
    }
    value
}

fn static_of(expr: &ast::Expr) -> Option<resolve::StaticValue> {
    match &expr.kind {
        ast::ExprKind::Bool(value) => Some(resolve::StaticValue::Bool(*value)),
        ast::ExprKind::Int(value) => Some(resolve::StaticValue::Int(*value)),
        ast::ExprKind::Str(literal) => {
            let text = literal.raw.trim();
            let inner = text.strip_prefix('"')?.strip_suffix('"')?;
            // An interpolation is a read, so a literal has a value only when it has none.
            if inner.contains("${") {
                return None;
            }
            Some(resolve::StaticValue::Str(inner.to_string()))
        }
        ast::ExprKind::List(items) => Some(resolve::StaticValue::List(
            items.iter().map(static_of).collect::<Option<Vec<_>>>()?,
        )),
        _ => None,
    }
}

/// Elaborates one file. The summaries of the imported files are what resolution reads, so a
/// change to a body never has to be re-elaborated by a file that only imports it.
pub fn elaborate(
    file: &ast::File,
    source: &Path,
    imports: &Summary,
    world: &World,
    lock: &nxl_lock::Lockfile,
) -> Elaborated {
    elaborate_with(
        file,
        source,
        imports,
        world,
        lock,
        nxl_std::default_context(),
    )
}

/// The same, with the names the slot this file is mounted in binds.
pub fn elaborate_with(
    file: &ast::File,
    source: &Path,
    imports: &Summary,
    world: &World,
    lock: &nxl_lock::Lockfile,
    context: Vec<String>,
) -> Elaborated {
    // A file that declares a flake states its inputs in the block, so `inputs` is not a name
    // the file reads before it: the block binds it where the block is written.
    let mut context = context;
    if file
        .items
        .iter()
        .any(|item| matches!(item.kind, ast::ItemKind::Flake(_)))
    {
        context.retain(|name| name != "inputs");
    }
    let mut environment = Env::from_summary_with(imports, context);
    for (path, ty) in &world.options.fields {
        environment.seed_option(path.0.clone(), ty.clone());
    }
    for (path, refinement) in &world.option_refinements {
        environment.seed_refinement(path.clone(), refinement.clone());
    }
    // A file's own top-level declarations are visible to its own bodies, so the summary of
    // the file is built first for the names it declares.
    let declared = summary_of(file);
    for (name, ty) in &declared.values {
        environment.bind(name.clone(), ty.clone());
    }
    // A template is not a value: `use` names it, and `template_of` reads the name from the
    // world, so binding it here would let a body read the module itself as a value — a read
    // that has nothing to write into the product.
    for (name, interface) in &world.interfaces {
        environment.bind(name.clone(), interface_record(interface));
    }
    // The flake-level items read `self` as the anchor namespace, which is a meaning `self`
    // has nowhere else — inside a package's `check`, `self` is the derivation being defined.
    // So they are elaborated once more, with that binding, for their diagnostics. An export's
    // value is emitted inside the `outputs` lambda, which takes `inputs`, so the inputs are in
    // scope for the block's own expressions even though the file around them does not read
    // them.
    let mut flake_environment = environment.clone();
    flake_environment.bind(
        nxl_core::reserved::SELF.to_string(),
        Type::Record(nxl_core::Row::closed([(
            nxl_core::Label::new(nxl_core::reserved::REPO_OVERLAY.to_string()),
            Type::Any,
        )])),
    );
    flake_environment.bind("inputs".to_string(), Type::Any);
    // A top-level `let` is a name a flake-level expression may refer to — the assembler a
    // repository writes (`let mkHost = cfg => …`) is exactly that.
    for item in &file.items {
        if let ast::ItemKind::Let(let_item) = &item.kind {
            for name in crate::elab::pattern_names(&let_item.pattern) {
                flake_environment.bind(name, Type::Any);
            }
        }
    }
    // `flake { let … }`: the block's own helper, which its exports read.
    for item in &file.items {
        if let ast::ItemKind::Flake(flake) = &item.kind {
            for binding in &flake.bindings {
                for name in crate::elab::pattern_names(&binding.pattern) {
                    flake_environment.bind(name, Type::Any);
                }
            }
        }
    }
    flake_environment.set_root_region(&file.span);
    let mut flake_elaborator = elab::Elaborator::new(file, flake_environment, world, lock);
    flake_elaborator.bind_types(&world.types);
    // The flake block's `export`s read `self` and the assembler a top-level `let` names, so
    // they are elaborated with this environment: the per-file pass only sees the block's
    // declaration, not what it holds.
    let mut flake_values: Vec<TypedExpr> = Vec::new();
    let block_exports: Vec<&ast::ExportDecl> = file
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ast::ItemKind::Flake(flake) => Some(&flake.exports),
            _ => None,
        })
        .flatten()
        .collect();
    for export in block_exports {
        match &export.target {
            ast::ExportTarget::Named { value, .. } => {
                flake_values.push(flake_elaborator.expression_of(value));
            }
            ast::ExportTarget::Packages { from, options } => {
                flake_values.push(flake_elaborator.expression_of(from));
                for option in options {
                    if let Some(value) = &option.value {
                        flake_values.push(flake_elaborator.expression_of(value));
                    }
                }
            }
            // A configuration export parses and is checked item by item; its lowering is
            // not written yet, and one generated without its modules would be worse than
            // a declaration the checker refuses.
            ast::ExportTarget::Configs { slot, entries } => {
                let _ = slot;
                for entry in entries {
                    // The arm's value is the constructor call, whose body holds `emit`,
                    // `args`, `overlays` and the rest: it is an expression and is checked
                    // as one, or a name inside it would reach the output unbound.
                    if let Some(value) = &entry.value {
                        flake_values.push(flake_elaborator.expression_of(value));
                    }
                    for item in &entry.items {
                        if let Some(value) = &item.value {
                            flake_values.push(flake_elaborator.expression_of(value));
                        }
                    }
                }
            }
        }
    }
    flake_elaborator
        .diagnostics
        .extend(flake_checks::check(file));
    let flake_diagnostics = std::mem::take(&mut flake_elaborator.diagnostics);
    // The outermost scope covers the file: a `let` at the top level is visible throughout it.
    environment.set_root_region(&file.span);
    let mut elaborator = elab::Elaborator::new(file, environment, world, lock);
    elaborator.bind_types(&world.types);
    let FileElaboration {
        items,
        mut diagnostics,
        contracts,
        resolutions,
        bindings,
        substitutions,
        value_imports,
    } = elaborator.elaborate_file();
    diagnostics.extend(flake_diagnostics);
    diagnostics.extend(interface_checks::check(file));
    let mut summary = summary_of(file);
    summary.effects = items
        .iter()
        .fold(nxl_core::EffectRow::empty(), |effects, item| match item {
            TopItem::Module(module) => effects.union(&module.effects),
            TopItem::Package(package) => effects.union(&package.effects),
            _ => effects,
        });
    summary.imports = file
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ast::ItemKind::Import(import) => Some(import.source.clone()),
            _ => None,
        })
        .collect();
    // The file's own value, generalized: what an `import` of this file reads. The type is
    // read as it stands, so a variable the file itself bound is the type it stands for.
    summary.value = items.iter().find_map(|item| match item {
        TopItem::Value(value) => Some(TypeScheme::generalize(&nxl_core::unify::substitute(
            &value.ty,
            &substitutions,
        ))),
        _ => None,
    });
    let _ = source;
    Elaborated {
        items,
        summary,
        diagnostics,
        contracts,
        resolutions,
        bindings,
        value_imports,
        flake_values,
    }
}

/// The interface of a file, worked out from its declarations alone. No expression is
/// elaborated, which is what makes it cheap enough to keep per file.
pub fn summary_of(file: &ast::File) -> Summary {
    let mut summary = Summary::default();
    for item in &file.items {
        match &item.kind {
            ast::ItemKind::Inputs(_) | ast::ItemKind::Export(_) => {}
            ast::ItemKind::Interface(interface) => {
                let mut shape = Interface::default();
                for member in &interface.members {
                    match member {
                        ast::InterfaceMember::Abstract { name, .. } => {
                            shape.abstract_members.push(name.clone());
                        }
                        ast::InterfaceMember::Operation { name, ty, .. } => {
                            shape.operations.insert(name.clone(), type_of(ty));
                        }
                    }
                }
                summary.interfaces.insert(interface.name.clone(), shape);
            }
            ast::ItemKind::Module(module) => {
                let (name, shape) = module_shape(module);
                match name {
                    Some(name) => {
                        summary.modules.insert(name, shape);
                    }
                    None => {
                        // A placed module contributes to the file's option row, under the
                        // path it places itself at.
                        let prefix = shape.placement.clone().unwrap_or_default();
                        for (path, option) in &shape.options {
                            let mut full = prefix.clone();
                            full.push(path.clone());
                            summary
                                .options
                                .fields
                                .insert(nxl_core::Label::new(full.join(".")), option.ty.clone());
                        }
                    }
                }
            }
            ast::ItemKind::Package(package) => {
                summary.packages.insert(
                    package.name.clone(),
                    PackageShape {
                        name: package.name.clone(),
                        generics: package.generics.iter().map(|g| g.name.clone()).collect(),
                        entries: package
                            .body
                            .iter()
                            .map(|item| match item {
                                ast::ModuleItem::Build(build) => build_label(build).to_string(),
                                _ => "item".to_string(),
                            })
                            .collect(),
                    },
                );
            }
            ast::ItemKind::Let(let_item) => {
                for name in names_of(&let_item.pattern) {
                    summary
                        .values
                        .insert(name, type_of_option(let_item.ty.as_ref()));
                }
            }
            ast::ItemKind::TypeAlias(alias) => {
                summary.values.insert(alias.name.clone(), Type::Any);
            }
            ast::ItemKind::Expr(_)
            | ast::ItemKind::Import(_)
            | ast::ItemKind::Flake(_)
            | ast::ItemKind::Error => {}
        }
    }
    summary
}

/// Whether a type names nothing this file left unresolved. A summary cannot expand a
/// `type` alias, so an option declared through one is read as `Named`; comparing a write
/// against that name would invent a mismatch, and the option stays gradual instead.
pub fn is_concrete(ty: &nxl_core::Type) -> bool {
    use nxl_core::Type::*;
    match ty {
        Named { .. } | Variable(_) => false,
        Optional(inner) | List(inner) | NonEmptyList(inner) | Unique(inner) => is_concrete(inner),
        OneOf(members) => members.iter().all(is_concrete),
        Dynamic(inner) | Static(inner) | Secret(inner) | Refined { base: inner, .. } => {
            is_concrete(inner)
        }
        Map { key, val } => is_concrete(key) && is_concrete(val),
        Either(left, right) => is_concrete(left) && is_concrete(right),
        Function { params, result, .. } => {
            params.iter().all(|(_, ty)| is_concrete(ty)) && is_concrete(result)
        }
        Record(row) => {
            row.fields.values().all(is_concrete) && row.rest.as_deref().is_none_or(is_concrete)
        }
        Variant(members) => members
            .iter()
            .all(|member| member.payload.as_ref().is_none_or(is_concrete)),
        Union { base, .. } => is_concrete(base),
        _ => true,
    }
}

/// The `where` condition each option of a placed module states, by its full path.
///
/// The option row says what a field's type is; a refinement is a predicate over the value,
/// so it travels beside the row rather than inside the type. A write at a group asks this
/// map for the fields it actually writes, one path at a time.
pub fn option_refinements(file: &ast::File) -> std::collections::BTreeMap<String, ast::Expr> {
    let mut refinements = std::collections::BTreeMap::new();
    for item in &file.items {
        let ast::ItemKind::Module(module) = &item.kind else {
            continue;
        };
        let ast::ModuleHeader::Placed { path, .. } = &module.header else {
            // A template's options arrive under the use site's path, which this file cannot
            // state; they stay outside the row, as they do for the option summary.
            continue;
        };
        let prefix: Vec<String> = path
            .as_ref()
            .map(|path| {
                path.iter()
                    .filter_map(|segment| match segment {
                        ast::Segment::Name(name) | ast::Segment::Quoted(name) => Some(name.clone()),
                        ast::Segment::Dynamic(_) => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        for item in &module.body {
            if let ast::ModuleItem::Options(block) = item {
                collect_refinements(&block.entries, &mut prefix.clone(), &mut refinements);
            }
        }
    }
    refinements
}

fn collect_refinements(
    entries: &[ast::OptionEntry],
    prefix: &mut Vec<String>,
    out: &mut std::collections::BTreeMap<String, ast::Expr>,
) {
    for entry in entries {
        match entry {
            ast::OptionEntry::Field(field) => {
                let mut path = prefix.clone();
                path.push(field.name.clone());
                if let ast::TypeKind::Refined { refinement, .. } = &field.ty.kind {
                    out.insert(path.join("."), (**refinement).clone());
                }
            }
            ast::OptionEntry::Group { path, entries, .. } => {
                let mut prefix = prefix.clone();
                for segment in path {
                    if let ast::Segment::Name(name) = segment {
                        prefix.push(name.clone());
                    }
                }
                collect_refinements(entries, &mut prefix, out);
            }
        }
    }
}

/// The record type an interface denotes: its operations as fields.
pub fn interface_record(interface: &Interface) -> Type {
    let mut row = nxl_core::Row::default();
    for (name, ty) in &interface.operations {
        row.fields
            .insert(nxl_core::Label::new(name.clone()), ty.clone());
    }
    Type::Record(row)
}

fn module_shape(module: &ast::ModuleDecl) -> (Option<String>, ModuleShape) {
    let mut shape = ModuleShape::default();
    let mut name = None;
    match &module.header {
        ast::ModuleHeader::Placed { params, path } => {
            shape.params = params.iter().flat_map(|p| names_of(&p.pattern)).collect();
            shape.placement = path.as_ref().map(|path| {
                path.iter()
                    .filter_map(|segment| match segment {
                        ast::Segment::Name(name) | ast::Segment::Quoted(name) => Some(name.clone()),
                        ast::Segment::Dynamic(_) => None,
                    })
                    .collect()
            });
        }
        ast::ModuleHeader::Template {
            name: declared,
            generics,
            params,
            implements,
        } => {
            name = Some(declared.clone());
            shape.generics = generics.iter().map(|g| g.name.clone()).collect();
            shape.params = params.iter().flat_map(|p| names_of(&p.pattern)).collect();
            shape.implements = implements
                .iter()
                .map(|ty| match &ty.kind {
                    ast::TypeKind::Named { name, .. } => name.clone(),
                    _ => String::new(),
                })
                .collect();
        }
    }
    for item in &module.body {
        if let ast::ModuleItem::Options(block) = item {
            collect_options(&block.entries, &mut Vec::new(), &mut shape);
        }
    }
    (name, shape)
}

fn collect_options(
    entries: &[ast::OptionEntry],
    prefix: &mut Vec<String>,
    shape: &mut ModuleShape,
) {
    for entry in entries {
        match entry {
            ast::OptionEntry::Field(field) => {
                let mut path = prefix.clone();
                path.push(field.name.clone());
                shape.options.insert(
                    path.join("."),
                    OptionShape {
                        ty: type_of(&field.ty),
                        has_default: field.default.is_some(),
                        required: field.default.is_none(),
                    },
                );
            }
            ast::OptionEntry::Group { path, entries, .. } => {
                let mut prefix = prefix.clone();
                for segment in path {
                    if let ast::Segment::Name(name) = segment {
                        prefix.push(name.clone());
                    }
                }
                collect_options(entries, &mut prefix, shape);
            }
        }
    }
}

fn names_of(pattern: &ast::Pattern) -> Vec<String> {
    match pattern {
        ast::Pattern::Ident { name, .. } => vec![name.clone()],
        ast::Pattern::Record { fields, .. } | ast::Pattern::List { fields, .. } => fields
            .iter()
            .filter_map(|field| field.name.clone())
            .collect(),
        ast::Pattern::Applied { payload, .. } => names_of(payload),
        ast::Pattern::Error { .. } => Vec::new(),
    }
}

fn type_of_option(ty: Option<&ast::Type>) -> Type {
    ty.map(type_of).unwrap_or(Type::Any)
}

fn build_label(build: &ast::BuildItem) -> &'static str {
    match build {
        ast::BuildItem::Section { section, .. } => section.name(),
        ast::BuildItem::Builder(_) => "builder",
        ast::BuildItem::Phase { .. } => "phase",
        ast::BuildItem::From { .. } => "from",
        ast::BuildItem::Run(_) => "run",
        ast::BuildItem::Order { .. } => "order",
        ast::BuildItem::Main(_) => "main",
    }
}

/// A span for a whole file, used when a diagnostic has no better position.
pub fn file_span(source: &Path) -> Span {
    Span::new(std::sync::Arc::new(source.to_path_buf()), 0, 0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_package_set_and_a_flake_hold_the_export() {
        let text = r#"
let MainEnv = env {
  base = inputs.nixpkgs
  config { allowUnfree = true }
  overlays = [ self.repoOverlay ]
}

flake {
  systems = [ "x86_64-linux" ]
  export packages from ./packages/** {
    env = MainEnv
    derive checks = true
  }
}
"#;
        let parsed = nxl_syntax::parse(text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let lowered = nxl_syntax::lower(
            parsed.syntax(),
            std::sync::Arc::new(std::path::PathBuf::from("flake.nxl")),
        );
        assert_eq!(lowered.file.items.len(), 2);
        assert!(matches!(
            lowered.file.items[0].kind,
            nxl_syntax::ast::ItemKind::Let(_)
        ));
        let nxl_syntax::ast::ItemKind::Flake(flake) = &lowered.file.items[1].kind else {
            panic!("the second item is the flake block");
        };
        assert_eq!(flake.exports.len(), 1, "the export sits in the block");
    }

    fn flake_diagnostics(text: &str) -> Vec<nxl_diagnostics::Diagnostic> {
        let parsed = nxl_syntax::parse(text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let lowered = nxl_syntax::lower(
            parsed.syntax(),
            std::sync::Arc::new(std::path::PathBuf::from("flake.nxl")),
        );
        let lock = nxl_lock::Lockfile::parse("version = 2\n").expect("an empty lock");
        let world = super::World::default();
        super::elaborate_flake(&lowered.file, &super::Summary::default(), &world, &lock)
            .expect("a flake declaration")
            .diagnostics
    }

    #[test]
    fn an_export_value_is_checked_against_the_binding_it_reads() {
        // `choice` is `Int`, and a description is text: the export is compared with the type
        // the binding produced rather than with `Any`.
        let diagnostics = flake_diagnostics(
            r#"
flake {
  let choice = 1
  description = choice
}
"#,
        );
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("expected Str, found Int")),
            "{diagnostics:#?}"
        );
    }

    #[test]
    fn a_flake_level_binding_performs_no_effect() {
        // A declaration describes the tree; a `let` of it is a value, so a write in one has
        // nowhere to go and `! Empty` is the row the binding has to keep.
        let diagnostics = flake_diagnostics(
            r#"
flake {
  let write = { emit environment.systemPackages = [ ] }
  description = "probe"
}
"#,
        );
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.rule == Some("E0447")),
            "{diagnostics:#?}"
        );
    }

    #[test]
    fn a_constructor_the_library_does_not_state_is_reported() {
        let parsed = nxl_syntax::parse(
            "flake {\n  export nixosConfigurations {\n    host1 = host(\"x86_64-linux\") { }\n  }\n}\n",
        );
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut lowered = nxl_syntax::lower(
            parsed.syntax(),
            std::sync::Arc::new(std::path::PathBuf::from("flake.nxl")),
        );
        // The parser builds a constructor call only for the names the library states, so the
        // name is rewritten here to be one the compiler has to report.
        let nxl_syntax::ast::ItemKind::Flake(flake) = &mut lowered.file.items[0].kind else {
            panic!("a flake block")
        };
        let nxl_syntax::ast::ExportTarget::Configs { entries, .. } = &mut flake.exports[0].target
        else {
            panic!("a configuration export")
        };
        let value = entries[0].value.as_mut().expect("a constructor call");
        let nxl_syntax::ast::ExprKind::Host(host) = &mut value.kind else {
            panic!("a constructor call")
        };
        host.constructor = "mkHost".into();
        let lock = nxl_lock::Lockfile::parse("version = 2\n").expect("an empty lock");
        let world = super::World::default();
        let diagnostics =
            super::elaborate_flake(&lowered.file, &super::Summary::default(), &world, &lock)
                .expect("a flake declaration")
                .diagnostics;
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.rule == Some("E0506")),
            "{diagnostics:#?}"
        );
    }

    #[test]
    fn a_package_set_written_in_the_export_is_read_by_name() {
        let diagnostics = flake_diagnostics(
            r#"
flake {
  systems = [ "x86_64-linux" ]
  export packages from ./packages/** {
    env = env { base = inputs.nixpkgs; overlays = [ ]; }
  }
}
"#,
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn a_package_set_a_call_builds_is_not_read_by_the_packages_export() {
        // `prev` is cut at the anchor, so the chain has to be written out: a set computed by
        // a function is a value everywhere else, but not here.
        let diagnostics = flake_diagnostics(
            r#"
let mkEnv = variant => env { base = inputs.nixpkgs; overlays = [ self.repoOverlay ]; }

flake {
  systems = [ "x86_64-linux" ]
  export packages from ./packages/** {
    env = mkEnv("main")
  }
}
"#,
        );
        assert_eq!(
            diagnostics.first().and_then(|diagnostic| diagnostic.rule),
            Some("E0425"),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn the_packages_export_needs_a_package_set() {
        let diagnostics = flake_diagnostics(
            r#"
flake {
  systems = [ "x86_64-linux" ]
  export packages from ./packages/** {
    derive checks = true
  }
}
"#,
        );
        assert_eq!(
            diagnostics.first().and_then(|diagnostic| diagnostic.rule),
            Some("E0424"),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn an_export_at_the_top_of_the_file_is_a_mistake() {
        let text = r#"
export packages from ./packages/** {
  env = MainEnv
}
"#;
        let parsed = nxl_syntax::parse(text);
        assert_eq!(
            parsed.errors.first().map(|error| error.message.as_str()),
            Some("an `export` belongs inside the `flake { … }` block")
        );
    }

    #[test]
    fn the_flake_carries_the_package_sets_and_the_export() {
        let text = r#"
let MainEnv = env {
  base = inputs.nixpkgs
  config { allowUnfree = true }
  overlays = [ self.repoOverlay ]
}

flake {
  description = "test"
  systems = [ "x86_64-linux" ]
  outputs = inputs => { }
  export packages from ./packages/** {
    env = MainEnv
    derive checks = true
  }
}
"#;
        let parsed = nxl_syntax::parse(text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let lowered = nxl_syntax::lower(
            parsed.syntax(),
            std::sync::Arc::new(std::path::PathBuf::from("flake.nxl")),
        );
        let lock = nxl_lock::Lockfile::parse("version = 2\n").expect("an empty lock");
        let world = super::World::default();
        let flake =
            super::elaborate_flake(&lowered.file, &super::Summary::default(), &world, &lock)
                .expect("a flake declaration");
        assert_eq!(flake.environments.len(), 1);
        assert!(flake.packages.is_some(), "the export");
        assert!(flake.systems.is_some(), "the systems");
    }

    /// A record written at a group meets the options declared below it, field by field: the
    /// type is the declared option's, and a literal is judged by its refinement where the
    /// declaration wrote one. The write used to be typed as an open record and pass.
    #[test]
    fn a_record_written_at_an_option_group_is_checked_field_by_field() {
        let lower = |text: &str, path: &str| {
            let parsed = nxl_syntax::parse(text);
            assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
            nxl_syntax::lower(
                parsed.syntax(),
                std::sync::Arc::new(std::path::PathBuf::from(path)),
            )
            .file
        };
        let declared = lower(
            "module(config, lib, ...) services.demo {\n  options {\n    enable: Bool = false\n    port: Port where 1024..65535 = 8080\n  }\n}\n",
            "a.nxl",
        );
        let written = lower(
            "module(config, lib, ...) other {\n  emit services.demo = { enable = \"x\", port = 70000 }\n}\n",
            "b.nxl",
        );
        let imports = super::summary_of(&declared);
        let mut world = super::World::default();
        world.option_refinements = super::option_refinements(&declared);
        let lock = nxl_lock::Lockfile::parse("version = 2\n").expect("an empty lock");
        let elaborated = super::elaborate_with(
            &written,
            std::path::Path::new("b.nxl"),
            &imports,
            &world,
            &lock,
            nxl_std::default_context(),
        );
        let errors: Vec<_> = elaborated
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .collect();
        assert!(
            errors
                .iter()
                .any(|diagnostic| diagnostic.code == nxl_diagnostics::Code::Type),
            "{errors:#?}"
        );
        assert!(
            errors
                .iter()
                .any(|diagnostic| diagnostic.rule == Some("E32")),
            "{errors:#?}"
        );
    }
}
