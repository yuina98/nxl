//! Classifying a patch against a source tree, so a bump reports what a stack will do
//! instead of failing at build time.
//!
//! `declared` reads the patches a package states, so `nxl update` knows which ones to ask
//! about when a tracked value moves.
//!
//! A patch is read as a unified diff with the target paths stripped by one component,
//! which is the depth this repository's patches are written for. Classification needs no
//! patch engine: a hunk either finds its pre-image, finds its post-image, or finds neither,
//! and those three answers are what a person needs when a version moves.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What a patch would do to a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// Every hunk finds its pre-image: the patch applies as written.
    Applies,
    /// Every hunk finds its post-image: the change is already in the tree.
    AlreadyApplied,
    /// The file a hunk names is gone, or sits at another path.
    TargetMissing,
    /// The file is there but the surrounding lines moved, so the hunk needs rebasing.
    ContextChanged,
    /// The patch names no hunk this classifier can read.
    DoesNotApply,
}

impl Verdict {
    /// The sentence a report prints.
    pub fn describe(self) -> &'static str {
        match self {
            Verdict::Applies => "applies",
            Verdict::AlreadyApplied => "already applied",
            Verdict::TargetMissing => "target moved or removed",
            Verdict::ContextChanged => "context changed, needs rebasing",
            Verdict::DoesNotApply => "did not apply",
        }
    }
}

/// A tree to classify against: a path as the patch writes it, answered with its text.
pub trait Tree {
    fn read(&self, path: &str) -> Option<String>;
}

/// A tree read from a directory, with the patch's `a/` and `b/` prefixes stripped.
pub struct Directory {
    root: PathBuf,
}

impl Directory {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Directory { root: root.into() }
    }
}

impl Tree for Directory {
    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(path)).ok()
    }
}

/// A tree held in memory, for a caller that already has the files open.
pub struct Files {
    files: BTreeMap<String, String>,
}

impl Files {
    pub fn new(files: BTreeMap<String, String>) -> Self {
        Files { files }
    }
}

impl Tree for Files {
    fn read(&self, path: &str) -> Option<String> {
        self.files.get(path).cloned()
    }
}

/// The patches one package declares, as the paths its `build.patches` entries name. `=`
/// replaces the list, `+=` extends it and `-=` drops the paths it names; a path is resolved
/// from the file that writes it (`@/` is the tree the command runs in).
pub fn declared(file: &nxl_syntax::ast::File, source: &Path, package: &str) -> Vec<PathBuf> {
    let mut patches: Vec<PathBuf> = Vec::new();
    for item in &file.items {
        let nxl_syntax::ast::ItemKind::Package(declared) = &item.kind else {
            continue;
        };
        if declared.name != package {
            continue;
        }
        for item in &declared.body {
            let nxl_syntax::ast::ModuleItem::Build(nxl_syntax::ast::BuildItem::Section {
                section: nxl_syntax::ast::Section::Build,
                entries,
                ..
            }) = item
            else {
                continue;
            };
            for entry in entries {
                if entry.path.as_slice() != ["patches"] {
                    continue;
                }
                let mut named = Vec::new();
                paths_of(&entry.value, source, &mut named);
                match entry.op {
                    nxl_syntax::ast::UpdateOp::Assign => patches = named,
                    nxl_syntax::ast::UpdateOp::Add => patches.extend(named),
                    nxl_syntax::ast::UpdateOp::Remove => {
                        patches.retain(|path| !named.contains(path))
                    }
                    nxl_syntax::ast::UpdateOp::Merge => {}
                }
            }
        }
    }
    patches
}

fn paths_of(expr: &nxl_syntax::ast::Expr, source: &Path, out: &mut Vec<PathBuf>) {
    match &expr.kind {
        nxl_syntax::ast::ExprKind::Path(path) => out.push(resolve_path(&path.raw, source)),
        nxl_syntax::ast::ExprKind::List(items) => {
            for item in items {
                paths_of(item, source, out);
            }
        }
        _ => {}
    }
}

fn resolve_path(raw: &str, source: &Path) -> PathBuf {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix("@/") {
        return std::env::current_dir().unwrap_or_default().join(rest);
    }
    if Path::new(raw).is_absolute() {
        return PathBuf::from(raw);
    }
    source
        .parent()
        .unwrap_or(Path::new("."))
        .join(raw.trim_start_matches("./"))
}

/// The patches a stack names: a file is itself, a directory is the list the library states
/// inside it.
pub fn stack(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut patches = Vec::new();
    for path in paths {
        if path.is_dir() {
            let series = path.join(nxl_std::stdenv().patch_series);
            let Ok(text) = std::fs::read_to_string(&series) else {
                continue;
            };
            for line in text.lines() {
                let name = line.trim();
                if name.is_empty() || name.starts_with('#') {
                    continue;
                }
                patches.push(path.join(name));
            }
        } else {
            patches.push(path.clone());
        }
    }
    patches
}

/// One hunk: the lines before the change, the lines after it, and where it started.
#[derive(Debug)]
struct Hunk {
    old: Vec<String>,
    new: Vec<String>,
}

/// One file the patch touches, with the path the tree knows it by.
#[derive(Debug)]
struct Section {
    path: String,
    hunks: Vec<Hunk>,
}

/// Reads the sections of a unified diff, dropping the `a/` and `b/` prefix of both sides.
fn sections(patch: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut lines = patch.lines().peekable();
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("--- ") {
            // The old side names the file; the new side may say `/dev/null`, which a
            // deletion still touches at the old path.
            let old = rest.split('\t').next().unwrap_or(rest);
            let Some(next) = lines.next() else { break };
            let Some(new) = next.strip_prefix("+++ ") else {
                continue;
            };
            let new_path = new.split('\t').next().unwrap_or(new);
            let path = strip(new_path)
                .or_else(|| strip(old))
                .unwrap_or_else(|| new_path.to_string());
            let mut hunks = Vec::new();
            while let Some(header) = lines.peek() {
                let Some(_rest) = header.strip_prefix("@@ ") else {
                    break;
                };
                lines.next();
                let mut hunk = Hunk {
                    old: Vec::new(),
                    new: Vec::new(),
                };
                while let Some(body) = lines.peek() {
                    if body.starts_with("@@ ") || body.starts_with("--- ") {
                        break;
                    }
                    let body = lines.next().unwrap_or_default();
                    match body.chars().next() {
                        Some(' ') => {
                            hunk.old.push(body[1..].to_string());
                            hunk.new.push(body[1..].to_string());
                        }
                        Some('-') => hunk.old.push(body[1..].to_string()),
                        Some('+') => hunk.new.push(body[1..].to_string()),
                        // `\ No newline at end of file` and a blank tail carry no line.
                        _ => {}
                    }
                }
                hunks.push(hunk);
            }
            sections.push(Section { path, hunks });
        }
    }
    sections
}

/// The path a diff names with its one-component prefix removed.
fn strip(path: &str) -> Option<String> {
    let (first, rest) = path.split_once('/')?;
    (!first.is_empty() && (first == "a" || first == "b" || !path.starts_with('/')))
        .then(|| rest.to_string())
}

/// Whether `needle` appears in `haystack` starting at `at`.
fn matches_at(haystack: &[&str], needle: &[String], at: usize) -> bool {
    at + needle.len() <= haystack.len()
        && needle
            .iter()
            .enumerate()
            .all(|(offset, line)| haystack[at + offset] == line.as_str())
}

/// Where `needle` first appears in `haystack`.
fn find(haystack: &[&str], needle: &[String]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    (0..=haystack.len().saturating_sub(needle.len())).find(|at| matches_at(haystack, needle, *at))
}

/// What one hunk would do to a file's lines.
fn classify_hunk(hunk: &Hunk, lines: &[&str]) -> Verdict {
    if find(lines, &hunk.old).is_some() {
        return Verdict::Applies;
    }
    // The post-image being present means the change already landed, whatever the offset.
    if find(lines, &hunk.new).is_some() {
        return Verdict::AlreadyApplied;
    }
    Verdict::ContextChanged
}

/// What a patch would do to a tree.
///
/// The answer is the worst hunk's, because one hunk that does not apply is enough to stop
/// the stack; `Verdict` orders itself for that reason.
pub fn classify(patch: &str, tree: &dyn Tree) -> Verdict {
    let sections = sections(patch);
    if sections.is_empty() {
        return Verdict::DoesNotApply;
    }
    let mut verdict = Verdict::Applies;
    for section in &sections {
        let Some(text) = tree.read(&section.path) else {
            return Verdict::TargetMissing;
        };
        let lines: Vec<&str> = text.lines().collect();
        for hunk in &section.hunks {
            let answer = classify_hunk(hunk, &lines);
            verdict = verdict.max(answer);
        }
    }
    verdict
}

/// The patches of a stack with what each would do, for a report.
pub fn report(patches: &[PathBuf], tree: &dyn Tree) -> Vec<(PathBuf, Verdict)> {
    let mut answers = Vec::new();
    for patch in patches {
        let Ok(text) = std::fs::read_to_string(patch) else {
            answers.push((patch.clone(), Verdict::DoesNotApply));
            continue;
        };
        answers.push((patch.clone(), classify(&text, tree)));
    }
    answers
}

/// The text of a patch, for a caller that only has its path.
pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> Files {
        Files::new(
            files
                .iter()
                .map(|(path, text)| (path.to_string(), text.to_string()))
                .collect(),
        )
    }

    const PATCH: &str = "\
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,3 +1,3 @@
 fn main() {
-    old();
+    new();
 }
";

    #[test]
    fn a_hunk_that_finds_its_pre_image_applies() {
        let tree = tree(&[("src/main.rs", "fn main() {\n    old();\n}\n")]);
        assert_eq!(classify(PATCH, &tree), Verdict::Applies);
    }

    #[test]
    fn a_hunk_whose_post_image_is_present_is_already_applied() {
        let tree = tree(&[("src/main.rs", "fn main() {\n    new();\n}\n")]);
        assert_eq!(classify(PATCH, &tree), Verdict::AlreadyApplied);
    }

    #[test]
    fn a_missing_file_names_the_target() {
        let tree = tree(&[("src/other.rs", "fn main() {}\n")]);
        assert_eq!(classify(PATCH, &tree), Verdict::TargetMissing);
    }

    #[test]
    fn a_hunk_with_neither_image_needs_rebasing() {
        let tree = tree(&[("src/main.rs", "fn other() {\n    changed();\n}\n")]);
        assert_eq!(classify(PATCH, &tree), Verdict::ContextChanged);
    }

    #[test]
    fn a_patch_without_a_hunk_is_not_readable() {
        let tree = tree(&[("src/main.rs", "fn main() {}\n")]);
        assert_eq!(classify("just prose\n", &tree), Verdict::DoesNotApply);
    }

    #[test]
    fn the_worst_hunk_decides_the_verdict() {
        let patch = "\
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,3 +1,3 @@
 fn main() {
-    old();
+    new();
 }
@@ -10,2 +10,2 @@
 kept();
-    gone();
+    here();
";
        let tree = tree(&[(
            "src/main.rs",
            "fn main() {\n    old();\n}\nkept();\nchanged();\n",
        )]);
        assert_eq!(classify(patch, &tree), Verdict::ContextChanged);
    }

    #[test]
    fn an_offset_still_applies() {
        let patch = "\
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,2 +1,2 @@
 fn main() {
-    old();
";
        let tree = tree(&[("src/main.rs", "// header\nfn main() {\n    old();\n}\n")]);
        assert_eq!(classify(patch, &tree), Verdict::Applies);
    }
}

#[cfg(test)]
mod declared_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_packages_patches_are_read_from_its_body() {
        let text = "package demo<Sys: BuildEnv> {\n  version = \"1\"\n  src = ./\n  meta { description = \"x\" }\n  build.patches = [ ./a.patch, ./patches/b ]\n}\n";
        let parsed = nxl_syntax::parse(text);
        let lowered =
            nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("demo/default.nxl")));
        assert_eq!(
            declared(&lowered.file, Path::new("demo/default.nxl"), "demo"),
            vec![
                PathBuf::from("demo/a.patch"),
                PathBuf::from("demo/patches/b")
            ]
        );
    }
}
