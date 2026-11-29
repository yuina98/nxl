//! `nxl lock` and `nxl settle`: the witnesses a source lacks.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use nxl_driver as tree;

use super::{absent_exit, default_library};

/// What the probe builds: the root the caller names.
///
/// The flake carries the compiled package expressions, so one probe covers every file the
/// caller passed; `nxl lock` regenerates it around each round so the build sees the values the
/// rounds before it recorded.
fn target(root: &Path) -> nxl_update::probe::Target {
    nxl_update::probe::Target::Root(root.to_path_buf())
}

/// The package a compiled file declares, which is the name its lock nodes carry.
fn package_of(product: &tree::Compiled) -> Option<String> {
    product.items.iter().find_map(|item| match item {
        nxl_elab::TopItem::Package(package) => Some(package.declared_name().to_string()),
        _ => None,
    })
}

/// The compiled form of each scanned source, kept so a refresh needs no second parse.
type Sources = std::collections::BTreeMap<PathBuf, std::sync::Arc<nxl_syntax::ast::File>>;

/// The nodes one file's fetches take their nar hash from, named the way the lock names them.
type FetchIds = std::collections::BTreeSet<String>;

/// The kind a settled witness is recorded under.
///
/// A fetched tree's hash is a source answer: the compiler fills the fetch from `nar_hash`,
/// and a node written into `value` is invisible to the fetch that asked for it. Everything
/// else a build settles is an ordinary `settled` value.
fn kind_of_node(fetches: &FetchIds, node: &str) -> nxl_lock::Kind {
    if fetches.contains(node) {
        nxl_lock::Kind::Url
    } else {
        nxl_lock::Kind::Settled
    }
}

fn move_inline(paths: &[PathBuf], dry_run: bool) -> ExitCode {
    let library = default_library();
    let mut status = ExitCode::SUCCESS;
    let mut moved = 0usize;
    for source in tree::collect(paths) {
        let product = tree::compile(&source, library.as_deref());
        let package = package_of(&product);
        let writing: Vec<nxl_update::scan::Fetch> =
            nxl_update::scan::scanned(&product.file, &source)
                .fetches
                .into_iter()
                .filter(|fetch| fetch.hash_text.is_some())
                .filter(|fetch| {
                    // A file that declares no package has no name to record a node under: the
                    // compiler only fills a fetch whose package it knows.
                    if package.is_some() {
                        return true;
                    }
                    println!(
                        "{}: `{}`: the file declares no package, so no lock names it",
                        source.display(),
                        fetch.id()
                    );
                    false
                })
                .collect();
        if writing.is_empty() {
            continue;
        }
        for fetch in &writing {
            println!("{}: `{}`", source.display(), fetch.id());
        }
        moved += writing.len();
        if dry_run {
            continue;
        }
        let mut lock = nxl_lock::Lockfile::beside(&source);
        for fetch in &writing {
            let hash = fetch.hash_text.clone().unwrap_or_default();
            lock.record(
                fetch.id(),
                nxl_lock::Kind::Url,
                hash,
                Some(nxl_update::provenance::of_fetch(fetch)),
            );
        }
        match nxl_update::apply::remove_hashes(&product.file, &source) {
            Ok(_) => {}
            Err(error) => {
                eprintln!("{}: {error}", source.display());
                status = ExitCode::FAILURE;
                continue;
            }
        }
        if let Err(error) = lock.write_beside(&source) {
            eprintln!("{}: {error}", source.display());
            status = ExitCode::FAILURE;
        }
    }
    if dry_run {
        println!("{moved} hash(es) would move");
        return status;
    }
    println!("{moved} hash(es) moved");
    status
}

/// Rewrites the position of every settled node and every source node the sources state,
/// reading files and building nothing. A node whose value no longer sits in its source keeps
/// what it records.
fn refresh_positions(compiled: &Sources, dry_run: bool) -> ExitCode {
    let mut changed = 0usize;
    let mut unmatched = 0usize;
    let mut unmatched_sources = 0usize;
    let mut status = ExitCode::SUCCESS;
    for (source, file) in compiled {
        let mut lock = nxl_lock::Lockfile::beside(source);
        let report = nxl_update::provenance::refresh(file, source, &mut lock);
        unmatched += report.unmatched.len();
        unmatched_sources += report.unmatched_sources.len();
        if report.changed.is_empty() {
            continue;
        }
        for id in &report.changed {
            println!("{}: `{id}`", source.display());
        }
        changed += report.changed.len();
        if dry_run {
            continue;
        }
        // The position is patched in place: the lock also records what this compiler does not
        // model, and a moved line is no reason to drop it.
        if let Err(error) = nxl_lock::Lockfile::write_positions(source, &report.positions) {
            eprintln!("{}: {error}", source.display());
            status = ExitCode::FAILURE;
        }
    }
    if unmatched > 0 {
        println!("{unmatched} settled node(s) state no `fromBuild` and keep their position");
    }
    if unmatched_sources > 0 {
        println!(
            "{unmatched_sources} source node(s) state no fetch under that name and keep their position"
        );
    }
    if dry_run {
        println!("{changed} position(s) would change");
        return status;
    }
    println!("{changed} position(s) refreshed");
    status
}

/// The node one warning names, and the attribute the probe builds for it.
///
/// The message is the only channel the elaborator has to the command: a value that names its
/// node (`@witness("cargo")`) is reported under that name, everything else under
/// `<package>.<attribute>`. The id is what the lock has to gain either way — a witness is read
/// by its own name and an attribute by the full one — so the id is the node that is recorded,
/// and the attribute is only what the message called it.
fn reported_node(message: &str, package: &str) -> Option<(String, String)> {
    let rest = message.strip_prefix('`')?;
    let (id, _) = rest.split_once('`')?;
    let attribute = id.strip_prefix(&format!("{package}.")).unwrap_or(id);
    Some((id.to_string(), attribute.to_string()))
}

/// Whether the flake the probe reads is the one the sources state.
///
/// The probe builds the compiled package expressions the flake carries, so a flake written
/// before the lock changed answers for values the lock no longer holds — and a round that
/// settles nothing looks like a round with nothing to do. The generated text spells paths as
/// they were walked, so the comparison is only exact from the tree root.
fn require_current_flake(root: &Path, library: Option<&Path>) -> Result<(), String> {
    let here = std::env::current_dir().map_err(|error| error.to_string())?;
    let root = root
        .canonicalize()
        .map_err(|error| format!("{}: {error}", root.display()))?;
    if root != here {
        return Err(format!(
            "run `nxl lock` from {} so that flake.nix can be checked and rewritten",
            root.display()
        ));
    }
    let mut references = Vec::new();
    let (text, _) = super::compile::flake_text(Path::new("."), library, &mut references)?;
    if std::fs::read_to_string(root.join("flake.nix")).unwrap_or_default() != text {
        return Err("flake.nix is out of date; run `nxl flake`".to_string());
    }
    Ok(())
}

/// Makes the next probe build the lock as it stands: the flake carries the compiled
/// expressions, and one source is built through the product written beside it.
fn refresh_target(
    target: &nxl_update::probe::Target,
    library: Option<&Path>,
    source: &Path,
) -> Result<(), String> {
    let _ = source;
    let nxl_update::probe::Target::Root(root) = target;
    let mut references = Vec::new();
    let (text, _) = super::compile::flake_text(Path::new("."), library, &mut references)?;
    std::fs::write(root.join("flake.nix"), text)
        .map_err(|error| format!("{}: {error}", root.display()))
}

/// Finds the witnesses the sources lack and asks a build for each, writing the answers into
/// the lock beside the package they belong to.
///
/// `provenance_only` skips the build: a recorded answer cannot be recomputed without settling
/// the value again, but the position that asked for it is in the source, so a lock whose lines
/// were written by an older compiler is repaired by reading files alone.
///
/// `resettle` measures the witnesses a build settles again, whether a lock records one or not:
/// the value a build produces goes stale when the tree it derives from moves, and this is the
/// tooling that can notice it.
pub(crate) fn lock(
    paths: &[PathBuf],
    root: Option<&Path>,
    dry_run: bool,
    provenance_only: bool,
    move_hashes: bool,
    resettle: bool,
) -> ExitCode {
    if let Some(status) = absent_exit(paths) {
        return status;
    }
    if move_hashes {
        return move_inline(paths, dry_run);
    }
    let library = default_library();
    use nxl_update::probe::Probe as _;
    let mut missing: Vec<(PathBuf, String, String, String)> = Vec::new();
    let mut compiled = Sources::new();
    let mut fetches: std::collections::BTreeMap<PathBuf, FetchIds> =
        std::collections::BTreeMap::new();
    let mut clearing: std::collections::BTreeMap<PathBuf, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    // The answer each cleared node held, so the round below can say what it replaced.
    let mut cleared: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for source in tree::collect(paths) {
        let product = tree::compile(&source, library.as_deref());
        compiled.insert(source.clone(), product.file.clone());
        let Some(package) = package_of(&product) else {
            continue;
        };
        if provenance_only {
            continue;
        }
        // What this file fetches, so the answer for a fetched tree is recorded in the field
        // the compiler reads it back from.
        fetches.insert(
            source.clone(),
            nxl_update::scan::scanned(&product.file, &source)
                .fetches
                .iter()
                .map(|fetch| fetch.id())
                .collect(),
        );
        if resettle {
            let ids: std::collections::BTreeSet<String> =
                nxl_update::source::build_settled(&product.file, &source)
                    .into_iter()
                    .map(|(_, id)| id)
                    .collect();
            if !ids.is_empty() {
                // What each node holds now, so the round below can say what it replaced.
                let lock = nxl_lock::Lockfile::beside(&source);
                for id in &ids {
                    if let Some(answer) = lock.answer(id) {
                        cleared.insert(id.clone(), answer.to_string());
                    }
                }
                clearing.insert(source.clone(), ids);
            }
        }
        for diagnostic in product
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == nxl_diagnostics::Code::Lock)
        {
            // A witness the elaborator had to leave as a placeholder names its own id in the
            // message: `<node> is not in nxl.lock`.
            let Some((node, attribute)) = reported_node(&diagnostic.message, &package) else {
                continue;
            };
            missing.push((source.clone(), package.clone(), node, attribute));
        }
    }
    if provenance_only {
        return refresh_positions(&compiled, dry_run);
    }
    for (source, ids) in &clearing {
        for id in ids {
            let tense = if dry_run {
                "would be measured again"
            } else {
                "measured again"
            };
            println!("{}: `{id}` {tense}", source.display());
        }
    }
    if resettle {
        if clearing.is_empty() {
            println!("no value a build settles is in a lock");
            return ExitCode::SUCCESS;
        }
        if dry_run {
            let count: usize = clearing.values().map(std::collections::BTreeSet::len).sum();
            println!("{count} witness(es) would be measured again");
            return ExitCode::SUCCESS;
        }
        if root.is_none() {
            eprintln!("--root is needed to settle a value");
            return ExitCode::FAILURE;
        }
        // The flake is not checked here: `--resettle` empties the nodes below, so the flake it
        // needs is not the one on disk — it writes that one itself, round by round.
        for (source, ids) in &clearing {
            let mut lock = nxl_lock::Lockfile::beside(source);
            for id in ids {
                lock.remove(id);
            }
            if let Err(error) = lock.write_beside(source) {
                eprintln!("{}: {error}", source.display());
                return ExitCode::FAILURE;
            }
        }
        // The cleared witnesses are what the rounds below settle, with the attribute the
        // warning would have named.
        for (source, ids) in &clearing {
            let package =
                package_of(&tree::compile(source, library.as_deref())).unwrap_or_default();
            for id in ids {
                let attribute = id
                    .strip_prefix(&format!("{package}."))
                    .unwrap_or(id)
                    .to_string();
                missing.retain(|(_, _, node, _)| node != id);
                missing.push((source.clone(), package.clone(), id.clone(), attribute));
            }
        }
    }
    if missing.is_empty() {
        println!("every witness is in a lock");
        return ExitCode::SUCCESS;
    }
    for (source, _, node, _) in &missing {
        println!("{}: `{node}`", source.display());
    }
    if dry_run {
        println!("{} witness(es) missing", missing.len());
        return ExitCode::SUCCESS;
    }
    let Some(root) = root else {
        eprintln!("--root is needed to settle a value; `--provenance` reads the sources alone");
        return ExitCode::FAILURE;
    };
    let probe = nxl_update::probe::Nix {
        target: target(root),
    };
    // A run that only fills what is missing still has to be told when the flake drifted:
    // `--resettle` checked already, and wrote the flake it needs.
    if !resettle && let Err(error) = require_current_flake(root, library.as_deref()) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    // One build per package: each failure names the hash of one fixed-output derivation, so
    // the attributes are filled one round at a time.
    let mut settled = 0usize;
    let mut status = ExitCode::SUCCESS;
    let mut by_package: std::collections::BTreeMap<(PathBuf, String), Vec<(String, String)>> =
        std::collections::BTreeMap::new();
    for (source, package, node, attribute) in missing {
        by_package
            .entry((source, package))
            .or_default()
            .push((node, attribute));
    }
    for ((source, package), mut remaining) in by_package {
        let mut lock = nxl_lock::Lockfile::beside(&source);
        let empty = FetchIds::new();
        let named = fetches.get(&source).unwrap_or(&empty);
        let mut changed = false;
        let mut recorded: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for _ in 0..remaining.len().max(1) {
            let Some((node, attribute)) = remaining.first().cloned() else {
                break;
            };
            // The build has to see what the rounds before it recorded. The write is skipped
            // when the text did not change, so a round after the first costs nothing here.
            if changed && let Err(error) = lock.write_beside(&source) {
                eprintln!("{}: {error}", source.display());
                status = ExitCode::FAILURE;
                break;
            }
            if let Err(error) = refresh_target(&probe.target, library.as_deref(), &source) {
                eprintln!("{error}");
                status = ExitCode::FAILURE;
                break;
            }
            match probe.settle(&nxl_update::probe::Witness {
                package: &package,
                attribute: &attribute,
                source: &source,
            }) {
                Ok(answer) if answer.is_empty() => break,
                Ok(answer) => {
                    remaining.remove(0);
                    let kind = kind_of_node(named, &node);
                    let before = cleared
                        .get(&node)
                        .cloned()
                        .or_else(|| lock.answer(&node).map(str::to_string));
                    lock.record(
                        node.clone(),
                        kind,
                        answer.clone(),
                        Some(source.display().to_string()),
                    );
                    // What the answer is measured against, so a later run can tell whether it
                    // still belongs to the tree without measuring it again.
                    let pairing = match kind {
                        nxl_lock::Kind::Settled => {
                            Some(nxl_update::source::fingerprint(&lock, &package))
                        }
                        _ => compiled.get(&source).and_then(|file| {
                            nxl_update::source::planned(file, &source, &lock, &Default::default())
                                .targets
                                .into_iter()
                                .find(|target| target.fetch.id() == node)
                                .and_then(|target| target.pairing)
                        }),
                    };
                    lock.pair(&node, pairing);
                    // The answer and what it replaces, which is what a reader wants from a
                    // field a build settled: the number changed, or it did not.
                    println!(
                        "{}: `{node}`: {} -> {answer}",
                        source.display(),
                        before.unwrap_or_else(|| "(no answer)".to_string())
                    );
                    recorded.insert(node);
                    changed = true;
                    settled += 1;
                }
                Err(error) => {
                    eprintln!("{package}: {error}");
                    status = ExitCode::FAILURE;
                    break;
                }
            }
        }
        // The answer came from a build; the position that asked for it is in the source, and
        // that is what a reader of the lock wants.
        // The position a settled node records is the line the value sits on; a witness the
        // round just recorded already has it, so only a node that moved is worth a line.
        if let Some(file) = compiled.get(&source) {
            for id in nxl_update::provenance::refresh(file, &source, &mut lock).changed {
                if recorded.contains(&id) {
                    continue;
                }
                println!("{}: `{id}`: its position moved", source.display());
                changed = true;
            }
        }
        // A witness no build answered leaves the file as it is: a package with no lock gains
        // none, and one that has a lock keeps its bytes.
        if !changed {
            continue;
        }
        if let Err(error) = lock.write_beside(&source) {
            eprintln!("{}: {error}", source.display());
            status = ExitCode::FAILURE;
            continue;
        }
    }
    // The rounds wrote the flake around each probe, so the last one still carries the
    // placeholder of the witness it settled; the tree has to end on the values it records.
    if settled > 0
        && let Err(error) = refresh_target(&probe.target, library.as_deref(), Path::new("."))
    {
        eprintln!("{error}");
        status = ExitCode::FAILURE;
    }
    println!("{settled} witness(es) settled");
    status
}

/// `nxl settle`: the same round `nxl lock --resettle` runs, for a caller that names the root.
///
/// The values a build settles go stale when the tree they derive from moves, and a build is
/// what measures them; there is no second rule to state here, so the command is that round.
pub(crate) fn settle(paths: &[PathBuf], root: &Path) -> ExitCode {
    lock(paths, Some(root), false, false, false, true)
}

#[cfg(test)]
mod tests {
    use super::{FetchIds, kind_of_node, reported_node};

    #[test]
    fn a_fetch_is_recorded_where_its_reader_looks() {
        // The compiler fills a fetch from `nar_hash` and a settled value from `value`, so a
        // node named by a fetch has to be written as the source answer it is.
        let fetches: FetchIds = ["demo.src".to_string()].into();
        assert_eq!(kind_of_node(&fetches, "demo.src"), nxl_lock::Kind::Url);
        assert_eq!(
            kind_of_node(&fetches, "demo.npmDepsHash"),
            nxl_lock::Kind::Settled
        );
        assert_eq!(
            kind_of_node(&FetchIds::new(), "demo.src"),
            nxl_lock::Kind::Settled
        );
    }

    #[test]
    fn a_message_names_the_witness_when_the_value_has_one() {
        let message = "`cargo` is not in nxl.lock; run `nxl lock` to settle it";
        assert_eq!(
            reported_node(message, "p"),
            Some(("cargo".to_string(), "cargo".to_string()))
        );
    }

    #[test]
    fn a_message_names_the_attribute_when_the_value_has_no_witness() {
        let message = "`p.cargoHash` is not in nxl.lock; run `nxl lock` to settle it";
        assert_eq!(
            reported_node(message, "p"),
            Some(("p.cargoHash".to_string(), "cargoHash".to_string()))
        );
    }

    #[test]
    fn a_message_that_names_nothing_is_not_a_witness() {
        assert_eq!(reported_node("the build failed", "p"), None);
    }
}
