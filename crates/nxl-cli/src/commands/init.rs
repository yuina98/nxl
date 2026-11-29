//! `nxl init`: the sample project a new tree starts from.

use std::path::Path;
use std::process::ExitCode;

/// What the sample project is, as the path it is written at and the text it holds. The
/// sources are named `.txt` so the compiler does not read them as part of its own tree.
const FILES: &[(&str, &str)] = &[
    ("flake.nxl", include_str!("init/flake.nxl.txt")),
    (
        "packages/hello/default.nxl",
        include_str!("init/default.nxl.txt"),
    ),
];

pub(crate) fn init(path: &Path, force: bool) -> ExitCode {
    if path.exists() {
        let empty = std::fs::read_dir(path)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if !empty && !force {
            eprintln!(
                "{}: not empty; `--force` writes the template over it",
                path.display()
            );
            return ExitCode::FAILURE;
        }
    } else if let Err(error) = std::fs::create_dir_all(path) {
        eprintln!("{}: {error}", path.display());
        return ExitCode::FAILURE;
    }
    for (name, text) in FILES {
        let target = path.join(name);
        if target.exists() && !force {
            eprintln!(
                "{}: already there; `--force` overwrites it",
                target.display()
            );
            return ExitCode::FAILURE;
        }
        if let Some(parent) = target.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!("{}: {error}", parent.display());
            return ExitCode::FAILURE;
        }
        if let Err(error) = std::fs::write(&target, text) {
            eprintln!("{}: {error}", target.display());
            return ExitCode::FAILURE;
        }
        println!("{}", target.display());
    }
    println!("nxl flake");
    println!("nix build .#hello");
    ExitCode::SUCCESS
}
