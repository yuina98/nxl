//! Applying a plan: the lock for a settled value, the source for an inline one.
//!
//! An `@inline` value is written where it stands — the source is the record of it. Everything
//! else goes into `nxl.lock` beside the package, so a bump touches that package and nothing
//! else. A commit is answered like a version, and the compiler takes the product's `rev` from
//! the lock, so an update kept there is one the build makes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nxl_syntax::ast;

use crate::{Answer, Change, Provider, Tracked};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The values written into a source file.
    pub rewritten: Vec<(PathBuf, String)>,
    /// The hash written into a source file, by the node it belongs to.
    pub hashed: Vec<(String, PathBuf, String)>,
    /// The lock nodes written, by file.
    pub locked: BTreeMap<PathBuf, Vec<String>>,
    /// The changes that were skipped, with the reason.
    pub skipped: Vec<(PathBuf, String)>,
}

/// Applies every pending change. `dry_run` reports what would happen without writing.
pub fn apply(changes: &[Change], dry_run: bool) -> std::io::Result<Report> {
    let mut report = Report::default();
    // Group the lock writes by the file they belong to: one lock file per package directory.
    let mut locks: BTreeMap<PathBuf, nxl_lock::Lockfile> = BTreeMap::new();
    for change in changes {
        let Answer::Move(answer) = &change.answer else {
            continue;
        };
        let tracked = &change.tracked;
        if tracked.frozen {
            report.skipped.push((
                tracked.file.clone(),
                format!("{} is frozen", tracked.literal),
            ));
            continue;
        }
        if tracked.inline {
            if !dry_run {
                rewrite_literal(tracked, answer)?;
            }
            report
                .rewritten
                .push((tracked.file.clone(), answer.clone()));
        } else {
            let id = lock_id(tracked);
            let lock = locks
                .entry(lock_directory(&tracked.file))
                .or_insert_with(|| nxl_lock::Lockfile::beside(&tracked.file));
            lock.record(
                id.clone(),
                kind_of(tracked),
                answer.clone(),
                Some(provenance(tracked)),
            );
            report
                .locked
                .entry(lock_directory(&tracked.file))
                .or_default()
                .push(id);
        }
    }
    if dry_run {
        return Ok(report);
    }
    for (directory, lock) in locks {
        lock.write_in(&directory)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
    }
    Ok(report)
}

/// The node a tracked value is recorded under: the id an `@witness` names, or
/// `<package>.<binding>` when the value states none. The compiler asks for the same id.
pub fn lock_id(tracked: &Tracked) -> String {
    if let Some(id) = &tracked.witness {
        return id.clone();
    }
    match &tracked.attribute {
        Some(attribute) => nxl_lock::node_id(&tracked.package, attribute),
        None => tracked.package.clone(),
    }
}

/// Whether the value's answer is a commit rather than a version.
///
/// A branch's head is a commit, and a commit is forty hex digits, which no version is; a
/// provider this crate has not seen answers with a literal that says which it is.
pub fn answers_a_commit(tracked: &Tracked) -> bool {
    matches!(
        tracked.provider,
        Provider::BranchHead { .. } | Provider::GitBranch { .. }
    ) || (tracked.literal.len() == 40 && tracked.literal.chars().all(|c| c.is_ascii_hexdigit()))
}

fn kind_of(tracked: &Tracked) -> nxl_lock::Kind {
    if answers_a_commit(tracked) {
        nxl_lock::Kind::Revision
    } else {
        nxl_lock::Kind::Settled
    }
}

fn provenance(tracked: &Tracked) -> String {
    // The span holds a byte offset; a lock a person reads names the line.
    crate::provenance::of(tracked)
}

/// Replaces the literal in the source, keeping everything around it.
fn rewrite_literal(tracked: &Tracked, answer: &str) -> std::io::Result<()> {
    let text = std::fs::read_to_string(&tracked.file)?;
    let start = tracked.literal_span.start as usize;
    let end = tracked.literal_span.end as usize;
    if end > text.len() {
        return Err(std::io::Error::other("the span is outside the file"));
    }
    let mut updated = String::with_capacity(text.len());
    updated.push_str(&text[..start]);
    updated.push_str(&format!("\"{answer}\""));
    updated.push_str(&text[end..]);
    std::fs::write(&tracked.file, updated)
}

/// Removes the hash each fetch writes, so the lock beside the package holds it instead.
///
/// The field, and the `@inline` that said the source is the pin, are cut from the text; every
/// other byte of the file is left as it was. Answers how many fetches it emptied.
pub fn remove_hashes(file: &ast::File, source: &Path) -> std::io::Result<usize> {
    let text = std::fs::read_to_string(source)?;
    let mut edits: Vec<(usize, usize, &'static str)> = Vec::new();
    let mut emptied = 0usize;
    for fetch in crate::scan::scanned(file, source).fetches {
        if fetch.hash_text.is_none() {
            continue;
        }
        let Some(span) = &fetch.hash_span else {
            continue;
        };
        edits.push(entry_cut(&text, span.start as usize, span.end as usize));
        if let Some(cut) = inline_cut(&text, fetch.span.start as usize) {
            edits.push(cut);
        }
        emptied += 1;
    }
    if edits.is_empty() {
        return Ok(0);
    }
    let mut updated = text;
    edits.sort_by(|left, right| right.0.cmp(&left.0));
    for (start, end, replacement) in edits {
        if start <= end && end <= updated.len() {
            updated.replace_range(start..end, replacement);
        }
    }
    std::fs::write(source, updated)?;
    Ok(emptied)
}

/// The range one record entry occupies, found by walking back from its value to the key.
///
/// The entry takes its whole line when it has the line to itself, and the entry with the
/// whitespace and separator around it when it shares the line with others.
fn entry_cut(text: &str, value_start: usize, value_end: usize) -> (usize, usize, &'static str) {
    let start = key_start(text, value_start);
    let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
    let line_end = text[value_end..]
        .find('\n')
        .map_or(text.len(), |index| value_end + index + 1);
    let before = &text[line_start..start];
    let after = text[value_end..line_end].trim();
    if before.trim().is_empty() && (after.is_empty() || after == ",") {
        return (line_start, line_end, "");
    }
    let mut from = start;
    while from > line_start && matches!(text.as_bytes()[from - 1], b' ' | b'\t') {
        from -= 1;
    }
    // The separator to drop is the one after the entry, unless the entry ends the record, in
    // which case it is the one before it: `{ a = 1, hash = "x" }` loses its comma, and
    // `{ hash = "x", a = 1 }` loses the one that follows the entry.
    let mut to = value_end;
    let mut followed = false;
    for (index, character) in text[value_end..].char_indices() {
        match character {
            ' ' | '\t' => {}
            ',' => {
                to = value_end + index + 1;
                followed = true;
                break;
            }
            _ => break,
        }
    }
    if !followed && from > line_start && text.as_bytes()[from - 1] == b',' {
        from -= 1;
        while from > line_start && matches!(text.as_bytes()[from - 1], b' ' | b'\t') {
            from -= 1;
        }
    }
    (from, to, "")
}

/// Where the key of the entry whose value starts here begins: `key = value`, a dotted key and
/// a quoted one included.
fn key_start(text: &str, value_start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut start = value_start;
    let skip = |start: &mut usize, allowed: &[u8]| {
        while *start > 0 && allowed.contains(&bytes[*start - 1]) {
            *start -= 1;
        }
    };
    skip(&mut start, b" \t");
    if start > 0 && bytes[start - 1] == b'=' {
        start -= 1;
    }
    skip(&mut start, b" \t");
    if start > 0 && bytes[start - 1] == b'"' {
        start -= 1;
        while start > 0 && bytes[start - 1] != b'"' {
            start -= 1;
        }
        if start > 0 {
            start -= 1;
        }
    } else {
        while start > 0
            && (bytes[start - 1].is_ascii_alphanumeric()
                || matches!(bytes[start - 1], b'_' | b'-' | b'.'))
        {
            start -= 1;
        }
    }
    start
}

/// The range `@inline` occupies in front of a call, when the call carries one.
fn inline_cut(text: &str, call_start: usize) -> Option<(usize, usize, &'static str)> {
    let before = &text[..call_start];
    let head = before
        .trim_end_matches([' ', '\t'])
        .strip_suffix("@inline")?;
    Some((head.trim_end().len(), call_start, " "))
}

/// Writes the hash that pins each refreshed tree, where the fetch records it: the source's
/// own literal when the fetch writes one, and the lock's node when it does not.
pub fn refresh_hashes(hashes: &[(crate::source::Target, String)]) -> std::io::Result<Report> {
    let mut report = Report::default();
    for (target, hash) in hashes {
        let file = target.fetch.span.file().to_path_buf();
        // A hash the source writes as an expression is the file's own, not a literal this can
        // replace: the tree it pins is still the old one, and saying so is all there is to do.
        if target.fetch.hash_span.is_some() && target.fetch.hash_text.is_none() {
            report.skipped.push((
                file,
                format!("`{}` writes its hash as an expression", target.fetch.id()),
            ));
            continue;
        }
        if target.fetch.hash_text.is_some() {
            rewrite_hash(target, hash)?;
            report.hashed.push((target.fetch.id(), file, hash.clone()));
            continue;
        }
        let directory = lock_directory(&file);
        let mut lock = nxl_lock::Lockfile::beside(&file);
        let id = target.fetch.id();
        lock.record(
            id.clone(),
            nxl_lock::Kind::Url,
            hash.clone(),
            Some(crate::provenance::of_fetch(&target.fetch)),
        );
        lock.pair(&id, target.pairing.clone());
        lock.write_in(&directory)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        report.locked.entry(directory).or_default().push(id.clone());
        report.hashed.push((id, file, hash.clone()));
    }
    Ok(report)
}

/// Replaces the hash the source writes, keeping everything around it.
fn rewrite_hash(target: &crate::source::Target, hash: &str) -> std::io::Result<()> {
    let file = target.fetch.span.file();
    let text = std::fs::read_to_string(file)?;
    let Some(span) = &target.fetch.hash_span else {
        return Err(std::io::Error::other("the hash is not written"));
    };
    let (start, end) = (span.start as usize, span.end as usize);
    if end > text.len() || start > end {
        return Err(std::io::Error::other("the span is outside the file"));
    }
    // Only a string literal is a hash this can rewrite; the caller checked as much, and the
    // text is read again here so a span that moved is refused rather than cut into.
    let written = &text[start..end];
    if !(written.starts_with('"') && written.ends_with('"')) {
        return Err(std::io::Error::other(format!(
            "`{}` writes its hash as `{written}`, not as a literal",
            target.fetch.id()
        )));
    }
    let mut updated = String::with_capacity(text.len());
    updated.push_str(&text[..start]);
    updated.push_str(&format!("\"{hash}\""));
    updated.push_str(&text[end..]);
    std::fs::write(file, updated)
}

fn lock_directory(file: &Path) -> PathBuf {
    file.parent().unwrap_or(Path::new(".")).to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Repository, Tracked};
    use nxl_diagnostics::Span;
    use std::sync::Arc;

    /// A tracked version: the provider answers with a version, which the lock keeps unless the
    /// value is written `@inline`.
    fn tracked(inline: bool) -> Tracked {
        Tracked {
            package: "demo".into(),
            witness: None,
            attribute: Some("version".into()),
            literal: "1.0".into(),
            source: None,
            inline,
            frozen: false,
            provider: Provider::Releases {
                repository: Repository {
                    host: None,
                    owner: "o".into(),
                    repo: "r".into(),
                },
            },
            span: Span::builtin(),
            literal_span: Span::builtin(),
            file: PathBuf::from("pkg.nxl"),
        }
    }

    /// A tracked commit: the branch's head, sitting on the fetch's `rev`.
    fn revision() -> Tracked {
        Tracked {
            package: "demo".into(),
            witness: None,
            attribute: Some("rev".into()),
            literal: "0".repeat(40),
            source: None,
            inline: false,
            frozen: false,
            provider: Provider::BranchHead {
                repository: Repository {
                    host: None,
                    owner: "o".into(),
                    repo: "r".into(),
                },
                branch: "main".into(),
            },
            span: Span::builtin(),
            literal_span: Span::builtin(),
            file: PathBuf::from("pkg.nxl"),
        }
    }

    /// A file of its own for one test, since applying writes where the span says.
    fn scratch(name: &str, text: &str) -> (PathBuf, PathBuf) {
        let directory =
            std::env::temp_dir().join(format!("nxl-apply-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp dir");
        let file = directory.join("pkg.nxl");
        std::fs::write(&file, text).expect("writes");
        (directory, file)
    }

    /// The same value, with its span pointing at the literal inside `text` and its file.
    fn pointed_at(mut value: Tracked, file: &Path, text: &str) -> Tracked {
        let literal = format!("\"{}\"", value.literal);
        let start = text.find(&literal).expect("the literal is in the file") as u32;
        value.file = file.to_path_buf();
        value.literal_span = Span::new(
            Arc::new(file.to_path_buf()),
            start,
            start + literal.len() as u32,
        );
        value
    }

    #[test]
    fn a_lock_node_is_named_after_the_package_and_the_attribute() {
        assert_eq!(lock_id(&tracked(false)), "demo.version");
    }

    #[test]
    fn a_commit_is_recorded_as_a_revision() {
        assert_eq!(kind_of(&revision()), nxl_lock::Kind::Revision);
        assert_eq!(kind_of(&tracked(false)), nxl_lock::Kind::Settled);
    }

    #[test]
    fn a_branch_head_answers_with_a_commit_whatever_the_literal_says() {
        // The provider is the fact, not the shape of the literal it starts from: `githubBranchHead`
        // hands back a commit even when the declaration still holds a version.
        let mut value = tracked(false);
        value.provider = revision().provider;
        assert!(answers_a_commit(&value));
        assert_eq!(kind_of(&value), nxl_lock::Kind::Revision);
        assert!(!answers_a_commit(&tracked(false)));
    }

    #[test]
    fn a_dry_run_writes_nothing() {
        let change = Change {
            tracked: tracked(true),
            answer: Answer::Move("2.0".into()),
        };
        let report = apply(&[change], true).expect("plans");
        assert_eq!(report.rewritten.len(), 1);
        assert!(report.locked.is_empty());
    }

    #[test]
    fn an_inline_value_is_rewritten_in_place() {
        let text = "package demo<Sys: BuildEnv> {\n  meta {\n    version = track(\"1.0\") { provider = p }\n  }\n}\n";
        let (directory, file) = scratch("inline", text);
        let value = pointed_at(tracked(true), &file, text);
        let change = Change {
            tracked: value,
            answer: Answer::Move("2.0".into()),
        };
        let report = apply(&[change], false).expect("applies");
        assert!(report.locked.is_empty(), "{report:?}");
        let updated = std::fs::read_to_string(&file).expect("reads");
        assert!(updated.contains("track(\"2.0\")"), "{updated}");
        assert_eq!(updated.len(), text.len() + "2.0".len() - "1.0".len());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_settled_value_is_written_into_the_lock_beside_it() {
        let text = "package demo<Sys: BuildEnv> {\n  meta { version = track(\"1.0\") { provider = p } }\n}\n";
        let (directory, file) = scratch("lock", text);
        let change = Change {
            tracked: pointed_at(tracked(false), &file, text),
            answer: Answer::Move("2.0".into()),
        };
        let report = apply(&[change], false).expect("applies");
        assert_eq!(report.locked.len(), 1);
        // A version without `@inline` keeps the source as it is.
        assert_eq!(std::fs::read_to_string(&file).expect("reads"), text);
        let lock = std::fs::read_to_string(directory.join(nxl_lock::FILE_NAME)).expect("reads");
        assert!(lock.contains("[nodes.\"demo.version\"]"), "{lock}");
        assert!(lock.contains("value = \"2.0\""), "{lock}");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_revision_without_inline_is_written_into_the_lock() {
        // A commit is answered like a version: without `@inline` the answer is the lock's,
        // and the compiler reads the fetch's `rev` from the node.
        let text = "package demo<Sys: BuildEnv> {\n  meta {\n    src = fetchGitHub({ rev = track(\"0000000000000000000000000000000000000000\") { provider = p } })\n  }\n}\n";
        let (directory, file) = scratch("revision", text);
        let value = pointed_at(revision(), &file, text);
        let change = Change {
            tracked: value,
            answer: Answer::Move("1".repeat(40)),
        };
        let report = apply(&[change], false).expect("applies");
        // The source keeps the commit it stated; the lock holds the answer.
        assert_eq!(std::fs::read_to_string(&file).expect("reads"), text);
        assert!(report.rewritten.is_empty(), "{report:?}");
        assert!(report.locked.contains_key(&directory));
        let lock = std::fs::read_to_string(directory.join(nxl_lock::FILE_NAME)).expect("reads");
        assert!(lock.contains("[nodes.\"demo.rev\"]"), "{lock}");
        assert!(lock.contains("type = \"revision\""), "{lock}");
        assert!(
            lock.contains(&format!("rev = \"{}\"", "1".repeat(40))),
            "{lock}"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn an_inline_revision_lands_in_the_source_alone() {
        let text = "package demo<Sys: BuildEnv> {\n  meta {\n    src = fetchGitHub({ rev = track(\"0000000000000000000000000000000000000000\") { provider = p } })\n  }\n}\n";
        let (directory, file) = scratch("inline-revision", text);
        let mut value = revision();
        value.inline = true;
        let change = Change {
            tracked: pointed_at(value, &file, text),
            answer: Answer::Move("1".repeat(40)),
        };
        let report = apply(&[change], false).expect("applies");
        let updated = std::fs::read_to_string(&file).expect("reads");
        assert!(
            updated.contains(&format!("track(\"{}\")", "1".repeat(40))),
            "{updated}"
        );
        assert!(report.rewritten.iter().any(|(path, _)| *path == file));
        assert!(report.locked.is_empty(), "{report:?}");
        assert!(!directory.join(nxl_lock::FILE_NAME).exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_written_hash_is_removed_with_the_line_it_sat_on() {
        let text = "package demo<Sys: BuildEnv> {\n  src = fetchurl {\n    url = \"u\"\n    hash = \"sha256-x\"\n  }\n}\n";
        let (directory, file) = scratch("remove-hash", text);
        let parsed = crate::fixtures::parse_file(text);
        assert_eq!(remove_hashes(&parsed, &file).expect("removes"), 1);
        assert_eq!(
            std::fs::read_to_string(&file).expect("reads"),
            "package demo<Sys: BuildEnv> {\n  src = fetchurl {\n    url = \"u\"\n  }\n}\n"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_hash_that_shares_its_line_takes_the_separator_with_it() {
        // Two entries on one line: the one that goes takes its comma, so what is left is a
        // record rather than a stray separator. `@inline` on the call goes with it.
        let text = "package demo<Sys: BuildEnv> {\n  let a = @inline fetchurl({ url = \"u\", hash = \"sha256-x\" })\n  src = a\n  meta { description = \"d\" }\n}\n";
        let (directory, file) = scratch("remove-hash-line", text);
        let parsed = crate::fixtures::parse_file(text);
        assert_eq!(remove_hashes(&parsed, &file).expect("removes"), 1);
        assert_eq!(
            std::fs::read_to_string(&file).expect("reads"),
            "package demo<Sys: BuildEnv> {\n  let a = fetchurl({ url = \"u\" })\n  src = a\n  meta { description = \"d\" }\n}\n"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_frozen_revision_is_left_alone() {
        let text = "package demo<Sys: BuildEnv> {\n  meta {\n    src = fetchGitHub({ rev = track(\"0000000000000000000000000000000000000000\") { provider = p } })\n  }\n}\n";
        let (directory, file) = scratch("frozen-revision", text);
        let mut value = revision();
        value.frozen = true;
        let change = Change {
            tracked: pointed_at(value, &file, text),
            answer: Answer::Move("1".repeat(40)),
        };
        let report = apply(&[change], false).expect("applies");
        assert!(
            report.rewritten.is_empty() && report.locked.is_empty(),
            "{report:?}"
        );
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(std::fs::read_to_string(&file).expect("reads"), text);
        assert!(!directory.join(nxl_lock::FILE_NAME).exists());
        let _ = std::fs::remove_dir_all(&directory);
    }
}
