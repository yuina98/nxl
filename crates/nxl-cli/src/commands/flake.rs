//! `nxl flake`: the root a consumer reads, compiled and copied.

use std::path::Path;
use std::process::ExitCode;

use super::compile::compile_root;

/// Writes the flake the tree is read as: one file, with the module set in its `outputs`.
pub(crate) fn flake_root(check: bool) -> ExitCode {
    // The tree is its own root. `flake.nix` and `bundle.nix` are tracked files, so a git
    // flake reads them and leaves every ignored artifact out; `--check` is what keeps them
    // from drifting away from the sources they were generated from.
    let here = match std::env::current_dir() {
        Ok(here) => here,
        Err(error) => {
            eprintln!(".: {error}");
            return ExitCode::FAILURE;
        }
    };
    // The tree is walked as `.` rather than as the absolute directory: a path the walk spells
    // absolutely does not match the root-relative one a `@/…` import resolves to.
    let mut references = Vec::new();
    let status = compile_root(Path::new("."), check, &mut references);
    if check {
        return status;
    }
    // The generated file reads a file by path when the file is not a module: a patch, a
    // fixture, a hand-written helper. Those the tree keeps as they are. What it must not do
    // is read a *generated* file — a module written `.nix` — because no such file is
    // tracked, so that case is said out loud instead.
    references.sort();
    references.dedup();
    let generated: Vec<&String> = references
        .iter()
        .filter(|reference| reference.ends_with(".nix"))
        .filter(|reference| Path::new(reference).with_extension("nxl").exists())
        .collect();
    eprintln!(
        "the generated flake reads {} file(s) by path; {} name a generated file",
        references.len(),
        generated.len()
    );
    for reference in generated {
        eprintln!(
            "warning: {reference} is a module written as `.nix`: write `.nxl` so the bundle \
             carries it"
        );
    }
    println!("{}", here.display());
    status
}
