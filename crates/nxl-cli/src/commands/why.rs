//! `nxl why`: what a lock node holds, and the source position that asked for it.
//!
//! The lock is the only place these facts live — a node records the answer and the file that
//! wanted it — so the command reads the locks and nothing else. A provenance is written
//! relative to the tree root, which the lock does not name, so it is resolved from the
//! directory the package sits in.

use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use nxl_lock::{Lockfile, Node};

use super::absent_exit;

/// One node the caller asked about, with its provenance spelled for the caller.
struct Answer {
    id: String,
    node: Node,
    provenance: Option<String>,
}

/// Prints every node a package records, or the one node the caller named.
///
/// A package name answers with the nodes it records (`<package>.<name>`) and a node id with
/// itself, so asking for a package whose name is also a node id (`@witness("cargo")`) prints
/// both the node and the package's.
pub(crate) fn why(query: &str, paths: &[PathBuf], json: bool) -> ExitCode {
    if let Some(status) = absent_exit(paths) {
        return status;
    }
    let prefix = format!("{query}.");
    let mut answers: Vec<Answer> = Vec::new();
    for lock_path in nxl_driver::collect_locks(paths) {
        let Ok(text) = std::fs::read_to_string(&lock_path) else {
            continue;
        };
        let Ok(lock) = Lockfile::parse(&text) else {
            eprintln!("{}: not a lock file", lock_path.display());
            continue;
        };
        for (id, node) in &lock.nodes {
            if id == query || id.starts_with(&prefix) {
                answers.push(Answer {
                    id: id.clone(),
                    node: node.clone(),
                    provenance: node
                        .provenance
                        .as_deref()
                        .map(|provenance| resolve_provenance(&lock_path, provenance)),
                });
            }
        }
    }
    // The node the caller asked for by name comes first; the package's others follow.
    answers
        .sort_by(|left, right| (left.id != query, &left.id).cmp(&(right.id != query, &right.id)));
    if answers.is_empty() {
        eprintln!("no lock records `{query}`; run `nxl lock` where the package sits");
        return ExitCode::FAILURE;
    }
    for (index, answer) in answers.iter().enumerate() {
        if index > 0 && !json {
            println!();
        }
        if json {
            println!("{}", as_json(answer));
        } else {
            println!("{}", answer.id);
            if let Some(kind) = answer.node.type_word() {
                println!("  type = {kind}");
            }
            for (key, value) in fields(&answer.node) {
                if let Some(value) = value {
                    println!("  {key} = {value}");
                }
            }
            if let Some(provenance) = &answer.provenance {
                println!("  provenance = {provenance}");
            }
        }
    }
    ExitCode::SUCCESS
}

/// The parts of a node a reader asks about, in the order the lock writes them.
fn fields(node: &Node) -> [(&'static str, Option<&String>); 4] {
    [
        ("version", node.version.as_ref()),
        ("rev", node.rev.as_ref()),
        ("nar_hash", node.nar_hash.as_ref()),
        ("value", node.value.as_ref()),
    ]
}

fn as_json(answer: &Answer) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    object.insert("node".into(), answer.id.clone().into());
    if let Some(kind) = answer.node.type_word() {
        object.insert("type".into(), kind.into());
    }
    for (key, value) in fields(&answer.node) {
        if let Some(value) = value {
            object.insert(key.into(), value.clone().into());
        }
    }
    if let Some(provenance) = &answer.provenance {
        object.insert("provenance".into(), provenance.clone().into());
    }
    serde_json::Value::Object(object)
}

/// A provenance as a path the caller can open.
///
/// The line is kept on the end, and the path is the one the tree root spells: the nearest
/// ancestor of the lock that holds the file is the root, so a lock checked into a store path
/// resolves the same way as one in a working tree.
fn resolve_provenance(lock: &Path, provenance: &str) -> String {
    let (file, line) = split_line(provenance);
    let start = lock.parent().unwrap_or(Path::new("."));
    let named = Path::new(file);
    let found = start
        .ancestors()
        .map(|root| root.join(named))
        .find(|candidate| candidate.is_file());
    let spelled = found
        .map(|path| relative_to_cwd(&path))
        .unwrap_or_else(|| file.to_string());
    match line {
        Some(line) => format!("{spelled}:{line}"),
        None => spelled,
    }
}

/// A provenance split into the file and the 1-based line it ends with, when it has one.
fn split_line(provenance: &str) -> (&str, Option<&str>) {
    match provenance.rsplit_once(':') {
        Some((file, line)) if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) => {
            (file, Some(line))
        }
        _ => (provenance, None),
    }
}

/// A path spelled from the directory the command was run in, which is where a reader's shell
/// resolves it; the root a tree is checked out in is noise in the answer.
fn relative_to_cwd(path: &Path) -> String {
    let stripped = std::env::current_dir()
        .ok()
        .and_then(|cwd| path.strip_prefix(&cwd).ok().map(Path::to_path_buf));
    let path = stripped.as_deref().unwrap_or(path);
    // A walk started at `.` hands back paths that still carry the dot.
    let components: PathBuf = path
        .components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect();
    components.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::{resolve_provenance, split_line};

    #[test]
    fn a_provenance_keeps_its_line_apart_from_its_path() {
        assert_eq!(
            split_line("packages/x/default.nxl:12"),
            ("packages/x/default.nxl", Some("12"))
        );
        assert_eq!(
            split_line("packages/x/default.nxl"),
            ("packages/x/default.nxl", None)
        );
        // a Windows-style drive letter is not a line number
        assert_eq!(split_line("c:file"), ("c:file", None));
    }

    #[test]
    fn a_provenance_resolves_from_the_tree_the_package_sits_in() {
        let root = std::env::temp_dir().join(format!("nxl-why-{}", std::process::id()));
        let package = root.join("pkgs/tool");
        std::fs::create_dir_all(&package).expect("a package directory");
        std::fs::write(
            package.join("default.nxl"),
            "package tool<Sys: BuildEnv> { }\n",
        )
        .expect("a source");
        let lock = package.join("nxl.lock");
        std::fs::write(&lock, "version = 2\n").expect("a lock");

        let resolved = resolve_provenance(&lock, "pkgs/tool/default.nxl:3");
        assert!(resolved.ends_with("pkgs/tool/default.nxl:3"), "{resolved}");
        assert!(
            std::path::Path::new(resolved.trim_end_matches(":3")).is_absolute(),
            "{resolved}"
        );
        // a provenance the tree no longer holds is reported as written, which is what a
        // reader needs to go looking for it
        assert_eq!(
            resolve_provenance(&lock, "pkgs/gone/default.nxl:1"),
            "pkgs/gone/default.nxl:1"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
