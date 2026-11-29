//! `nxl compile`: the `.nix` of every file, or the bundle; `nxl flake` writes the root.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use nxl_driver as tree;

use super::check::report;
use super::{absent_exit, default_library};

pub(crate) fn compile(
    paths: &[PathBuf],
    check_only: bool,
    bundle: Option<PathBuf>,
    library: Option<PathBuf>,
    references: Option<&mut Vec<String>>,
) -> ExitCode {
    if let Some(status) = absent_exit(paths) {
        return status;
    }
    let library = library.or_else(default_library);
    // One run's count of products that are behind their source, printed as one line at the
    // end: a check over a tree says how much of it is stale, not only which files are.
    let product = bundle.as_deref();
    let (files, gathered) = gather_tree(paths, library.as_deref(), product);
    // A bundle is a product like any other: with a source that did not elaborate, the
    // modules it names would be the ones that happened to succeed, and its caller could not
    // tell the tree apart from a complete one.
    if gathered.failed() && product.is_some() {
        eprintln!(
            "{} file(s) did not compile; the bundle was not written",
            gathered.failures
        );
        return ExitCode::FAILURE;
    }
    STALE.store(0, Ordering::Relaxed);
    let status = match product {
        Some(path) => write_bundle(path, check_only, &gathered, library.as_deref(), references),
        None => write_beside(&files, &gathered, library.as_deref(), check_only),
    };
    let stale = STALE.load(Ordering::Relaxed);
    if check_only && stale > 0 {
        println!("{stale} file(s) out of date");
    }
    status
}

/// How many products this run found behind their source, for the line `--check` ends with.
static STALE: AtomicUsize = AtomicUsize::new(0);

/// The root `nxl flake` writes: one file, with the module set in its own `outputs`.
pub(crate) fn compile_root(
    root: &Path,
    check_only: bool,
    references: &mut Vec<String>,
) -> ExitCode {
    let library = default_library();
    let (text, count) = match flake_text(root, library.as_deref(), references) {
        Ok(built) => built,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let target = root.join("flake.nix");
    let status = place(&target, &text, check_only, ExitCode::SUCCESS);
    println!("{count} modules inlined into flake.nix");
    if !check_only {
        println!("{}", target.display());
    }
    status
}

/// The flake text the tree under `root` generates, and how many modules it inlines.
///
/// `nxl lock` asks for the same text rather than writing it: the probe builds through the
/// flake, and a flake older than the sources would build the values the lock no longer states.
pub(crate) fn flake_text(
    root: &Path,
    library: Option<&Path>,
    references: &mut Vec<String>,
) -> Result<(String, usize), String> {
    let flake = root.join("flake.nix");
    let (files, gathered) = gather_tree(&[root.to_path_buf()], library, Some(&flake));
    if gathered.failed() {
        return Err(format!(
            "{} file(s) did not compile; the flake was not written",
            gathered.failures
        ));
    }
    let (attributes, count, named) = nxl_driver::bundle::assemble(
        &flake,
        &gathered.placed,
        &gathered.value_modules,
        &gathered.packages,
        library,
    )
    .map_err(|error| format!("flake.nix: {error}"))?;
    references.extend(named);
    let text = nxl_driver::bundle::write_inline_flake(&root.join("flake.nxl"), &files, attributes)
        .map_err(|error| format!("flake.nxl: {error}"))?;
    Ok((text, count))
}

/// The walk and the elaboration every compile starts with. `product` is the file the
/// modules are written into, when this run writes them into one.
fn gather_tree(
    paths: &[PathBuf],
    library: Option<&Path>,
    product: Option<&Path>,
) -> (Vec<PathBuf>, Gathered) {
    let files = tree::collect(paths);
    // Every file this run walks is a module the others may name, which is what lets
    // elaboration type a reference instead of a later pass matching its spelling.
    let mut table = nxl_elab::resolve::ModuleTable::new();
    table.register_all(files.iter().cloned());
    // What the tree holds without running anything: the value of every file that is only
    // literals, and the context each mounted file is read with. Both are read once and handed
    // to every file.
    let mut declared = nxl_driver::Declared::of(&files);
    let gathered = gather(&files, library, &table, product, &mut declared);
    (files, gathered)
}

/// What the walk found: the files that go into a bundle, the files that go beside their
/// source, and how many did not elaborate.
struct Gathered {
    /// Every module, template or not: a directory import reads its `default.nix` even when
    /// the bundle does not name it.
    modules: Vec<(PathBuf, tree::Compiled)>,
    /// The files that place a module, which are the ones the bundle holds.
    placed: Vec<(PathBuf, tree::Compiled)>,
    /// Every package the tree declares, for the engine module.
    packages: Vec<(PathBuf, nxl_elab::CorePackage)>,
    /// A value file's text, written beside its source.
    values: Vec<(PathBuf, String)>,
    /// The same value file as an entry of the bundle.
    value_modules: Vec<(PathBuf, nxl_nix::NixExpr)>,
    failures: usize,
}

impl Gathered {
    fn failed(&self) -> bool {
        self.failures > 0
    }
}

fn gather(
    files: &[PathBuf],
    library: Option<&Path>,
    table: &nxl_elab::resolve::ModuleTable,
    bundle: Option<&Path>,
    declared: &mut nxl_driver::Declared,
) -> Gathered {
    let mut gathered = Gathered {
        modules: Vec::new(),
        placed: Vec::new(),
        packages: Vec::new(),
        values: Vec::new(),
        value_modules: Vec::new(),
        failures: 0,
    };
    // One cache for the run: the library's values are compiled once, however many files read
    // one, and a product written beside its source holds the value rather than a bundle key.
    let std_values = std::rc::Rc::new(nxl_driver::StdValues::default());
    for source in files {
        let compiled = tree::compile_in(source, library, table, declared);
        let compiled = tree::refresh_value_types(declared, source, compiled, library, table);
        report(&compiled, false, false);
        if compiled.has_errors() {
            gathered.failures += 1;
            continue;
        }
        for item in &compiled.items {
            if let nxl_elab::TopItem::Package(package) = item {
                gathered.packages.push((source.clone(), package.clone()));
            }
        }
        if compiled
            .items
            .iter()
            .any(|item| matches!(item, nxl_elab::TopItem::Module(module) if !module.template))
        {
            gathered.placed.push((source.clone(), compiled.clone()));
        }
        // A value's text is read while the compile is still here; a module is moved below.
        let value = value_of(source, &compiled.items, bundle, &std_values);
        // A file that declares a package is written as the package: its `.nix` is the
        // expression the engine applies, so a module the same file also holds cannot have
        // that name. Writing both would leave whichever ran last on disk, and `--check`
        // would compare the other one and never agree.
        let declares_a_package = compiled
            .items
            .iter()
            .any(|item| matches!(item, nxl_elab::TopItem::Package(_)));
        if !declares_a_package
            && compiled
                .items
                .iter()
                .any(|item| matches!(item, nxl_elab::TopItem::Module(_)))
        {
            gathered.modules.push((source.clone(), compiled));
        }
        if let Some((text, expression)) = value {
            gathered.values.push((source.clone(), text));
            if let Some(expression) = expression {
                gathered.value_modules.push((source.clone(), expression));
            }
        }
    }
    gathered
}

/// A file that is neither a module nor a package is a value: an overlay, or a module written
/// as a plain expression (`dir/module.nxl`). Its callers either import it as a module —
/// a select stands in — or apply it, which the linking rewrites. Answers with its text beside
/// the source, and with the entry the bundle holds when there is a bundle to hold it.
fn value_of(
    source: &Path,
    items: &[nxl_elab::TopItem],
    bundle: Option<&Path>,
    std_values: &std::rc::Rc<nxl_driver::StdValues>,
) -> Option<(String, Option<nxl_nix::NixExpr>)> {
    if items.is_empty()
        || items.iter().any(|item| {
            // A `type` or an `interface` declares no value, and an `import … as` binds another
            // file's, so a file of those and lets is still a value.
            !matches!(
                item,
                nxl_elab::TopItem::Let { .. }
                    | nxl_elab::TopItem::Value(_)
                    | nxl_elab::TopItem::Alias
                    | nxl_elab::TopItem::Interface { .. }
                    | nxl_elab::TopItem::Import { .. }
            )
        })
    {
        return None;
    }
    let mut beside = nxl_normal::lower::Lowering::new(
        nxl_normal::rebase::OutputTarget::BesideSource,
        source.to_path_buf(),
    );
    beside.with_library(std_values.clone());
    let written = nxl_normal::value::file(items, &beside)?;
    // A value holds paths to compiled files too: `nixosModules = [ @/x/system.nxl ]` must
    // name the `.nix` the compiler writes beside it.
    let written = nxl_normal::rebase::compiled_paths(written);
    let text = nxl_nix::printer::print(&written);
    // The bundle holds every value file as well: a caller that applies it reads the key, and
    // one that only reads it selects the same key.
    let bundled = bundle.and_then(|bundle| {
        nxl_normal::value::file(items, &nxl_driver::bundle::into_bundle(bundle, source))
    });
    Some((text, bundled))
}

/// The bundle: one file holding every placed module, keyed by source path.
fn write_bundle(
    path: &Path,
    check_only: bool,
    gathered: &Gathered,
    library: Option<&Path>,
    references: Option<&mut Vec<String>>,
) -> ExitCode {
    let (text, count, named) = match nxl_driver::bundle::write(
        path,
        &gathered.placed,
        &gathered.value_modules,
        &gathered.packages,
        library,
    ) {
        Ok(built) => built,
        Err(error) => {
            eprintln!("{}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    if let Some(references) = references {
        references.extend(named);
    }
    let status = place(path, &text, check_only, ExitCode::SUCCESS);
    println!("{}: {count} modules", path.display());
    status
}

/// The `.nix` of every file, beside its source: a module as a module, a package as the
/// function the engine applies, a value as the expression it holds.
fn write_beside(
    files: &[PathBuf],
    gathered: &Gathered,
    library: Option<&Path>,
    check_only: bool,
) -> ExitCode {
    let mut status = if gathered.failed() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    };
    for (source, compiled) in &gathered.modules {
        let Some(text) =
            tree::module_text(compiled, nxl_normal::rebase::OutputTarget::BesideSource)
        else {
            continue;
        };
        status = place(&source.with_extension("nix"), &text, check_only, status);
    }
    // A package file becomes the `default.nix` beside it: the function the package engine
    // imports, with the arguments the body reads written into its pattern. The bundle holds
    // the same expression, so the engine can read a package from the bundle instead.
    for source in files {
        let Some((expression, _)) = nxl_driver::bundle::package_file_expression(
            source,
            library,
            nxl_normal::rebase::OutputTarget::BesideSource,
            nxl_normal::lower::LinkMode::Standalone,
        ) else {
            continue;
        };
        let text = nxl_nix::printer::print(&expression);
        status = place(&source.with_extension("nix"), &text, check_only, status);
    }
    for (source, text) in &gathered.values {
        status = place(&source.with_extension("nix"), text, check_only, status);
    }
    if gathered.failed() {
        eprintln!("{} file(s) did not compile", gathered.failures);
    }
    status
}

/// Writes a generated file beside its source, or reports it when `check_only` says to compare
/// instead. A file whose text did not change is left where it is: the readers of these outputs
/// go by mtime, and `nix-direnv` drops its shell cache whenever `flake.nix` looks newer than
/// the cache it holds, so a rewrite with the same bytes costs a full devshell evaluation.
fn place(target: &Path, text: &str, check_only: bool, status: ExitCode) -> ExitCode {
    if std::fs::read_to_string(target).unwrap_or_default() == text {
        return status;
    }
    if check_only {
        STALE.fetch_add(1, Ordering::Relaxed);
        eprintln!("{}: out of date", target.display());
        return ExitCode::FAILURE;
    }
    match std::fs::write(target, text) {
        Ok(()) => status,
        Err(error) => {
            eprintln!("{}: {error}", target.display());
            ExitCode::FAILURE
        }
    }
}
