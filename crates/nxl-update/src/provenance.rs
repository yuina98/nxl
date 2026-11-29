//! Where a tracked value and a fetched source sit in their source: the position a lock
//! records and `nxl why` prints.
//!
//! A reader opens the lock to find the line that asked for the value, so the line has to come
//! from the value itself and has to be absent rather than wrong when it cannot be found. A
//! position with no source — `Span::builtin` — reads as line 1 of whatever file it is paired
//! with, which is why neither shape is trusted without the text behind it.

use std::collections::BTreeSet;
use std::path::Path;

use nxl_diagnostics::Span;
use nxl_syntax::ast;

use crate::Tracked;

/// The 1-based line the value is written on, when its span names a position in a file that
/// can be read.
pub fn line_of(tracked: &Tracked) -> Option<u32> {
    // A `track(…)` call keeps the literal's span apart from the call's, so either one names
    // the place; a settled value has only one span for both.
    line_at(&tracked.literal_span).or_else(|| line_at(&tracked.span))
}

fn line_at(span: &Span) -> Option<u32> {
    // `<builtin>` is where a value a pass made up claims to be, and it is no file to open.
    if span.file() == Path::new("<builtin>") {
        return None;
    }
    let text = std::fs::read_to_string(span.file()).ok()?;
    if span.start as usize > text.len() {
        return None;
    }
    Some(span.line_col(&text).0)
}

/// The provenance recorded for a value: the file, and the line when it is known.
pub fn of(tracked: &Tracked) -> String {
    match line_of(tracked) {
        Some(line) => format!("{}:{line}", tracked.file.display()),
        // Naming the file alone still sends a reader to the right place; `:1` would send them
        // to a line that did not ask for anything.
        None => tracked.file.display().to_string(),
    }
}

/// The provenance a fetch records: the `hash = …` line when the file states one, because
/// that line holds the value, and the call's first line otherwise, because the lock holds a
/// hash the file does not write.
pub fn of_fetch(fetch: &crate::scan::Fetch) -> String {
    let span = fetch.hash_span.as_ref().unwrap_or(&fetch.span);
    match line_at(span) {
        Some(line) => format!("{}:{line}", span.file().display()),
        None => span.file().display().to_string(),
    }
}

/// What refreshing the provenance of one file's lock did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Refreshed {
    /// The nodes whose recorded position changed.
    pub changed: Vec<String>,
    /// The position each of those nodes now records, so a writer can patch the lines of a
    /// lock whose other keys this compiler does not model.
    pub positions: std::collections::BTreeMap<String, String>,
    /// The settled nodes the source states no `fromBuild` for, which are left as they are.
    pub unmatched: Vec<String>,
    /// The source nodes the file states no fetch for, which are left as they are.
    pub unmatched_sources: Vec<String>,
}

/// Rewrites the position of every settled node and every source node the file states,
/// reading the source rather than building it. A node whose value no longer sits in the file
/// keeps what it has: only a person can decide what became of it.
pub fn refresh(file: &ast::File, source: &Path, lock: &mut nxl_lock::Lockfile) -> Refreshed {
    let mut report = Refreshed::default();
    let mut matched = BTreeSet::new();
    let scanned = crate::scan::scanned(file, source);
    // Every tracked value the lock records a node for: a version, a commit and a settled
    // value all sit on the line that asked for them.
    for tracked in &scanned.values {
        let id = crate::apply::lock_id(tracked);
        let Some(node) = lock.nodes.get_mut(&id) else {
            continue;
        };
        matched.insert(id.clone());
        let provenance = of(tracked);
        if node.provenance.as_deref() == Some(provenance.as_str()) {
            continue;
        }
        report.positions.insert(id.clone(), provenance.clone());
        node.provenance = Some(provenance);
        report.changed.push(id);
    }
    let mut matched_sources = BTreeSet::new();
    for fetch in &scanned.fetches {
        let id = fetch.id();
        let Some(node) = lock.nodes.get_mut(&id) else {
            continue;
        };
        // A value the fetch's own record settles names its node by the field it sits in, and
        // the pass above has recorded that line already.
        if matched.contains(&id) {
            continue;
        }
        matched_sources.insert(id.clone());
        let provenance = of_fetch(fetch);
        if node.provenance.as_deref() == Some(provenance.as_str()) {
            continue;
        }
        report.positions.insert(id.clone(), provenance.clone());
        node.provenance = Some(provenance);
        report.changed.push(id);
    }
    report.unmatched = lock
        .nodes
        .iter()
        .filter(|(id, node)| {
            matches!(
                node.kind,
                Some(nxl_lock::Kind::Settled | nxl_lock::Kind::Revision)
            ) && !matched.contains(*id)
        })
        .map(|(id, _)| id.clone())
        .collect();
    report.unmatched_sources = lock
        .nodes
        .iter()
        .filter(|(id, node)| is_source(node) && !matched_sources.contains(*id))
        .map(|(id, _)| id.clone())
        .collect();
    report
}

/// Whether a node records the nar hash of a fetched source.
fn is_source(node: &nxl_lock::Node) -> bool {
    node.nar_hash.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::{Provider, fixtures::parse_file};

    fn scratch(name: &str, text: &str) -> (PathBuf, PathBuf) {
        let directory =
            std::env::temp_dir().join(format!("nxl-prov-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp dir");
        let file = directory.join("default.nxl");
        std::fs::write(&file, text).expect("writes");
        (directory, file)
    }

    /// The one settled value a source states, with its span read from the text it sits in.
    fn settled(name: &str, text: &str) -> (PathBuf, PathBuf, Tracked) {
        let (directory, file) = scratch(name, text);
        let parsed = nxl_syntax::parse(text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let lower = nxl_syntax::lower(parsed.syntax(), Arc::new(file.clone()));
        let found = crate::scan::collect(&lower.file, &file)
            .into_iter()
            .find(|value| value.provider == Provider::Settle)
            .expect("a settled value");
        (directory, file, found)
    }

    #[test]
    fn a_settled_value_names_the_line_of_the_from_build() {
        let text = "package demo<Sys: BuildEnv> {\n  version = \"1\"\n  src = Sys.buildNpmPackage({ npmDepsHash = fromBuild })\n}\n";
        let (directory, _, tracked) = settled("build-call", text);
        assert_eq!(
            of(&tracked),
            format!("{}:3", tracked.file.display()),
            "{tracked:#?}"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_value_in_a_let_record_names_its_own_line() {
        let text = "package demo<Sys: BuildEnv> {\n  let source = Sys.buildNpmPackage {\n    pname = \"demo\"\n    npmDepsHash = fromBuild\n  }\n  src = source\n}\n";
        let (directory, _, tracked) = settled("let-record", text);
        assert_eq!(of(&tracked), format!("{}:4", tracked.file.display()));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_value_in_a_build_section_names_its_own_line() {
        let text = "package demo<Sys: BuildEnv> {\n  build {\n    source = Sys.fetchurl {\n      hash = fromBuild\n    }\n  }\n}\n";
        let (directory, _, tracked) = settled("build-section", text);
        assert_eq!(of(&tracked), format!("{}:4", tracked.file.display()));
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// The one source a file states, with its spans read from the text it sits in.
    fn source(name: &str, text: &str) -> (PathBuf, PathBuf, crate::scan::Fetch) {
        let (directory, file) = scratch(name, text);
        let parsed = nxl_syntax::parse(text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let lower = nxl_syntax::lower(parsed.syntax(), Arc::new(file.clone()));
        let found = crate::scan::scanned(&lower.file, &file)
            .fetches
            .into_iter()
            .find(|fetch| fetch.source.is_some())
            .expect("a fetch");
        (directory, file, found)
    }

    const FETCH_PACKAGE: &str = "package demo<Sys: BuildEnv> {\n  let archive = fetchGitHub {\n    owner = \"o\"\n    repo = \"r\"\n    rev = track(\"0000000000000000000000000000000000000000\") {\n      provider = githubBranchHead { owner = \"o\", repo = \"r\", branch = \"main\" }\n    }\n    hash = \"sha256-AAAA\"\n  }\n  src = archive\n}\n";

    #[test]
    fn a_source_records_the_line_of_the_hash_it_states() {
        let (directory, _, fetch) = source("fetch-hash", FETCH_PACKAGE);
        assert_eq!(
            of_fetch(&fetch),
            format!("{}:8", fetch.span.file().display())
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_source_that_writes_no_hash_records_the_line_of_its_call() {
        // The lock holds a hash the file does not write, so the call is the place a reader
        // opens: it names what was asked for.
        let text = "package demo<Sys: BuildEnv> {\n  let archive = fetchGitHub {\n    owner = \"o\"\n    repo = \"r\"\n    rev = \"0000000000000000000000000000000000000000\"\n  }\n  src = archive\n}\n";
        let (directory, _, fetch) = source("fetch-call", text);
        assert_eq!(
            of_fetch(&fetch),
            format!("{}:2", fetch.span.file().display())
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_refresh_moves_a_stale_source_position_and_keeps_a_node_with_no_fetch() {
        let (directory, file) = scratch("refresh-source", FETCH_PACKAGE);
        let parsed = nxl_syntax::parse(FETCH_PACKAGE);
        let lower = nxl_syntax::lower(parsed.syntax(), Arc::new(file.clone()));
        let mut lock = nxl_lock::Lockfile::parse(&format!(
            "version = 2\n\n[nodes.\"demo.archive\"]\ntype = \"github\"\nnar_hash = \"sha256-AAAA\"\nprovenance = \"{}:1\"\n\n[nodes.\"demo.gone\"]\ntype = \"url\"\nnar_hash = \"sha256-BBBB\"\nprovenance = \"{}:1\"\n",
            file.display(),
            file.display()
        ))
        .expect("a lock");
        let report = refresh(&lower.file, &file, &mut lock);
        assert_eq!(report.changed, vec!["demo.archive".to_string()]);
        assert_eq!(report.unmatched_sources, vec!["demo.gone".to_string()]);
        assert_eq!(
            lock.nodes["demo.archive"].provenance,
            Some(format!("{}:8", file.display()))
        );
        // The hash is what the node holds; a refresh reads the source alone.
        assert_eq!(
            lock.nodes["demo.archive"].nar_hash.as_deref(),
            Some("sha256-AAAA")
        );
        assert_eq!(
            lock.nodes["demo.gone"].provenance,
            Some(format!("{}:1", file.display()))
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_position_no_file_backs_names_no_line() {
        let (directory, _, mut tracked) = settled(
            "builtin",
            "package demo<Sys: BuildEnv> {\n  src = Sys.buildNpmPackage({ npmDepsHash = fromBuild })\n}\n",
        );
        tracked.literal_span = Span::builtin();
        tracked.span = Span::builtin();
        assert_eq!(line_of(&tracked), None);
        assert_eq!(of(&tracked), tracked.file.display().to_string());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_refresh_moves_a_stale_position_and_keeps_an_unmatched_node() {
        let text = "package demo<Sys: BuildEnv> {\n  version = \"1\"\n  src = Sys.buildNpmPackage({ npmDepsHash = fromBuild })\n}\n";
        let (directory, file) = scratch("refresh", text);
        let parsed = nxl_syntax::parse(text);
        let lower = nxl_syntax::lower(parsed.syntax(), Arc::new(file.clone()));
        let mut lock = nxl_lock::Lockfile::default();
        let stale = Some(format!("{}:1", file.display()));
        lock.record(
            "demo.npmDepsHash",
            nxl_lock::Kind::Settled,
            "sha256-AAAA",
            stale,
        );
        lock.record("demo.gone", nxl_lock::Kind::Settled, "sha256-BBBB", None);
        let report = refresh(&lower.file, &file, &mut lock);
        assert_eq!(report.changed, vec!["demo.npmDepsHash".to_string()]);
        assert_eq!(report.unmatched, vec!["demo.gone".to_string()]);
        assert_eq!(
            lock.nodes["demo.npmDepsHash"].provenance,
            Some(format!("{}:3", file.display()))
        );
        // The value is not what a refresh touches.
        assert_eq!(
            lock.nodes["demo.npmDepsHash"].value.as_deref(),
            Some("sha256-AAAA")
        );
        assert_eq!(lock.nodes["demo.gone"].provenance, None);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_fixture_lock_that_already_names_the_line_is_left_alone() {
        let text = "package demo<Sys: BuildEnv> {\n  src = Sys.buildNpmPackage({ npmDepsHash = fromBuild })\n}\n";
        let (directory, file) = scratch("current", text);
        let parsed = nxl_syntax::parse(text);
        let lower = nxl_syntax::lower(parsed.syntax(), Arc::new(file.clone()));
        let mut lock = nxl_lock::Lockfile::default();
        lock.record(
            "demo.npmDepsHash",
            nxl_lock::Kind::Settled,
            "sha256-AAAA",
            Some(format!("{}:2", file.display())),
        );
        let report = refresh(&lower.file, &file, &mut lock);
        assert!(report.changed.is_empty(), "{report:?}");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_settlement_writes_the_line_into_the_lock() {
        // The writer `nxl lock` and `nxl settle` share, so the value arrives the way a build
        // hands it over rather than from a lock a person wrote.
        let text = "package demo<Sys: BuildEnv> {\n  let source = Sys.buildNpmPackage {\n    npmDepsHash = fromBuild\n  }\n  src = source\n}\n";
        let (directory, file, tracked) = settled("apply", text);
        let change = crate::Change {
            tracked,
            answer: crate::Answer::Move("sha256-AAAA".into()),
        };
        crate::apply::apply(&[change], false).expect("applies");
        let lock = std::fs::read_to_string(directory.join(nxl_lock::FILE_NAME)).expect("reads");
        assert!(
            lock.contains(&format!("provenance = \"{}:3\"", file.display())),
            "{lock}"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_stale_path_is_not_a_file_to_read() {
        let tracked = Tracked {
            package: "demo".into(),
            witness: None,
            attribute: Some("npmDepsHash".into()),
            literal: "fromBuild".into(),
            source: None,
            inline: false,
            frozen: false,
            provider: Provider::Settle,
            span: Span::new(Arc::new(PathBuf::from("/nonexistent/x.nxl")), 40, 49),
            literal_span: Span::new(Arc::new(PathBuf::from("/nonexistent/x.nxl")), 40, 49),
            file: PathBuf::from("/nonexistent/x.nxl"),
        };
        assert_eq!(of(&tracked), "/nonexistent/x.nxl");
    }
}
