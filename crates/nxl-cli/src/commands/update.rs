//! `nxl update`: what a bump of every tracked source would change.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use nxl_driver as tree;

use super::{absent_exit, default_library};

pub(crate) fn update(paths: &[PathBuf], root: Option<&Path>, dry_run: bool) -> ExitCode {
    if let Some(status) = absent_exit(paths) {
        return status;
    }
    let library = default_library();
    let resolver = nxl_update::git::Git::new();
    let mut pending = 0usize;
    let mut refreshed = 0usize;
    let mut status = ExitCode::SUCCESS;
    for source in tree::collect(paths) {
        let compiled = tree::compile(&source, library.as_deref());
        if compiled.has_errors() {
            continue;
        }
        let lock = nxl_lock::Lockfile::beside(&source);
        let context = nxl_update::Context::new(&resolver).with_lock(&lock);
        let changes = nxl_update::plan_with(&compiled.file, &source, &context);
        let moving = super::hashes::moved(&changes);
        // Every measurement is read before anything is written: the write rewrites the lock
        // the plan was made against, and a hash measured afterwards would be measured twice.
        let plan = super::hashes::planned(&compiled.file, &source, &lock, &moving, &changes);
        let (hashes, unmeasured) = if dry_run {
            (std::collections::BTreeMap::new(), Vec::new())
        } else {
            super::hashes::refresh(&plan.targets)
        };
        let to_measure = super::hashes::to_measure(&compiled.file, &source, &lock, &moving);
        for (id, reason) in plan.skipped.iter().chain(&unmeasured) {
            println!("{}: `{id}`: {reason}", source.display());
        }
        if dry_run {
            for target in &plan.targets {
                let pinned = target.pairing.as_deref().unwrap_or("its source");
                println!(
                    "{}: `{}`: its hash follows {pinned}",
                    source.display(),
                    target.fetch.id()
                );
            }
            for id in &to_measure {
                println!("{}: `{id}`: a build measures it again", source.display());
            }
        }
        for change in &changes {
            let name = change.tracked.attribute.clone().unwrap_or_default();
            match &change.answer {
                nxl_update::Answer::UpToDate => {}
                nxl_update::Answer::Move(answer) => {
                    pending += 1;
                    println!(
                        "{}: {}.{name}: {} -> {answer}",
                        source.display(),
                        change.tracked.package,
                        change.tracked.literal
                    );
                }
                nxl_update::Answer::Frozen => {}
                nxl_update::Answer::Unsupported(provider) => {
                    // The verdict is the run's: a tree the updater cannot read is not one it
                    // checked and left alone.
                    status = ExitCode::FAILURE;
                    println!(
                        "{}: {}.{name}: `{provider}` is not a provider this compiler reads",
                        source.display(),
                        change.tracked.package
                    )
                }
                nxl_update::Answer::Needs(what) => {
                    println!(
                        "{}: {}.{name}: needs {what}",
                        source.display(),
                        change.tracked.package
                    )
                }
                nxl_update::Answer::Failed(reason) => {
                    // A provider that cannot answer is not "nothing to do": a run that hid
                    // it would look current while the tree is not.
                    status = ExitCode::FAILURE;
                    println!(
                        "{}: {}.{name}: {reason}",
                        source.display(),
                        change.tracked.package
                    )
                }
            }
        }
        // A package whose tracked value moves also gets its patch stack classified against
        // the source the move would bring, so a stale patch is a fact rather than a build
        // failure.
        let mut seen: Vec<&str> = Vec::new();
        for change in &changes {
            if !change.is_pending() {
                continue;
            }
            let package = change.tracked.package.as_str();
            if seen.contains(&package) {
                continue;
            }
            seen.push(package);
            let patches = nxl_update::patch::declared(&compiled.file, &source, package);
            if patches.is_empty() {
                continue;
            }
            let Some(source_ref) = changes
                .iter()
                .find(|other| other.tracked.package == package)
                .and_then(|other| other.tracked.source.as_ref())
            else {
                println!(
                    "{}: {package}: patch check: the fetch it sits in is not known",
                    source.display()
                );
                continue;
            };
            let moved =
                changes
                    .iter()
                    .find_map(|other| match (&other.tracked.provider, &other.answer) {
                        (
                            nxl_update::Provider::BranchHead { .. }
                            | nxl_update::Provider::GitBranch { .. },
                            nxl_update::Answer::Move(rev),
                        ) if other.tracked.package == package => Some(rev.clone()),
                        _ => None,
                    });
            let Some(rev) = moved.or_else(|| source_ref.rev.clone()) else {
                println!(
                    "{}: {package}: patch check: the source states no revision",
                    source.display()
                );
                continue;
            };
            match resolver.tree(source_ref, &rev) {
                Ok(directory) => {
                    for (patch, verdict) in nxl_update::patch::report(
                        &patches,
                        &nxl_update::patch::Directory::new(&directory),
                    ) {
                        println!(
                            "{}: {package}: {}: {}",
                            source.display(),
                            patch.display(),
                            verdict.describe()
                        );
                    }
                    let _ = std::fs::remove_dir_all(&directory);
                }
                Err(reason) => println!("{}: {package}: patch check: {reason}", source.display()),
            }
        }
        if !dry_run {
            // Nothing is written for a source whose hashes could not all be measured: a new
            // revision with the old tree's hash is a build that fails for no stated reason.
            if !unmeasured.is_empty() {
                println!(
                    "{}: nothing written; {} hash(es) could not be measured",
                    source.display(),
                    unmeasured.len()
                );
                status = ExitCode::FAILURE;
                continue;
            }
            match nxl_update::apply::apply(&changes, false) {
                Ok(report) => {
                    for (path, answer) in report.rewritten {
                        println!("{}: -> {answer}", path.display());
                    }
                }
                Err(error) => {
                    eprintln!("{}: {error}", source.display());
                    return ExitCode::FAILURE;
                }
            }
            match super::hashes::write(&source, library.as_deref(), &hashes) {
                Ok(report) => {
                    for (id, path, hash) in report.hashed {
                        refreshed += 1;
                        println!("{}: `{id}`: hash -> {hash}", path.display());
                    }
                    for (path, reason) in report.skipped {
                        println!("{}: {reason}", path.display());
                    }
                }
                Err(error) => {
                    eprintln!("{}: {error}", source.display());
                    status = ExitCode::FAILURE;
                    continue;
                }
            }
            // The values a build settles are measured the way `nxl lock --resettle` measures
            // them, which needs the root the probe builds through.
            if !to_measure.is_empty() {
                match root {
                    Some(root) => {
                        let code = super::lock::lock(
                            std::slice::from_ref(&source),
                            Some(root),
                            false,
                            false,
                            false,
                            true,
                        );
                        if code != ExitCode::SUCCESS {
                            status = ExitCode::FAILURE;
                        }
                    }
                    None => {
                        println!(
                            "{}: {} value(s) a build settles follow this bump; pass --root to measure them again",
                            source.display(),
                            to_measure.len()
                        );
                    }
                }
            }
        }
    }
    if refreshed > 0 {
        println!("{refreshed} hash(es) refreshed");
    }
    // What happened, not what would: a run without `--dry-run` wrote what it found.
    let tense = if dry_run { "would move" } else { "moved" };
    println!("{pending} value(s) {tense}");
    status
}
