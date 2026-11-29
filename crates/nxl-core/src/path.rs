//! The spelling one path has, independent of how it was written.

use std::path::{Component, Path, PathBuf};

/// Removes `.` and resolves `..` lexically; no file system is consulted.
///
/// Lexical is the point: a path written from two files has to compare equal before anything
/// exists on disk, so a `..` is resolved by the spelling rather than by the directories it
/// would reach, and a `..` with nothing to pop is kept.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The spelling a source file has in a product: the path relative to the tree the compile was
/// run from, which is what `@/…` names, so `nxl compile .` and `nxl compile examples/` write
/// the same product for the same file. A file outside that tree keeps the path it was given.
pub fn display(path: &Path) -> String {
    let rooted = std::env::current_dir()
        .ok()
        .and_then(|root| path.strip_prefix(&root).ok().map(Path::to_path_buf));
    normalize(&rooted.unwrap_or_else(|| path.to_path_buf()))
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_normalized_by_its_spelling() {
        assert_eq!(normalize(Path::new("./a/./b")), PathBuf::from("a/b"));
        assert_eq!(normalize(Path::new("a/b/../c")), PathBuf::from("a/c"));
        assert_eq!(normalize(Path::new("./.")), PathBuf::new());
        // Nothing to pop, so the step stays: the path may still be the same directory.
        assert_eq!(normalize(Path::new("../a")), PathBuf::from("../a"));
        assert_eq!(normalize(Path::new("/a/../b")), PathBuf::from("/b"));
    }

    #[test]
    fn a_source_file_is_named_the_way_the_tree_spells_it() {
        // `nxl compile x.nxl` and `nxl compile ./x.nxl` name one file, so the product they
        // write is one product.
        let root = std::env::current_dir().expect("a working directory");
        assert_eq!(display(&root.join("./demo.nxl")), "demo.nxl");
        assert_eq!(display(&root.join("a/../demo.nxl")), "demo.nxl");
        assert_eq!(
            display(Path::new("/elsewhere/demo.nxl")),
            "/elsewhere/demo.nxl"
        );
    }
}
