//! One module per subcommand; the entry point only dispatches between them.

pub(crate) mod check;
pub(crate) mod compile;
pub(crate) mod explain;
pub(crate) mod flake;
pub(crate) mod fmt;
pub(crate) mod hashes;
pub(crate) mod init;
pub(crate) mod lock;
pub(crate) mod style;
pub(crate) mod update;
pub(crate) mod why;

use std::path::PathBuf;
use std::process::ExitCode;

/// The first path a command was given that is not there.
///
/// A path the caller named is a promise about the tree; walking it and finding nothing is a
/// mistake worth failing on, not an empty result.
fn absent(paths: &[PathBuf]) -> Option<&PathBuf> {
    paths.iter().find(|path| !path.exists())
}

/// Reports a path that is not there, for a command that takes paths.
pub(crate) fn absent_exit(paths: &[PathBuf]) -> Option<ExitCode> {
    let path = absent(paths)?;
    eprintln!("{}: no such file or directory", path.display());
    Some(ExitCode::FAILURE)
}

/// The library directory, when a caller names one.
///
/// Nothing here searches: a file that wants the packaging library imports its directory
/// (`import @/modules/mixins`), which is a path like any other and survives the directory
/// being renamed or moved.
pub(crate) fn default_library() -> Option<PathBuf> {
    None
}
