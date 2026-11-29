//! The source hashes a bump carries with it.
//!
//! `nxl update` moves a revision, and two kinds of recorded answer belong to it: the hash that
//! pins the tree a fetch names, and the values only a build produces (a vendored dependency
//! tree). The first is measured by building the fetcher itself, the second by building the
//! package — the same round `nxl lock --resettle` runs.
//!
//! A recorded answer states what it was measured against: the revision of its source, or the
//! fingerprint of the sources a settled value derives from. That is what says whether an
//! answer belongs to another tree, so a value an earlier run left stale is found without a
//! second bump.

use std::collections::BTreeMap;
use std::path::Path;

use nxl_syntax::ast;
use nxl_update::apply::Report;
use nxl_update::source::{self, Target};
use nxl_update::{Answer, Change};

/// The hashes a plan moves, and the fetches whose record it could not read.
#[derive(Default)]
pub(crate) struct Planned {
    pub targets: Vec<Target>,
    pub skipped: Vec<(String, String)>,
}

/// The packages a plan moves a tracked value in.
pub(crate) fn moved(changes: &[Change]) -> Vec<String> {
    changes
        .iter()
        .filter(|change| change.is_pending())
        .map(|change| change.tracked.package.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The fetches whose recorded hash no longer belongs to the tree they pin.
///
/// The answer the plan would write is handed in, so the revision read here is the one
/// `--apply` writes rather than the one the source still holds.
pub(crate) fn planned(
    file: &ast::File,
    path: &Path,
    lock: &nxl_lock::Lockfile,
    moving: &[String],
    changes: &[Change],
) -> Planned {
    let answers: BTreeMap<String, String> = changes
        .iter()
        .filter_map(|change| match &change.answer {
            Answer::Move(answer) => {
                Some((nxl_update::apply::lock_id(&change.tracked), answer.clone()))
            }
            _ => None,
        })
        .collect();
    let planned = source::planned(file, path, lock, &answers);
    let mut out = Planned {
        skipped: planned.skipped,
        ..Planned::default()
    };
    for target in planned.targets {
        let id = target.fetch.id();
        // A recorded answer that pairs with exactly what the fetch states now pins this tree.
        if lock.pairing(&id) == target.pairing.as_deref() {
            continue;
        }
        // A lock written before answers were paired still has one witness: the package moved
        // in this run.
        if lock.pairing(&id).is_none() && !moving.contains(&target.fetch.package) {
            continue;
        }
        out.targets.push(target);
    }
    out
}

/// The hash each moved tree has now, and the fetches this could not measure.
pub(crate) fn refresh(targets: &[Target]) -> (BTreeMap<String, String>, Vec<(String, String)>) {
    let mut hashes = BTreeMap::new();
    let mut skipped = Vec::new();
    for target in targets {
        match hash(target) {
            Ok(Some(hash)) => {
                hashes.insert(target.fetch.id(), hash);
            }
            Ok(None) => {}
            Err(reason) => skipped.push((target.fetch.id(), reason)),
        }
    }
    (hashes, skipped)
}

/// The tree the fetch pins, hashed; `None` when the recorded hash is already that tree.
///
/// The fetcher is asked with the placeholder hash, so the tree is fetched and the failure
/// states the hash it has; the recorded hash is compared against that answer rather than
/// handed to the build, which would answer from the store without looking.
fn hash(target: &Target) -> Result<Option<String>, String> {
    let hash = source::nar_hash(&target.fetcher)?;
    if target.recorded.as_deref() == Some(hash.as_str()) {
        return Ok(None);
    }
    Ok(Some(hash))
}

/// The witnesses a build settles again, by node id.
///
/// A package the plan moves re-measures all of them: the tree they derive from moved. A
/// package the plan leaves alone re-measures the ones whose recorded fingerprint is not the
/// one its sources have now, which is a value an earlier run left behind.
pub(crate) fn to_measure(
    file: &ast::File,
    path: &Path,
    lock: &nxl_lock::Lockfile,
    moving: &[String],
) -> Vec<String> {
    let mut ids = Vec::new();
    for (package, id) in source::build_settled(file, path) {
        if moving.contains(&package) {
            ids.push(id);
            continue;
        }
        // A fingerprint the previous compiler wrote (`sha256:<hex>`) says nothing this one can
        // compare, so the value waits for a bump, and its first re-measure writes the new form.
        let Some(paired) = lock
            .pairing(&id)
            .filter(|paired| !paired.starts_with("sha256:"))
        else {
            continue;
        };
        if paired != source::fingerprint(lock, &package) {
            ids.push(id);
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

/// Writes the hashes into the tree the plan left, where each fetch records them.
///
/// The file is read again so the positions are the ones a rewrite wrote: an `@inline` revision
/// earlier in the file moves every span after it.
pub(crate) fn write(
    source_path: &Path,
    library: Option<&Path>,
    hashes: &BTreeMap<String, String>,
) -> std::io::Result<Report> {
    if hashes.is_empty() {
        return Ok(Report::default());
    }
    let compiled = nxl_driver::compile(source_path, library);
    let lock = nxl_lock::Lockfile::beside(source_path);
    let after = source::planned(&compiled.file, source_path, &lock, &BTreeMap::new());
    let writing: Vec<(Target, String)> = after
        .targets
        .into_iter()
        .filter_map(|target| {
            hashes
                .get(&target.fetch.id())
                .map(|hash| (target, hash.clone()))
        })
        .collect();
    nxl_update::apply::refresh_hashes(&writing)
}
