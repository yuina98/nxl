//! Walking a path and compiling what it holds, for every command that needs it.
//!
//! The driver holds the one implementation of "parse, lower, elaborate, report": a command
//! decides what to do with the result, not how to obtain it.

pub mod bundle;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ignore::WalkBuilder;
use nxl_core::unit::Segment;
use nxl_diagnostics::Diagnostic;
use nxl_elab::core::{ExprKind, TypedExpr};
use nxl_elab::{CoreModule, Statement, Summary, TopItem, World};
use nxl_normal::rebase::OutputTarget;
use nxl_syntax::{ast, lower_with, parse};

/// A `.nxl` file that has been parsed, lowered and elaborated.
#[derive(Clone)]
pub struct Compiled {
    pub source: PathBuf,
    pub file: Arc<ast::File>,
    pub items: Vec<TopItem>,
    pub diagnostics: Vec<Diagnostic>,
    pub contracts: usize,
    /// How the file names itself in a generated module's `_file`: the path relative to the
    /// tree the compile was run from, so two ways of naming one file write one product.
    pub display_path: String,
    /// The names the slot this file is mounted in binds, or the default context when no mount
    /// names it. Lowering reads it to decide which names the generated function takes.
    pub context: Vec<String>,
    /// Every name the file declares, with the region it is visible in: a completion reads the
    /// regions, a definition the spans.
    pub bindings: Vec<nxl_elab::ScopedBinding>,
    /// Every read of a local name, the declaration it resolved to, and what kind of binding
    /// that is — which is what a definition, reference or rename request answers with.
    pub resolutions: Vec<(
        nxl_diagnostics::Span,
        nxl_diagnostics::Span,
        nxl_elab::BindingKind,
    )>,
    /// The type of the file's own value, generalized, so another file that imports it reads
    /// a type rather than `Any`. `None` when the file has no value to read.
    pub value_scheme: Option<nxl_elab::TypeScheme>,
    /// The `.nxl` files this one imports for their value whose type was not known while it
    /// was checked, keyed the way `Declared::values` keys a scheme.
    pub value_imports: Vec<PathBuf>,
    /// The expressions a flake declaration's exports elaborated. A flake is not a top-level
    /// item, so these are the typed trees a hover inside its bodies walks.
    pub flake_values: Vec<nxl_elab::TypedExpr>,
}

impl Compiled {
    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
    }

    pub fn has_errors(&self) -> bool {
        self.errors().next().is_some()
    }

    /// The module this file places. A template is not placed; a file that holds both a
    /// template and a placed module compiles the placed one, and a template-only file still
    /// has no placed module.
    pub fn module(&self) -> Option<&CoreModule> {
        let placed = self.items.iter().find_map(|item| match item {
            TopItem::Module(module) if !module.template => Some(module),
            _ => None,
        });
        placed.or_else(|| {
            self.items.iter().find_map(|item| match item {
                TopItem::Module(module) => Some(module),
                _ => None,
            })
        })
    }
}

/// Every `.nxl` under the given paths, sorted, with what the tree's ignore rules leave out.
/// Git filters the tree a flake is made of, so a walk that kept an ignored copy would compile
/// sources the flake never sees.
pub fn collect(paths: &[PathBuf]) -> Vec<PathBuf> {
    walk(paths, &|path| {
        path.extension().is_some_and(|extension| extension == "nxl")
    })
}

/// Every `nxl.lock` under the given paths, under the same ignore rules as `collect`.
///
/// A lock sits beside the package it describes, so a command that reads locks walks the tree
/// for them rather than for sources.
pub fn collect_locks(paths: &[PathBuf]) -> Vec<PathBuf> {
    walk(paths, &|path| {
        path.file_name()
            .is_some_and(|name| name == nxl_lock::FILE_NAME)
    })
}

fn walk(paths: &[PathBuf], keep: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for path in paths {
        visit(path, keep, &mut files);
    }
    if let Ok(here) = std::env::current_dir() {
        for file in &mut files {
            *file = spelled_here(file, &here);
        }
    }
    files.sort();
    files.dedup();
    files
}

/// A path as the tree spells it: relative to the directory the compiler runs in when it sits
/// under it.
///
/// `@/x` names a file relative to that directory, which is the tree root, so a walk seeded
/// with an absolute path has to write its files the same way — otherwise the module table is
/// keyed by paths no `@/…` reference matches, and every `@/…` import of a module resolves to
/// the path rather than to the module.
fn spelled_here(path: &Path, here: &Path) -> PathBuf {
    match path.strip_prefix(here) {
        Ok(rest) => rest.to_path_buf(),
        Err(_) => path.to_path_buf(),
    }
}

fn visit(root: &Path, keep: &dyn Fn(&Path) -> bool, files: &mut Vec<PathBuf>) {
    let walk = WalkBuilder::new(root)
        // Only the `.gitignore` files in the tree: a global or per-clone exclude would make
        // one tree walk differently on two machines.
        .git_global(false)
        .git_exclude(false)
        // A tree copied into the store carries its `.gitignore` and no `.git`, and holds the
        // files the working tree does.
        .require_git(false)
        // A directory is left out by naming it, not by its name starting with a dot.
        .hidden(false)
        // `.git` is not named by any ignore file and holds no source.
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    for entry in walk {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                eprintln!("{error}");
                continue;
            }
        };
        let is_file = entry.file_type().is_some_and(|kind| kind.is_file());
        if is_file && keep(entry.path()) {
            files.push(entry.into_path());
        }
    }
}

/// The walk a `mount … /**` glob reads, which is the one `collect` does: a glob names the
/// files the tree's ignore rules leave in, the same set the rest of the compile sees. A
/// directory that is not there yields nothing, as it did before the walk moved here.
pub struct DiskListing;

impl nxl_syntax::Listing for DiskListing {
    fn files_under(&self, directory: &Path) -> Vec<PathBuf> {
        if !directory.is_dir() {
            return Vec::new();
        }
        collect(&[directory.to_path_buf()])
    }
}

/// Loads the files an import names, so a `use` can read the template it refers to.
pub struct DiskFiles;

impl nxl_elab::Loader for DiskFiles {
    /// A file exists because it is there, not because it parses: a module mid-edit still
    /// occupies its place in the tree.
    fn exists(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn load(&self, path: &Path) -> Option<Arc<ast::File>> {
        let text = std::fs::read_to_string(path).ok()?;
        let parsed = parse(&text);
        if !parsed.errors.is_empty() {
            return None;
        }
        let lowered = lower_with(parsed.syntax(), Arc::new(path.to_path_buf()), &DiskListing);
        Some(Arc::new(lowered.file))
    }
}

/// A loader that reads the tree, and the standard library the compiler carries in front of
/// it. `@std/pkg` is not a file on disk, so a loader that did not know the library would
/// find nothing there; every compile this binary starts goes through this one.
pub struct StdFiles<'a>(pub &'a dyn nxl_elab::Loader);

impl nxl_elab::Loader for StdFiles<'_> {
    fn exists(&self, path: &Path) -> bool {
        nxl_std::is_std(path) || self.0.exists(path)
    }

    fn load(&self, path: &Path) -> Option<Arc<ast::File>> {
        nxl_std::load(path).or_else(|| self.0.load(path))
    }
}

/// Compiles one file: parse, lower, elaborate against the world and the lock beside it.
pub fn compile(source: &Path, library: Option<&Path>) -> Compiled {
    compile_in(
        source,
        library,
        &nxl_elab::resolve::ModuleTable::new(),
        &Declared::default(),
    )
}

/// Compiles one file of the standard library, which is not on disk.
///
/// The path is the one an import writes, so a diagnostic about it names what the source
/// names and nothing that has to be found first.
pub fn compile_std(path: &Path) -> Option<Compiled> {
    let text = nxl_std::text(path)?;
    Some(compile_text(path, &text, None, &DiskFiles))
}

/// The values the library files write, compiled on first use.
///
/// A product written beside its source has no bundle entry to select, and `@std/x` is not a
/// path the target language reads: `import(@std/x)` is written as the value that file holds.
/// The library travels with the compiler, so the answer does not depend on the tree.
#[derive(Default)]
pub struct StdValues {
    values: std::cell::RefCell<std::collections::BTreeMap<String, Option<nxl_nix::NixExpr>>>,
}

impl nxl_normal::lower::LibraryValues for StdValues {
    fn value(&self, id: &str) -> Option<nxl_nix::NixExpr> {
        let known = self.values.borrow().get(id).cloned();
        if let Some(known) = known {
            return known;
        }
        let expression = nxl_std::path_of(id).and_then(|written| {
            let path = std::path::PathBuf::from(written);
            let compiled = compile_std(&path)?;
            // The value keeps the paths it writes as they stand: the library names no file of
            // the tree, and the product that holds it reads the same names.
            nxl_normal::value::file(
                &compiled.items,
                &nxl_normal::lower::Lowering::new(
                    nxl_normal::rebase::OutputTarget::Unchanged,
                    path,
                ),
            )
        });
        self.values
            .borrow_mut()
            .insert(id.to_string(), expression.clone());
        expression
    }
}

/// The same, knowing the files the compilation walked: a path that names one of them is a
/// module reference, which is what the bundle needs to see.
/// What a tree states outside its module bodies: the facts its flake declaration names, and
/// the value of every file that is only literals. Both are read once per run and handed to
/// every file, so a module body can loop over a list the compiler holds.
#[derive(Debug, Clone, Default)]
pub struct Declared {
    pub statics: std::collections::BTreeMap<PathBuf, nxl_elab::resolve::StaticValue>,
    /// The names each mounted file may read, by the slot it is mounted in. A file that no
    /// mount names has no entry and is compiled with the default context.
    pub contexts: std::collections::BTreeMap<PathBuf, Vec<String>>,
    /// Every option the walked files declare, by its full path. A write in one file and a
    /// read of `config.<path>` in another are checked against the file that declares it.
    pub options: nxl_core::Row,
    /// The value type of the files another file imports for their value, by the path an
    /// import writes. A scheme is worked out on demand — only a file something imports pays
    /// for its elaboration — and `None` says the file was checked and has no value to read.
    pub values: std::collections::BTreeMap<PathBuf, Option<nxl_elab::TypeScheme>>,
    /// The `where` condition each of those options states. A group write judges a literal
    /// field against it, so it travels with the option row.
    pub refinements: std::collections::BTreeMap<String, nxl_syntax::ast::Expr>,
}

impl Declared {
    /// What a tree states outside its module bodies: the value of every literal file, and the
    /// context of every file the flake declaration mounts.
    pub fn of(files: &[PathBuf]) -> Declared {
        Declared {
            statics: statics_of(files),
            contexts: contexts_of(files),
            options: options_of(files),
            // A value type needs the file elaborated, so it is worked out when something
            // imports the file rather than for every file the walk meets.
            values: std::collections::BTreeMap::new(),
            refinements: refinements_of(files),
        }
    }
}

/// The names each mounted file may read, read from the tree's flake declaration.
///
/// A `mount` names a file the declaration places, and the slot it is placed in states what
/// the module may read (`@std/flake` holds the contexts). A file mounted in more than one
/// slot is read with the first one the walk meets, which is the one its generated function
/// takes; the mount check reports a name the other slot does not bind.
fn contexts_of(files: &[PathBuf]) -> std::collections::BTreeMap<PathBuf, Vec<String>> {
    let mut contexts = std::collections::BTreeMap::new();
    for source in files {
        let Ok(text) = std::fs::read_to_string(source) else {
            continue;
        };
        let parsed = parse(&text);
        if !parsed.errors.is_empty() {
            // The file's own compile reports what does not parse; there is nothing to read
            // out of it here.
            continue;
        }
        let lowered = lower_with(
            parsed.syntax(),
            std::sync::Arc::new(source.to_path_buf()),
            &DiskListing,
        );
        let mut exports: Vec<&nxl_syntax::ast::ExportDecl> = Vec::new();
        for item in &lowered.file.items {
            match &item.kind {
                ast::ItemKind::Export(export) => exports.push(export),
                ast::ItemKind::Flake(flake) => exports.extend(flake.exports.iter()),
                _ => {}
            }
        }
        for export in exports {
            let ast::ExportTarget::Configs { slot, entries } = &export.target else {
                continue;
            };
            let Some(context) = nxl_std::context(slot) else {
                continue;
            };
            for entry in entries {
                let items: &[ast::ExportOption] = entry
                    .value
                    .as_ref()
                    .and_then(|value| match &value.kind {
                        ast::ExprKind::Host(host) => Some(host.items.as_slice()),
                        _ => None,
                    })
                    .unwrap_or(&entry.items);
                for item in items {
                    if item.head.join(".") != "mount" {
                        continue;
                    }
                    let Some(ast::Expr {
                        kind: ast::ExprKind::Path(path),
                        ..
                    }) = item.value.as_ref()
                    else {
                        continue;
                    };
                    for module in mounted_files(source, &path.raw) {
                        contexts
                            .entry(path_key(&module))
                            .or_insert_with(|| context.clone());
                    }
                }
            }
        }
    }
    contexts
}

/// How a file names itself in a generated module's `_file`, and in a contract's blame: the
/// path relative to the tree the compile was run from, so two ways of naming one file write
/// one product.
fn display_path(source: &Path) -> String {
    nxl_core::path::display(source)
}

/// The key a path is held under: two spellings of one file are one entry.
fn path_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Every option the files in the set declare, by its full path. Two files declaring one path
/// leave the later one in the row; a path typed through an alias is left out, because a
/// summary cannot expand the name it stands for.
pub fn options_of(files: &[PathBuf]) -> nxl_core::Row {
    let mut fields = std::collections::BTreeMap::new();
    for source in files {
        let Ok(text) = std::fs::read_to_string(source) else {
            continue;
        };
        let parsed = parse(&text);
        let lowered = lower_with(
            parsed.syntax(),
            std::sync::Arc::new(source.to_path_buf()),
            &DiskListing,
        );
        for (label, ty) in nxl_elab::summary_of(&lowered.file).options.fields {
            if nxl_elab::is_concrete(&ty) {
                fields.insert(label, ty);
            }
        }
    }
    nxl_core::Row::open(fields, nxl_core::Type::Any)
}

/// The `where` condition each option the walked files declare states, by its full path.
pub fn refinements_of(
    files: &[PathBuf],
) -> std::collections::BTreeMap<String, nxl_syntax::ast::Expr> {
    let mut refinements = std::collections::BTreeMap::new();
    for source in files {
        let Ok(text) = std::fs::read_to_string(source) else {
            continue;
        };
        let parsed = parse(&text);
        let lowered = lower_with(
            parsed.syntax(),
            std::sync::Arc::new(source.to_path_buf()),
            &DiskListing,
        );
        refinements.extend(nxl_elab::option_refinements(&lowered.file));
    }
    refinements
}

/// The value of every file in the set that is only literals, by the path an import writes.
pub fn statics_of(
    files: &[PathBuf],
) -> std::collections::BTreeMap<PathBuf, nxl_elab::resolve::StaticValue> {
    let mut statics = std::collections::BTreeMap::new();
    for source in files {
        let Ok(text) = std::fs::read_to_string(source) else {
            continue;
        };
        let parsed = parse(&text);
        let lowered = lower_with(
            parsed.syntax(),
            std::sync::Arc::new(source.to_path_buf()),
            &DiskListing,
        );
        if let Some(value) = nxl_elab::static_value_of(&lowered.file) {
            statics.insert(nxl_elab::resolve::import_key(source), value);
        }
    }
    statics
}

pub fn compile_in(
    source: &Path,
    library: Option<&Path>,
    modules: &nxl_elab::resolve::ModuleTable,
    declared: &Declared,
) -> Compiled {
    let text = std::fs::read_to_string(source).unwrap_or_default();
    compile_text_in(source, &text, library, &DiskFiles, modules, declared)
}

/// Compiles text the caller already holds, which is what an editor has and the disk does not.
/// `loader` supplies the files an `import` or a `use` names, so a caller holding unsaved text
/// can serve it from there.
pub fn compile_text(
    source: &Path,
    text: &str,
    library: Option<&Path>,
    loader: &dyn nxl_elab::Loader,
) -> Compiled {
    compile_text_in(
        source,
        text,
        library,
        loader,
        &nxl_elab::resolve::ModuleTable::new(),
        &Declared::default(),
    )
}

/// The same, with the file set the compilation walked.
pub fn compile_text_in(
    source: &Path,
    text: &str,
    library: Option<&Path>,
    loader: &dyn nxl_elab::Loader,
    modules: &nxl_elab::resolve::ModuleTable,
    declared: &Declared,
) -> Compiled {
    let parsed = parse(text);
    let lowered = lower_with(
        parsed.syntax(),
        Arc::new(source.to_path_buf()),
        &DiskListing,
    );
    let mut diagnostics: Vec<Diagnostic> = parsed
        .errors
        .iter()
        .map(|error| {
            Diagnostic::error(
                nxl_diagnostics::Code::Syntax,
                nxl_diagnostics::Span::new(
                    std::sync::Arc::new(source.to_path_buf()),
                    error.start,
                    error.end,
                ),
                error.message.clone(),
            )
        })
        .collect();
    diagnostics.extend(lowered_errors(&lowered.file));
    let file = Arc::new(lowered.file);
    let loader = &StdFiles(loader);
    let mut world = World::build_in(file.clone(), source, loader, modules.clone());
    // A module body reads the values the tree holds: a file of literals is a list, so a
    // `for` over it unrolls.
    world.statics = declared.statics.clone();
    // A read of another file's value is typed where the exporter's own value was checked,
    // and the scheme is instantiated in this file rather than shared with it.
    world.values = declared
        .values
        .iter()
        .filter_map(|(path, scheme)| scheme.clone().map(|scheme| (path.clone(), scheme)))
        .collect();
    world
        .option_refinements
        .extend(declared.refinements.clone());
    if let Some(directory) = library {
        world.extend_from_dir(directory, loader);
    }
    let lock = nxl_lock::Lockfile::beside(source);
    // The slot this file is mounted in states what it may read; a file no mount names is
    // read with the default context.
    let context = declared
        .contexts
        .get(&path_key(source))
        .cloned()
        .unwrap_or_else(nxl_std::default_context);
    let imports = Summary {
        options: declared.options.clone(),
        ..Summary::default()
    };
    let elaborated =
        nxl_elab::elaborate_with(&file, source, &imports, &world, &lock, context.clone());
    diagnostics.extend(elaborated.diagnostics);
    diagnostics.extend(mount_checks(source, &file));
    diagnostics.extend(import_diagnostics(source, &elaborated.items));
    diagnostics.extend(product_checks(&elaborated.items));
    // A flake-level `let` reads another file's value as well, so the files it names travel
    // with the ones the module body imports.
    let mut value_imports = elaborated.value_imports.clone();
    // The export half of a flake declaration is checked where its products are made. A tree
    // that would not generate is not reported clean, so `check` runs the same pass `flake`
    // does.
    // The declaration's own pass elaborates every expression with the names the block binds,
    // so its answers are the ones a hover should prefer; the per-file pass adds the exports it
    // checked against slot shapes.
    let mut flake_values = Vec::new();
    let mut flake_resolutions = Vec::new();
    let mut flake_scopes = Vec::new();
    if file
        .items
        .iter()
        .any(|item| matches!(item.kind, nxl_syntax::ast::ItemKind::Flake(_)))
        && let Some(flake) = nxl_elab::elaborate_flake(&file, &imports, &world, &lock)
    {
        diagnostics.extend(flake.diagnostics);
        value_imports.extend(flake.value_imports);
        flake_values.extend(flake.values);
        flake_resolutions.extend(flake.resolutions);
        flake_scopes.extend(flake.scopes);
    }
    flake_values.extend(elaborated.flake_values.clone());
    // Two scalars written at one path and one priority cannot both stand: the join keeps the
    // first, which is the opposite of what the second write says it does.
    let text = std::fs::read_to_string(source).unwrap_or_default();
    for item in &elaborated.items {
        let nxl_elab::TopItem::Module(module) = item else {
            continue;
        };
        let normalized = nxl_normal::normalize(&module.statements, &module.span);
        for (message, span) in normalized.unsupported {
            diagnostics.push(
                Diagnostic::error(nxl_diagnostics::Code::Structure, span, message)
                    .with_rule("E0429"),
            );
        }
        for conflict in normalized.conflicts {
            let message = match conflict.kind {
                nxl_normal::ConflictKind::Merge => format!(
                    "{} (the first write is on line {})",
                    conflict.message,
                    line_of(&text, conflict.first.start)
                ),
                nxl_normal::ConflictKind::Order => conflict.message,
            };
            diagnostics.push(
                Diagnostic::error(
                    nxl_diagnostics::Code::Merge,
                    conflict.second.clone(),
                    message,
                )
                .with_rule("E5"),
            );
        }
    }
    Compiled {
        source: source.to_path_buf(),
        display_path: display_path(source),
        file,
        items: elaborated.items,
        diagnostics,
        contracts: elaborated.contracts,
        context,
        resolutions: elaborated
            .resolutions
            .into_iter()
            .chain(flake_resolutions)
            .collect(),
        bindings: elaborated
            .bindings
            .into_iter()
            .chain(flake_scopes)
            .collect(),
        value_scheme: elaborated.summary.value.clone(),
        value_imports,
        flake_values,
    }
}

/// Checks a file again once the files it imports for their value have a type.
///
/// A value import is typed from the file it names, but that file has to be elaborated first,
/// and only the file doing the importing knows it needs one. So `first` is the check that
/// found the imports, the exporters are checked for their schemes, and the file is checked
/// once more when that made a difference: a scheme read before the file became known says
/// `Any` where it read them.
pub fn refresh_value_types(
    declared: &mut Declared,
    source: &Path,
    first: Compiled,
    library: Option<&Path>,
    table: &nxl_elab::resolve::ModuleTable,
) -> Compiled {
    let key = nxl_elab::resolve::import_key(source);
    let before = declared.values.len();
    let mut visiting = vec![key.clone()];
    for dependency in first.value_imports.clone() {
        resolve_value_type(declared, &dependency, library, table, &mut visiting);
    }
    let compiled = if declared.values.len() == before {
        first
    } else {
        compile_in(source, library, table, declared)
    };
    declared.values.insert(key, compiled.value_scheme.clone());
    compiled
}

/// The value type of the file an import names, and of the files it imports in turn.
fn resolve_value_type(
    declared: &mut Declared,
    source: &Path,
    library: Option<&Path>,
    table: &nxl_elab::resolve::ModuleTable,
    visiting: &mut Vec<PathBuf>,
) {
    let key = nxl_elab::resolve::import_key(source);
    if declared.values.contains_key(&key) || visiting.contains(&key) {
        return;
    }
    // The library is compiled in, not read from the tree: a read of its value keeps the
    // gradual type it had before the tree's own files were typed.
    if nxl_std::is_std(source) {
        declared.values.insert(key, None);
        return;
    }
    visiting.push(key.clone());
    let before = declared.values.len();
    let first = compile_in(source, library, table, declared);
    for dependency in first.value_imports.clone() {
        resolve_value_type(declared, &dependency, library, table, visiting);
    }
    let compiled = if declared.values.len() == before {
        first
    } else {
        compile_in(source, library, table, declared)
    };
    visiting.pop();
    declared.values.insert(key, compiled.value_scheme);
}

thread_local! {
    // A mount check runs while a file is compiled, and the file a declaration mounts may be
    // a declaration itself: the flag stops the second walk from compiling the tree again.
    static IN_MOUNT_CHECK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `E0502`: a module mounted into a framework reads a name that framework does not bind.
///
/// The names a framework binds are stated by `@std/flake` as a context type for the slot the
/// configuration is published under, so the check compares two sets rather than knowing a
/// framework.
fn mount_checks(source: &Path, file: &ast::File) -> Vec<Diagnostic> {
    if IN_MOUNT_CHECK.with(|flag| flag.replace(true)) {
        return Vec::new();
    }
    let checks = mount_reads(source, file);
    IN_MOUNT_CHECK.with(|flag| flag.set(false));
    checks
}

fn mount_reads(source: &Path, file: &ast::File) -> Vec<Diagnostic> {
    let mut checks = Vec::new();
    let mut exports: Vec<&ast::ExportDecl> = Vec::new();
    for item in &file.items {
        match &item.kind {
            ast::ItemKind::Export(export) => exports.push(export),
            ast::ItemKind::Flake(flake) => exports.extend(flake.exports.iter()),
            _ => {}
        }
    }
    for export in exports {
        let ast::ExportTarget::Configs { slot, entries } = &export.target else {
            continue;
        };
        let Some(context) = nxl_std::context(slot) else {
            continue;
        };
        for entry in entries {
            let host = entry.value.as_ref().and_then(|value| match &value.kind {
                ast::ExprKind::Host(host) => Some(host),
                _ => None,
            });
            let items: &[ast::ExportOption] = host
                .map(|host| host.items.as_slice())
                .unwrap_or(&entry.items);
            for item in items {
                if item.head.join(".") != "mount" {
                    continue;
                }
                let Some(ast::Expr {
                    kind: ast::ExprKind::Path(path),
                    ..
                }) = item.value.as_ref()
                else {
                    continue;
                };
                for module in mounted_files(source, &path.raw) {
                    // The module is read with the whole vocabulary a context may bind, so a
                    // name some framework binds resolves here and the comparison with this
                    // slot's context is what decides; a name no context binds is the module's
                    // own mistake and is reported where it is written.
                    let compiled = compile_with_context(&module, nxl_std::context_names());
                    for name in module_free_names(&compiled) {
                        if context.contains(&name) {
                            continue;
                        }
                        checks.push(
                            Diagnostic::error(
                                nxl_diagnostics::Code::Type,
                                item.span.clone(),
                                format!(
                                    "`{name}` is not available in a `{slot}` configuration: {} does not bind it",
                                    module.display()
                                ),
                            )
                            .with_rule("E0502"),
                        );
                    }
                }
            }
        }
    }
    checks
}

/// The files a `mount` names: one file, or every module under a directory.
fn mounted_files(source: &Path, written: &str) -> Vec<PathBuf> {
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let target = match written.strip_prefix("@/") {
        Some(rest) => root.join(rest),
        None => source
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(written.trim_start_matches("./")),
    };
    if target.is_dir() {
        collect(&[target])
    } else if target.is_file() {
        vec![target]
    } else {
        Vec::new()
    }
}

/// Compiles one file with the names a slot states, which is what a module mounted in that
/// slot is read with.
fn compile_with_context(source: &Path, context: Vec<String>) -> Compiled {
    let mut declared = Declared::default();
    declared.contexts.insert(path_key(source), context);
    compile_in(
        source,
        None,
        &nxl_elab::resolve::ModuleTable::new(),
        &declared,
    )
}

/// The names a compiled module reads without binding them.
fn module_free_names(compiled: &Compiled) -> Vec<String> {
    let Some(module) = compiled.module() else {
        return Vec::new();
    };
    let normalized = nxl_normal::normalize(&module.statements, &module.span);
    nxl_normal::free_names(&normalized.tree)
}

/// A file is written as one product. A file that declares a package is written as that
/// package, so a placed module beside it would never reach the tree; the reader is told
/// here rather than the module disappearing without a word.
fn product_checks(items: &[TopItem]) -> Vec<Diagnostic> {
    let placed = items.iter().find_map(|item| match item {
        TopItem::Module(module) if !module.template => Some(module),
        _ => None,
    });
    let Some(module) = placed else {
        return Vec::new();
    };
    let Some(package) = items.iter().find_map(|item| match item {
        TopItem::Package(package) => Some(package),
        _ => None,
    }) else {
        return Vec::new();
    };
    vec![
        Diagnostic::error(
            nxl_diagnostics::Code::Structure,
            module.head.clone(),
            format!(
                "this file also declares the package `{}`, which is what the file is written as: a file holds one product, so this module is not written; move one of the two into a file of its own",
                package.declared_name()
            ),
        )
        .with_rule("E0433"),
    ]
}

/// Every `imports` entry that names a path the tree does not hold. `mount` expands a
/// directory to its `default.nxl`, so this is where a directory without one is reported.
fn import_diagnostics(source: &Path, items: &[TopItem]) -> Vec<Diagnostic> {
    let root = std::env::current_dir().ok();
    let mut diagnostics = Vec::new();
    for item in items {
        let TopItem::Module(module) = item else {
            continue;
        };
        for statement in &module.statements {
            let Statement::Emit { path, value, .. } = statement else {
                continue;
            };
            if path.len() != 1 || !matches!(&path[0], Segment::Name(name) if name == "imports") {
                continue;
            }
            let ExprKind::List(entries) = &value.kind else {
                continue;
            };
            for entry in entries {
                check_import(entry, source, root.as_deref(), &mut diagnostics);
            }
        }
    }
    diagnostics
}

fn check_import(
    entry: &TypedExpr,
    source: &Path,
    root: Option<&Path>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let ExprKind::Path(path) = &entry.kind else {
        return;
    };
    let raw = &path.literal;
    // A library import is not a path at all: it is there whenever the compiler carries the
    // file it names.
    if nxl_std::text(Path::new(raw)).is_some() {
        return;
    }
    let Some(target) = written_path(raw, source, root) else {
        return;
    };
    // The rules that say what a path names are the elab's; this asks them once, of the disk.
    let on_disk = |candidate: &Path| candidate.exists();
    if nxl_elab::resolve::locate(source, raw, &on_disk).is_some() {
        return;
    }
    // A directory that holds no `default.nxl` is reported as a mount with nothing to read
    // rather than as a path that is not there.
    let mounted_directory = target.file_name().is_some_and(|name| name == "default.nxl")
        && target.parent().is_some_and(Path::is_dir);
    let message = if mounted_directory {
        format!(
            "`{raw}` does not exist; the mounted directory has no `default.nxl` or `default.nix`"
        )
    } else {
        format!("`{raw}` does not exist")
    };
    diagnostics.push(
        Diagnostic::error(
            nxl_diagnostics::Code::Structure,
            entry.span.clone(),
            message,
        )
        .with_rule("E0440"),
    );
}

/// The path a written one names, before asking the tree whether it is there: `@/` is the
/// root the compiler runs in, everything else is written from the file.
fn written_path(raw: &str, source: &Path, root: Option<&Path>) -> Option<PathBuf> {
    if let Some(rest) = raw.strip_prefix("@/") {
        return Some(root?.join(rest));
    }
    let directory = source.parent().unwrap_or_else(|| Path::new("."));
    Some(directory.join(raw))
}

/// The empty nodes lowering left behind, which are a defect of the compiler rather than of
/// the source.
fn lowered_errors(file: &ast::File) -> Vec<Diagnostic> {
    ast::error_spans(file)
        .into_iter()
        .map(|span| {
            Diagnostic::error(
                nxl_diagnostics::Code::Structure,
                span,
                "the tree did not lower here",
            )
        })
        .collect()
}

/// The Nix text a compiled module becomes, written for the file it goes into.
pub fn module_text(compiled: &Compiled, target: OutputTarget) -> Option<String> {
    let module = compiled.module()?;
    let span = module.span.clone();
    let tree = nxl_normal::normalize(&module.statements, &span).tree;
    let text = std::fs::read_to_string(&compiled.source).unwrap_or_default();
    let lowered = nxl_normal::lower::Module {
        source: compiled.source.display().to_string(),
        line: line_of(&text, span.start),
        file: compiled.source.clone(),
        text,
        options: module.options.clone(),
        self_path: module.self_path.clone(),
        params: module.params.clone(),
        target,
        link: nxl_normal::lower::LinkMode::Standalone,
        context: compiled.context.clone(),
        // A body that imports `@std/x` for its value has no bundle entry to select from, so
        // the value the library file writes is inlined here.
        library: Some(std::rc::Rc::new(StdValues::default())),
        display: compiled.display_path.clone(),
        tree,
    };
    // A `.nxl` path never reaches the target language in a file written beside its source:
    // `values = import(@/lib/values.nxl)` names the compiled file. The bundle
    // links those paths before compiling them, so the decision belongs to whoever writes.
    let lowered = nxl_normal::rebase::compiled_paths(lowered.lower());
    Some(nxl_nix::printer::print(&lowered))
}

/// The 1-based line an offset sits on.
pub fn line_of(text: &str, offset: u32) -> u32 {
    nxl_diagnostics::LineIndex::new(text).line_of(offset)
}

/// The statements a module holds, for a caller that needs to look inside.
pub fn statements(module: &CoreModule) -> &[Statement] {
    &module.statements
}

/// The diagnostic as a reader sees it, with the source line under it.
pub fn render(diagnostic: &Diagnostic) -> String {
    let text = std::fs::read_to_string(diagnostic.span.file()).unwrap_or_default();
    diagnostic.render(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str, declaration: &str, module: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("nxl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("modules")).expect("a directory");
        std::fs::write(base.join("flake.nxl"), declaration).expect("a declaration");
        std::fs::write(base.join("modules/home.nxl"), module).expect("a module");
        base
    }

    #[test]
    fn a_path_under_the_directory_the_compiler_runs_in_is_spelled_without_it() {
        // `@/x` is resolved against that directory, so a walk seeded with an absolute path
        // has to key its files the same way; a path outside it keeps its spelling.
        let here = Path::new("/tree");
        assert_eq!(
            spelled_here(Path::new("/tree/modules/home.nxl"), here),
            PathBuf::from("modules/home.nxl")
        );
        assert_eq!(
            spelled_here(Path::new("/elsewhere/home.nxl"), here),
            PathBuf::from("/elsewhere/home.nxl")
        );
        assert_eq!(
            spelled_here(Path::new("modules/home.nxl"), here),
            PathBuf::from("modules/home.nxl")
        );
        // a path that merely starts with the same characters is not under it
        assert_eq!(
            spelled_here(Path::new("/treehouse/home.nxl"), here),
            PathBuf::from("/treehouse/home.nxl")
        );
    }

    #[test]
    fn a_copy_the_ignore_rules_leave_out_is_not_walked() {
        let base = std::env::temp_dir().join(format!("nxl-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("copy")).expect("a copy");
        std::fs::create_dir_all(base.join(".held")).expect("a hidden directory");
        std::fs::write(base.join(".gitignore"), "copy/\n").expect("ignore rules");
        std::fs::write(base.join("main.nxl"), "module() { }\n").expect("a source");
        std::fs::write(base.join("copy/copy.nxl"), "module() { }\n").expect("a copy");
        std::fs::write(base.join(".held/held.nxl"), "module() { }\n").expect("a hidden source");

        assert_eq!(
            collect(&[base.clone()]),
            vec![base.join(".held/held.nxl"), base.join("main.nxl")]
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_mounted_directory_without_a_default_is_reported() {
        let base = std::env::temp_dir().join(format!("nxl-imports-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("mods")).expect("a directory");
        let source = base.join("main.nxl");
        std::fs::write(&source, "module() {\n  mount ./mods\n}\n").expect("a source");

        let compiled = compile(&source, None);
        assert!(
            compiled
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("mounted directory")),
            "{:?}",
            compiled
                .diagnostics
                .iter()
                .map(|diagnostic| &diagnostic.message)
                .collect::<Vec<_>>()
        );

        std::fs::write(base.join("mods/default.nxl"), "module() { }\n").expect("a default");
        let compiled = compile(&source, None);
        assert!(
            !compiled
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("mounted directory")),
            "{:?}",
            compiled
                .diagnostics
                .iter()
                .map(|diagnostic| &diagnostic.message)
                .collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_module_beside_a_package_is_reported_rather_than_dropped() {
        let base = std::env::temp_dir().join(format!("nxl-product-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("a directory");
        let source = base.join("both.nxl");
        std::fs::write(
            &source,
            "module(config, lib, ...) demo {\n  options { x: Int = 1 }\n}\n\npackage p<Sys: BuildEnv> {\n  meta { description = \"p\" }\n  main = Sys.hello\n}\n",
        )
        .expect("a source");

        let compiled = compile(&source, None);
        let reported: Vec<&Diagnostic> = compiled
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.rule == Some("E0433"))
            .collect();
        assert_eq!(
            reported.len(),
            1,
            "{:?}",
            compiled
                .diagnostics
                .iter()
                .map(|diagnostic| &diagnostic.message)
                .collect::<Vec<_>>()
        );
        // The span is the declaration's head rather than the body it holds, and the package
        // that is kept is the one the message names.
        let head = &reported[0].span;
        assert_eq!(head.start, 0, "{head:?}");
        assert_eq!(head.end, 29, "{head:?}");
        assert!(
            reported[0].message.contains("`p`"),
            "{}",
            reported[0].message
        );

        // A template is not the file's product, so a package beside one is the product alone.
        std::fs::write(
            &source,
            "module Mixin<Sys: BuildEnv> {\n  build.installPhase = \"true\"\n}\n\npackage p<Sys: BuildEnv> {\n  meta { description = \"p\" }\n  main = Sys.hello\n}\n",
        )
        .expect("a source");
        let compiled = compile(&source, None);
        assert!(
            !compiled
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.rule == Some("E0433")),
            "{:?}",
            compiled
                .diagnostics
                .iter()
                .map(|diagnostic| &diagnostic.message)
                .collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_standalone_home_cannot_read_the_nixos_configuration() {
        let base = tree(
            "mount-home",
            "flake {\n  export homeConfigurations {\n    alice = home(\"x86_64-linux\") {\n      env = Base\n      mount ./modules\n    }\n  }\n}\n",
            "module(config, lib, pkgs, ...) home.demo {\n  emit home.demo.enable = osConfig.services.demo.enable\n}\n",
        );
        let compiled = compile(&base.join("flake.nxl"), None);
        assert!(
            compiled
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.rule == Some("E0502")),
            "{:?}",
            compiled
                .diagnostics
                .iter()
                .map(|diagnostic| &diagnostic.message)
                .collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_nixos_configuration_does() {
        let base = tree(
            "mount-nixos",
            "flake {\n  export nixosConfigurations {\n    host1 = host(\"x86_64-linux\") {\n      mount ./modules\n    }\n  }\n}\n",
            "module(config, lib, pkgs, ...) services.demo {\n  emit services.demo.enable = osConfig.services.demo.enable\n}\n",
        );
        let compiled = compile(&base.join("flake.nxl"), None);
        assert!(
            !compiled
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.rule == Some("E0502")),
            "{:?}",
            compiled
                .diagnostics
                .iter()
                .map(|diagnostic| &diagnostic.message)
                .collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
