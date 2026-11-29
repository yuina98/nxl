//! The files the editor holds, which supersede the disk for the compiler's purposes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_syntax::{ast, lower, parse};

use crate::convert::absolute;

/// One file the editor has open, with the version it last sent.
struct Document {
    text: String,
    version: i32,
}

/// The open documents, and the loader that serves them.
#[derive(Default)]
pub struct Documents {
    open: BTreeMap<PathBuf, Document>,
}

impl Documents {
    /// A document the editor holds the whole text of: the one it opened, and again after
    /// each full-sync change.
    pub fn open(&mut self, path: PathBuf, text: String, version: i32) {
        self.open
            .insert(absolute(&path), Document { text, version });
    }

    pub fn close(&mut self, path: &Path) {
        self.open.remove(&absolute(path));
    }

    pub fn text(&self, path: &Path) -> Option<&str> {
        self.open
            .get(&absolute(path))
            .map(|document| document.text.as_str())
    }

    pub fn version(&self, path: &Path) -> Option<i32> {
        self.open
            .get(&absolute(path))
            .map(|document| document.version)
    }
}

impl nxl_elab::Loader for Documents {
    /// An open buffer is a file whether or not it parses, and a closed one is asked of the
    /// disk.
    fn exists(&self, path: &Path) -> bool {
        let path = absolute(path);
        self.open.contains_key(&path) || path.is_file()
    }

    fn load(&self, path: &Path) -> Option<Arc<ast::File>> {
        let path = absolute(path);
        let text = match self.text(&path) {
            Some(text) => text.to_string(),
            None => std::fs::read_to_string(&path).ok()?,
        };
        // A file that does not parse still carries the items that did: the syntax error is
        // reported against that file, and a use site keeps what it can see instead of losing
        // its templates while another buffer is mid-edit.
        let parsed = parse(&text);
        Some(Arc::new(lower(parsed.syntax(), Arc::new(path)).file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffer_is_served_before_the_disk() {
        let mut documents = Documents::default();
        let path = PathBuf::from("/nowhere/buffer.nxl");
        documents.open(path.clone(), "let a = 1".to_string(), 1);
        let loaded = nxl_elab::Loader::load(&documents, &path).expect("the buffer parses");
        assert_eq!(loaded.items.len(), 1);
        assert_eq!(documents.version(&path), Some(1));
    }

    #[test]
    fn a_buffer_that_does_not_parse_still_loads() {
        let mut documents = Documents::default();
        let path = PathBuf::from("/nowhere/broken.nxl");
        documents.open(path.clone(), "module x {\n  emit a = \n".to_string(), 2);
        // The use site keeps the items that did lower rather than losing the file outright.
        assert!(nxl_elab::Loader::load(&documents, &path).is_some());
    }
}
