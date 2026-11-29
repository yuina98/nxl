//! What the elaborator can see beyond one file: the templates and interfaces of the files it
//! imports.
//!
//! A `use` needs the template's body, not only its summary, so the loader hands back the
//! lowered tree of an imported file. The world keys everything by the name the file sees:
//! `import "./units.nxl"` puts `F2` and `ServiceHost` in scope, and `import "./units.nxl" as
//! U` puts them at `U.F2` and `U.ServiceHost`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_core::path::normalize;
use nxl_core::{Effect, EffectRow, Row, Type};
use nxl_syntax::ast;

use crate::core::ModuleId;
use crate::summary::{Interface, TypeScheme};

/// A file's text is not needed here: the loader is asked for an already lowered tree.
pub trait Loader {
    fn load(&self, path: &Path) -> Option<Arc<ast::File>>;

    /// Whether a file is there, for the probes that decide what a written path names. A loader
    /// that holds unsaved text answers from that, and one that reads the disk from the disk:
    /// a file mid-edit is a file, even while it does not parse.
    fn exists(&self, path: &Path) -> bool {
        self.load(path).is_some()
    }
}

/// A loader for tests and for the single-file case.
pub struct NoFiles;

impl Loader for NoFiles {
    fn load(&self, _path: &Path) -> Option<Arc<ast::File>> {
        None
    }
}

/// In-memory files, keyed by their path as written in an import.
pub struct MemoryFiles {
    files: BTreeMap<PathBuf, Arc<ast::File>>,
}

impl MemoryFiles {
    pub fn new() -> MemoryFiles {
        MemoryFiles {
            files: BTreeMap::new(),
        }
    }

    pub fn with(mut self, path: impl Into<PathBuf>, file: ast::File) -> MemoryFiles {
        self.files.insert(path.into(), Arc::new(file));
        self
    }
}

impl Default for MemoryFiles {
    fn default() -> MemoryFiles {
        MemoryFiles::new()
    }
}

impl Loader for MemoryFiles {
    fn load(&self, path: &Path) -> Option<Arc<ast::File>> {
        self.files.get(path).cloned()
    }

    fn exists(&self, path: &Path) -> bool {
        self.files.contains_key(path)
    }
}

/// An adapter: a `let Name: Interface = { … }` whose fields implement an interface. The
/// operations are kept as syntax, because calling one is inlined at the call site rather than
/// evaluated.
#[derive(Clone)]
pub struct Adapter {
    pub fields: BTreeMap<String, ast::Expr>,
    /// The concrete types the implementation chose for the interface's abstract members:
    /// `type Unit = { exec: Str }`.
    pub types: BTreeMap<String, ast::Type>,
    /// The interface the record was annotated with, whose operation signatures the inliner
    /// reads to check a call's arguments.
    pub interface: String,
    /// Those signatures, so the inliner does not have to look the interface up again.
    pub signatures: BTreeMap<String, Type>,
    pub file: Arc<ast::File>,
    pub source: PathBuf,
}

#[derive(Clone)]
pub struct Template {
    pub decl: ast::ModuleDecl,
    pub file: Arc<ast::File>,
    pub source: PathBuf,
}

impl Template {
    /// The entry a dotted option path names, if this template declares it. A group's path
    /// extends the prefix its entries are keyed by, so the walk is over the same tree the
    /// instantiation later reads.
    pub fn find_option(&self, path: &str) -> Option<&ast::OptionField> {
        fn walk<'a>(
            entries: &'a [ast::OptionEntry],
            prefix: &mut Vec<String>,
            path: &str,
        ) -> Option<&'a ast::OptionField> {
            for entry in entries {
                match entry {
                    ast::OptionEntry::Field(field) => {
                        let mut full = prefix.clone();
                        full.push(field.name.clone());
                        if full.join(".") == path {
                            return Some(field);
                        }
                    }
                    ast::OptionEntry::Group {
                        path: group,
                        entries,
                        ..
                    } => {
                        let mut nested = prefix.clone();
                        for segment in group {
                            if let ast::Segment::Name(name) = segment {
                                nested.push(name.clone());
                            }
                        }
                        if let Some(found) = walk(entries, &mut nested, path) {
                            return Some(found);
                        }
                    }
                }
            }
            None
        }
        self.decl.body.iter().find_map(|item| match item {
            ast::ModuleItem::Options(block) => walk(&block.entries, &mut Vec::new(), path),
            _ => None,
        })
    }
}

/// What a written path turned out to name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedTarget {
    /// A module the compiler builds: `.nxl`, or a directory whose `default` is one.
    Module { file: PathBuf, id: ModuleId },
    /// A `.nix` file read as it stands.
    NixFile(PathBuf),
    /// Anything else: a configuration file, a patch directory, a fixture.
    Asset(PathBuf),
}

/// The module files the compilation can see, with the id each is keyed by.
///
/// A reference is a module because the tree holds it, not because of how it is spelled, so the
/// question is answered against this table and not against the disk: `./patches` is an asset
/// because no `patches/default.nxl` was walked, and `./services` is a module because one was.
#[derive(Clone, Debug, Default)]
pub struct ModuleTable {
    files: BTreeMap<PathBuf, ModuleId>,
}

impl ModuleTable {
    pub fn new() -> ModuleTable {
        ModuleTable::default()
    }

    /// Registers a file the compiler walked, which is what makes it a module. The path is
    /// held lexically, which is how a written reference is compared with it.
    pub fn register(&mut self, file: impl Into<PathBuf>) -> &mut ModuleTable {
        let file = normalize(&file.into());
        self.files.insert(file.clone(), ModuleId::of(&file));
        self
    }

    pub fn register_all<I>(&mut self, files: I) -> &mut ModuleTable
    where
        I: IntoIterator,
        I::Item: Into<PathBuf>,
    {
        for file in files {
            self.register(file);
        }
        self
    }

    pub fn id_of(&self, file: &Path) -> Option<&ModuleId> {
        self.files.get(file)
    }

    /// Every id the table holds, in order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.files.values().map(ModuleId::as_str)
    }

    /// What a path written in `from` names.
    ///
    /// `in_module_list` says the literal sits where a module is expected — an `imports` entry
    /// or a `mount` — which is the one place a directory or a `.nix` names a module. Elsewhere
    /// a `.nix` is a file to read and a directory is a source tree, so `src = ./.` in a package
    /// is a path even though that directory holds a `default.nxl`.
    pub fn classify(&self, from: &Path, written: &str, in_module_list: bool) -> ResolvedTarget {
        // `@std/x` is a file of the library the compiler carries: it is a module wherever it
        // is written, because the bundle holds it and there is no directory to read it from.
        if let Some(path) = nxl_std::path_of(written) {
            // The id the bundle keys the file by: its path without the extension.
            let id = path.trim_end_matches(".nxl").to_string();
            return ResolvedTarget::Module {
                file: std::path::PathBuf::from(&path),
                id: crate::core::ModuleId(id),
            };
        }
        let resolved = normalize(&import_path(from, written));
        // A `.nxl` spelled out is a module wherever it is written.
        let spelled = written.ends_with(".nxl");
        if let Some(id) = self.files.get(&resolved)
            && (spelled || in_module_list)
        {
            return ResolvedTarget::Module {
                file: resolved,
                id: id.clone(),
            };
        }
        if in_module_list {
            if resolved.extension().is_none() {
                let default = resolved.join("default.nxl");
                if let Some(id) = self.files.get(&default) {
                    return ResolvedTarget::Module {
                        file: default,
                        id: id.clone(),
                    };
                }
            }
            if resolved
                .extension()
                .is_some_and(|extension| extension == "nix")
            {
                let source = resolved.with_extension("nxl");
                if let Some(id) = self.files.get(&source) {
                    return ResolvedTarget::Module {
                        file: source,
                        id: id.clone(),
                    };
                }
            }
        }
        if resolved
            .extension()
            .is_some_and(|extension| extension == "nix")
        {
            return ResolvedTarget::NixFile(resolved);
        }
        ResolvedTarget::Asset(resolved)
    }
}

/// What a written path names, asked of a probe for the files that are not modules.
///
/// A module reference is answered by [`ModuleTable::classify`]; this is the other half — a
/// path a caller reads, which may name a file, a `.nix` beside a compiled `.nxl`, or a
/// directory whose `default` holds the module. The probe is the caller's: the driver asks the
/// disk, an editor asks its buffers first.
pub fn locate(from: &Path, written: &str, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let resolved = normalize(&import_path(from, written));
    if resolved.is_dir() || exists(&resolved) {
        if resolved.is_dir() {
            for name in ["default.nxl", "default.nix"] {
                let default = resolved.join(name);
                if exists(&default) {
                    return Some(default);
                }
            }
        }
        return Some(resolved);
    }
    // A module is written in either language: `./x.nix` names the compiled file, `./x.nxl`
    // the source, and a caller that has one has the other.
    for extension in ["nix", "nxl"] {
        let sibling = resolved.with_extension(extension);
        if sibling != resolved && exists(&sibling) {
            return Some(sibling);
        }
    }
    None
}

/// A value a file holds without running anything: what a value file made of literals means,
/// so a `for` over an imported list unrolls instead of reading it when Nix evaluates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StaticValue {
    Bool(bool),
    Int(i64),
    Str(String),
    List(Vec<StaticValue>),
}

impl StaticValue {
    /// The expression the value stands for, typed the way a literal would be.
    pub fn to_expr(&self, span: &nxl_diagnostics::Span) -> crate::core::TypedExpr {
        use crate::core::{ExprKind, Part, TypedExpr};
        use nxl_core::Type;
        let typed = |ty: Type, kind: ExprKind| TypedExpr {
            ty,
            kind,
            effects: nxl_core::EffectRow::empty(),
            span: span.clone(),
        };
        match self {
            StaticValue::Bool(value) => typed(Type::Bool, ExprKind::Bool(*value)),
            StaticValue::Int(value) => typed(Type::Int, ExprKind::Int(*value)),
            StaticValue::Str(value) => typed(
                Type::Str,
                ExprKind::Str(vec![Part {
                    text: Some(value.clone()),
                    value: None,
                }]),
            ),
            StaticValue::List(items) => {
                let typed_items: Vec<TypedExpr> =
                    items.iter().map(|item| item.to_expr(span)).collect();
                let element = typed_items
                    .first()
                    .map(|item| item.ty.clone())
                    .unwrap_or(Type::Any);
                typed(Type::List(Box::new(element)), ExprKind::List(typed_items))
            }
        }
    }
}

/// Templates and interfaces visible from one file.
#[derive(Default)]
pub struct World {
    pub templates: BTreeMap<String, Template>,
    pub interfaces: BTreeMap<String, Interface>,
    /// Adapter records by name, which is how a generic argument names one.
    pub adapters: BTreeMap<String, Adapter>,
    /// The module a `use <path>` names, by the path as the use site wrote it. A file that
    /// declares one module is used by its path; one that declares several is ambiguous, and
    /// the list is what the diagnostic shows.
    pub used_paths: BTreeMap<String, Vec<String>>,
    /// `type HostConfig = { … }`, in the order the files declare them, so a type naming
    /// another one declared earlier resolves. A file reads a type only by importing the file
    /// that declares it.
    pub types: Vec<(String, ast::Type)>,
    /// The modules this compilation can see: what an `imports` entry or a module list refers
    /// to is decided against it, so a reference is typed where it is written.
    pub modules: Arc<ModuleTable>,
    /// The value of every file that is only literals, by the path an import writes. A read of
    /// one is the value itself, so a `for` over it unrolls.
    pub statics: BTreeMap<std::path::PathBuf, StaticValue>,
    /// The value type of the files the compiler has checked, by the path an import writes. A
    /// scheme states what the exporter's own variables are, so a read of one instantiates it
    /// in this file rather than sharing the exporter's variables.
    pub values: BTreeMap<std::path::PathBuf, TypeScheme>,
    /// Every option the files this compilation read declare, by its full path. A write or a
    /// read of `config.<path>` is checked against what the declaring file wrote.
    pub options: nxl_core::Row,
    /// The `where` condition each declared option states, by its full path. A group write
    /// judges a literal field against it, the way a literal default is judged.
    pub option_refinements: BTreeMap<String, ast::Expr>,
}

impl World {
    /// Collects the templates and interfaces of `file` and, through the loader, of everything
    /// it imports. An import cycle stops at the file already visited.
    pub fn build(file: Arc<ast::File>, source: &Path, loader: &dyn Loader) -> World {
        World::build_in(file, source, loader, ModuleTable::new())
    }

    /// The same, in a compilation that already walked a file set: the entry is registered on
    /// top of what the caller knows, and so is every module the traversal reaches.
    pub fn build_in(
        file: Arc<ast::File>,
        source: &Path,
        loader: &dyn Loader,
        modules: ModuleTable,
    ) -> World {
        let mut world = World {
            modules: Arc::new(modules),
            ..World::default()
        };
        world.modules_mut().register(source);
        let mut visited = Vec::new();
        world.collect(file, source, None, loader, &mut visited);
        world
    }

    fn modules_mut(&mut self) -> &mut ModuleTable {
        Arc::make_mut(&mut self.modules)
    }

    /// What a path written in `from` names, which is what makes a module reference a typed
    /// node rather than a string a later pass matches.
    pub fn classify(&self, from: &Path, written: &str, in_module_list: bool) -> ResolvedTarget {
        self.modules.classify(from, written, in_module_list)
    }

    /// The ids of every module this compilation can see.
    pub fn module_ids(&self) -> Vec<String> {
        self.modules.ids().map(str::to_string).collect()
    }

    fn collect(
        &mut self,
        file: Arc<ast::File>,
        source: &Path,
        prefix: Option<String>,
        loader: &dyn Loader,
        visited: &mut Vec<PathBuf>,
    ) {
        if visited.iter().any(|seen| seen == source) {
            return;
        }
        visited.push(source.to_path_buf());
        let qualify = |name: &str| match &prefix {
            Some(prefix) => format!("{prefix}.{name}"),
            None => name.to_string(),
        };
        // `use ./cargo.nxl { … }`: the file a use names is collected here, so its module is
        // in the world under the path the use site wrote. Nothing is registered globally: a
        // template is reachable only through a `use` that names it.
        let mut uses: Vec<&ast::UseItem> = Vec::new();
        for item in &file.items {
            let body = match &item.kind {
                ast::ItemKind::Module(module) => Some(&module.body),
                ast::ItemKind::Package(package) => Some(&package.body),
                _ => None,
            };
            if let Some(body) = body {
                collect_uses(body, &mut uses);
            }
        }
        for use_item in uses {
            let Some(path) = &use_item.source else {
                continue;
            };
            if self.used_paths.contains_key(&path.raw) {
                continue;
            }
            let target = import_path(source, &path.raw);
            let Some(imported) = loader.load(&target) else {
                continue;
            };
            // The load is asked by the spelling the use site wrote, which is how an in-memory
            // file is keyed; the table holds the path lexically, which is how a reference is
            // compared.
            self.modules_mut().register(normalize(&target));
            let declared: Vec<String> = imported
                .items
                .iter()
                .filter_map(|item| match &item.kind {
                    ast::ItemKind::Module(module) => match &module.header {
                        ast::ModuleHeader::Template { name, .. } => Some(name.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            let mut visited = Vec::new();
            self.collect(imported, &target, None, loader, &mut visited);
            self.used_paths.insert(path.raw.clone(), declared);
        }
        for item in &file.items {
            match &item.kind {
                ast::ItemKind::Module(module) => {
                    if let ast::ModuleHeader::Template { name, .. } = &module.header {
                        self.templates.insert(
                            qualify(name),
                            Template {
                                decl: module.clone(),
                                file: file.clone(),
                                source: source.to_path_buf(),
                            },
                        );
                    }
                }
                ast::ItemKind::Let(let_item) => {
                    // `let HomeHost: ServiceHost = { … }`: an adapter, which a `use` names
                    // in its generic list.
                    if let (
                        ast::Pattern::Ident { name, .. },
                        Some(declared),
                        ast::ExprKind::Record(record),
                    ) = (&let_item.pattern, &let_item.ty, &let_item.value.kind)
                        && let ast::TypeKind::Named {
                            name: interface, ..
                        } = &declared.kind
                    {
                        let mut fields = BTreeMap::new();
                        let mut types = BTreeMap::new();
                        for entry in &record.entries {
                            match (&entry.key, &entry.value) {
                                (ast::RecordKey::Path(path), ast::RecordValue::Expr(value)) => {
                                    if let [ast::Segment::Name(field)] = path.as_slice() {
                                        fields.insert(field.clone(), value.clone());
                                    }
                                }
                                (ast::RecordKey::Type(type_name), ast::RecordValue::Type(ty)) => {
                                    types.insert(type_name.clone(), ty.clone());
                                }
                                _ => {}
                            }
                        }
                        self.adapters.insert(
                            qualify(name),
                            Adapter {
                                fields,
                                types,
                                interface: interface.clone(),
                                signatures: self
                                    .interfaces
                                    .get(interface)
                                    .map(|shape| shape.operations.clone())
                                    .unwrap_or_default(),
                                file: file.clone(),
                                source: source.to_path_buf(),
                            },
                        );
                    }
                }
                ast::ItemKind::TypeAlias(alias) => {
                    self.types.push((qualify(&alias.name), alias.ty.clone()));
                }
                ast::ItemKind::Interface(interface) => {
                    let mut shape = Interface::default();
                    for member in &interface.members {
                        match member {
                            ast::InterfaceMember::Abstract { name, .. } => {
                                shape.abstract_members.push(name.clone());
                            }
                            ast::InterfaceMember::Operation { name, ty, .. } => {
                                shape.operations.insert(name.clone(), crate::type_of(ty));
                            }
                        }
                    }
                    self.interfaces.insert(qualify(&interface.name), shape);
                }
                ast::ItemKind::Import(import) => {
                    let target = import_path(source, &import.source);
                    if let Some(imported) = loader.load(&target) {
                        self.modules_mut().register(normalize(&target));
                        // `as X` makes the imported names reachable under `X`; a bare import
                        // puts them in scope directly.
                        let alias = import.alias.clone();
                        self.collect(imported, &target, alias, loader, visited);
                    }
                }
                _ => {}
            }
        }
        // The options this file declares join the world's: a write in another file is
        // checked against the type written here. An option typed through an alias is left
        // out, because a summary cannot expand the name it stands for.
        for (label, ty) in crate::summary_of(&file).options.fields {
            if crate::is_concrete(&ty) {
                self.options.fields.insert(label, ty);
            }
        }
        self.option_refinements
            .extend(crate::option_refinements(&file));
    }

    /// Adds the templates and interfaces of every `.nxl` file in a directory, unqualified.
    /// This is how the packaging standard library reaches a package: its mixins are ordinary
    /// modules, and the engine hands the directory in instead of keeping a hidden registry.
    pub fn extend_from_dir(&mut self, directory: &Path, loader: &dyn Loader) {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "nxl"))
            .collect();
        paths.sort();
        for path in paths {
            if let Some(file) = loader.load(&path) {
                let mut visited = Vec::new();
                self.collect(file, &path, None, loader, &mut visited);
            }
        }
    }

    pub fn template(&self, name: &str) -> Option<&Template> {
        self.templates.get(name)
    }

    pub fn interface(&self, name: &str) -> Option<&Interface> {
        self.interfaces.get(name)
    }
}

/// The path an import names, read relative to the importing file — or, when it starts with
/// `@/`, relative to the workspace root, which is the directory the compiler was run in;
/// `@std/`, the standard library the compiler carries.
pub fn import_path(from: &Path, written: &str) -> PathBuf {
    if let Some(rest) = written.strip_prefix("@/") {
        return PathBuf::from(rest);
    }
    if nxl_std::is_std(Path::new(written))
        && let Some(path) = nxl_std::path_of(written)
    {
        return PathBuf::from(path);
    }
    let written = PathBuf::from(written);
    if written.is_absolute() {
        return written;
    }
    match from.parent() {
        Some(directory) => directory.join(written),
        None => written,
    }
}

/// The key a path is kept under, so one file written `./x` and `x` is one key.
pub fn import_key(path: &std::path::Path) -> std::path::PathBuf {
    let mut key = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                key.pop();
            }
            other => key.push(other.as_os_str()),
        }
    }
    key
}

/// The effects a template's body performs, which decide where it may be used.
pub fn template_effects(template: &Template) -> EffectRow {
    let mut effects = EffectRow::default();
    for item in &template.decl.body {
        match item {
            ast::ModuleItem::Emit(emit) => {
                effects = effects.union(&emit_effect(emit));
            }
            ast::ModuleItem::Use(_) | ast::ModuleItem::Imports { .. } => {
                effects = effects.union(&EffectRow::of([Effect::Config]));
            }
            ast::ModuleItem::Build(_) => {
                effects = effects.union(&EffectRow::of([Effect::Build]));
            }
            ast::ModuleItem::Expr(expr) => {
                effects = effects.union(&expression_effects(expr));
            }
            _ => {}
        }
    }
    effects
}

/// Which handler an emit belongs to: `build.*` is the builder's attribute set, everything
/// else is the configuration tree.
fn emit_effect(emit: &ast::EmitItem) -> EffectRow {
    let first = match &emit.target.kind {
        ast::ExprKind::Name(name) => Some(name.as_str()),
        ast::ExprKind::Field { .. } => {
            let mut segments = Vec::new();
            let mut current = &emit.target.kind;
            loop {
                match current {
                    ast::ExprKind::Field { base, .. } => current = &base.kind,
                    ast::ExprKind::Name(name) => {
                        segments.push(name.as_str());
                        break;
                    }
                    _ => break,
                }
            }
            segments.pop()
        }
        _ => None,
    };
    // A package handles `Build`, and the writes it accepts are the ones the sections name:
    // `emit deps.tool = …` is the statement `deps { tool = … }` makes. Everything else is
    // a write into the configuration tree.
    match first {
        Some("build" | "deps" | "meta" | "passthru" | "tests" | "args") => {
            EffectRow::of([Effect::Build])
        }
        _ => EffectRow::of([Effect::Config]),
    }
}

fn block_effects(expr: &ast::Expr) -> EffectRow {
    let mut effects = EffectRow::default();
    if let ast::ExprKind::Block(block) = &expr.kind {
        for item in &block.items {
            match item {
                ast::ModuleItem::Emit(_) | ast::ModuleItem::Use(_) => {
                    effects = effects.union(&EffectRow::of([Effect::Config]));
                }
                ast::ModuleItem::Build(_) => {
                    effects = effects.union(&EffectRow::of([Effect::Build]));
                }
                _ => {}
            }
        }
        if let Some(tail) = &block.tail {
            effects = effects.union(&expression_effects(tail));
        }
    }
    effects
}

fn expression_effects(expr: &ast::Expr) -> EffectRow {
    match &expr.kind {
        ast::ExprKind::Block(_) => block_effects(expr),
        ast::ExprKind::If(branch) => block_effects(&branch.then_branch).union(
            &branch
                .else_branch
                .as_ref()
                .map(|other| block_effects(other))
                .unwrap_or_default(),
        ),
        _ => EffectRow::default(),
    }
}

/// The options a template declares, as a row keyed by their path inside the template.
pub fn template_options(template: &Template) -> Row {
    let mut row = Row::default();
    collect_options(&template.decl.body, &mut Vec::new(), &mut row);
    row
}

fn collect_options(items: &[ast::ModuleItem], prefix: &mut Vec<String>, row: &mut Row) {
    for item in items {
        let ast::ModuleItem::Options(block) = item else {
            continue;
        };
        collect_block(&block.entries, prefix, row);
    }
}

fn collect_block(entries: &[ast::OptionEntry], prefix: &mut Vec<String>, row: &mut Row) {
    for entry in entries {
        match entry {
            ast::OptionEntry::Field(field) => {
                let mut path = prefix.clone();
                path.push(field.name.clone());
                row.fields.insert(
                    nxl_core::Label::new(path.join(".")),
                    crate::type_of(&field.ty),
                );
            }
            ast::OptionEntry::Group { path, entries, .. } => {
                let mut prefix = prefix.clone();
                for segment in path {
                    if let ast::Segment::Name(name) = segment {
                        prefix.push(name.clone());
                    }
                }
                collect_block(entries, &mut prefix, row);
            }
        }
    }
}

/// Whether every member of `interface` is provided by `record`, which is what an annotated
/// adapter promises.
pub fn satisfies(
    interface: &Interface,
    provided_operations: &BTreeMap<String, Type>,
    provided_types: &[String],
) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, expected) in &interface.operations {
        match provided_operations.get(name) {
            None => problems.push(format!("`{name}` is missing")),
            Some(found) => {
                if nxl_core::unify::unify(expected, found).is_err() {
                    problems.push(format!("`{name}` has type {found}, not {expected}"));
                }
            }
        }
    }
    for name in &interface.abstract_members {
        if !provided_types.contains(name) {
            problems.push(format!("the type member `{name}` is missing"));
        }
    }
    // A member the interface does not declare is a member nothing reads: it is a mistake in
    // the adapter rather than an extension of the interface.
    for name in provided_operations.keys() {
        if !interface.operations.contains_key(name) {
            problems.push(format!("`{name}` is not declared by the interface"));
        }
    }
    problems
}

/// Every `use` a body holds, at any depth a nested block allows.
fn collect_uses<'a>(body: &'a [ast::ModuleItem], out: &mut Vec<&'a ast::UseItem>) {
    for item in body {
        match item {
            ast::ModuleItem::Use(use_item) => out.push(use_item),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(files: &[&str]) -> ModuleTable {
        let mut table = ModuleTable::new();
        table.register_all(files.iter().map(PathBuf::from));
        table
    }

    #[test]
    fn a_walked_file_is_a_module_and_its_id_is_its_path() {
        let table = table(&["home/profiles/base.nxl"]);
        assert_eq!(
            table.classify(
                Path::new("modules/default.nxl"),
                "@/home/profiles/base.nxl",
                false,
            ),
            ResolvedTarget::Module {
                file: PathBuf::from("home/profiles/base.nxl"),
                id: ModuleId("home/profiles/base".into()),
            }
        );
    }

    #[test]
    fn a_directory_is_a_module_when_its_default_was_walked() {
        let table = table(&["dir/services/default.nxl"]);
        assert_eq!(
            table.classify(Path::new("flake.nxl"), "@/dir/services", true),
            ResolvedTarget::Module {
                file: PathBuf::from("dir/services/default.nxl"),
                id: ModuleId("dir/services/default".into()),
            }
        );
        // No `default.nxl` was walked there, so the path names a directory of files.
        assert_eq!(
            table.classify(Path::new("flake.nxl"), "@/packages", true),
            ResolvedTarget::Asset(PathBuf::from("packages"))
        );
    }

    #[test]
    fn a_nix_file_is_a_module_when_its_source_was_walked() {
        let table = table(&["dir/system/upgrade.nxl"]);
        assert_eq!(
            table.classify(Path::new("dir/default.nxl"), "./system/upgrade.nix", true),
            ResolvedTarget::Module {
                file: PathBuf::from("dir/system/upgrade.nxl"),
                id: ModuleId("dir/system/upgrade".into()),
            }
        );
        assert_eq!(
            table.classify(Path::new("dir/default.nxl"), "./system/other.nix", true),
            ResolvedTarget::NixFile(PathBuf::from("dir/system/other.nix"))
        );
    }

    #[test]
    fn an_asset_stays_a_path_and_a_sibling_is_read_from_the_writing_file() {
        let table = table(&["packages/x/default.nxl", "packages/x/helper.nxl"]);
        assert_eq!(
            table.classify(
                Path::new("packages/x/default.nxl"),
                "./patches/one.patch",
                false
            ),
            ResolvedTarget::Asset(PathBuf::from("packages/x/patches/one.patch"))
        );
        assert_eq!(
            table.classify(Path::new("packages/x/default.nxl"), "./helper.nxl", false),
            ResolvedTarget::Module {
                file: PathBuf::from("packages/x/helper.nxl"),
                id: ModuleId("packages/x/helper".into()),
            }
        );
    }

    #[test]
    fn the_world_registers_what_it_walks() {
        let path = PathBuf::from("entry.nxl");
        let text = "import \"./used.nxl\"\nexport let x = 1\n";
        let parsed = nxl_syntax::parse(text);
        let used = {
            let parsed = nxl_syntax::parse("export let y = 2\n");
            nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("./used.nxl"))).file
        };
        let entry = nxl_syntax::lower(parsed.syntax(), Arc::new(path.clone())).file;
        let loader = MemoryFiles::new().with("./used.nxl", used);
        let world = World::build_in(
            Arc::new(entry),
            &path,
            &loader,
            table(&["entry.nxl", "other.nxl"]),
        );
        assert_eq!(world.module_ids(), vec!["entry", "other", "used"]);
    }
}
