//! What a `mount … /**` glob is allowed to read.
//!
//! Lowering transforms text. A glob names a directory, and finding its files is a walk the
//! caller owns: a syntax tree does not know whether it came from a disk, an editor buffer or
//! a string.

use std::path::{Path, PathBuf};

/// The files a `mount … /**` glob may read. Lowering is a function of the text and this
/// listing; the walk itself is the caller's, because a syntax tree is not a directory.
pub trait Listing {
    fn files_under(&self, directory: &Path) -> Vec<PathBuf>;
}

/// A compilation that reads no directory: a glob expands to nothing.
pub struct NoListing;

impl Listing for NoListing {
    fn files_under(&self, _directory: &Path) -> Vec<PathBuf> {
        Vec::new()
    }
}
