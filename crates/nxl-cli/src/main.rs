//! `nxl`: compile the tree, write the flake a consumer reads, plan an update.
//!
//! Every command builds on the same three steps — parse, elaborate, lower — so the binary is
//! a thin surface over the libraries: `compile` writes the generated modules, `bundle` writes
//! one file instead of a tree, `flake` writes the entry point, and `update` plans or applies
//! the witnesses a package tracks.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod commands;

use commands::check::check;
use commands::compile::compile;
use commands::explain::explain;
use commands::flake::flake_root;
use commands::fmt::{fix, fmt};
use commands::init::init;
use commands::lock::{lock, settle};
use commands::update::update;
use commands::why::why;

#[derive(Parser)]
#[command(name = "nxl", version, about = "Compile NXL declarations into Nix")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Compile `.nxl` files into the Nix beside them
    Compile {
        /// Files or directories to compile
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        /// Only report whether the generated files are up to date
        #[arg(long)]
        check: bool,
        /// Write one bundle file instead of a tree of `.nix` files
        #[arg(long)]
        bundle: Option<PathBuf>,
        /// Directory of template modules the packages may use
        #[arg(long)]
        library: Option<PathBuf>,
        /// Read the standard library from this directory: a file it holds and the compiler
        /// also carries (`flake.nxl`, `stdenv.nxl`, …) replaces that one
        #[arg(long)]
        std: Option<PathBuf>,
    },
    /// Elaborate the files and report what is wrong, writing nothing
    Check {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        #[arg(long)]
        library: Option<PathBuf>,
        /// Print diagnostics as JSON
        #[arg(long)]
        json: bool,
        /// Read the standard library from this directory: a file it holds and the compiler
        /// also carries (`flake.nxl`, `stdenv.nxl`, …) replaces that one
        #[arg(long)]
        std: Option<PathBuf>,
    },
    /// Move every tracked version and commit to its answer, writing them where they belong
    Update {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        /// Report what would move without writing or measuring anything
        #[arg(long)]
        dry_run: bool,
        /// The root whose flake the probe builds, for the values a build settles: without it
        /// the revisions are written and the values that still need a build are named
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Write the flake the tree is read as (`flake.nix`)
    Flake {
        /// Report whether the generated files are current, writing nothing
        #[arg(long)]
        check: bool,
        /// Read the standard library from this directory: a file it holds and the compiler
        /// also carries (`flake.nxl`, `stdenv.nxl`, …) replaces that one
        #[arg(long)]
        std: Option<PathBuf>,
    },
    /// Reindent `.nxl` files, changing nothing else
    Fmt {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        /// Report the files that are not formatted, writing nothing
        #[arg(long)]
        check: bool,
    },
    /// Apply the fixes the diagnostics carry
    Fix {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        #[arg(long)]
        library: Option<PathBuf>,
        /// Report what would be rewritten without writing
        #[arg(long)]
        dry_run: bool,
        /// Read the standard library from this directory: a file it holds and the compiler
        /// also carries (`flake.nxl`, `stdenv.nxl`, …) replaces that one
        #[arg(long)]
        std: Option<PathBuf>,
    },
    /// Explain a diagnostic class, or list the classes when none is named
    Explain {
        /// `E3`, `3` or `type`
        code: Option<String>,
    },
    /// Write the sample project a new tree starts from
    Init {
        /// The directory to write it into
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Write over files that are already there
        #[arg(long)]
        force: bool,
    },
    /// Settle the witnesses a source lacks, or measure again the values a build settles
    ///
    /// `--move` writes a `hash = …` a record states into the lock, `--resettle` measures the
    /// values only a build produces again, and `--provenance` moves the line each node
    /// records without building anything.
    Lock {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        /// The root whose attributes the probe builds; a `--provenance` run builds nothing
        /// and needs none
        #[arg(long)]
        root: Option<PathBuf>,
        /// Report what is missing without building anything
        #[arg(long)]
        dry_run: bool,
        /// Rewrite the position each settled node records, reading the sources and building
        /// nothing: a refresh, not a settlement
        #[arg(long)]
        provenance: bool,
        /// Move the hash each fetch writes into the lock beside it, so the lock is the one
        /// place a fetched tree is pinned
        #[arg(long)]
        r#move: bool,
        /// Measure the values a build settles again, whether a lock records one or not: the
        /// value goes stale when the tree it derives from moves
        #[arg(long)]
        resettle: bool,
        /// Read the standard library from this directory: a file it holds and the compiler
        /// also carries (`flake.nxl`, `stdenv.nxl`, …) replaces that one
        #[arg(long)]
        std: Option<PathBuf>,
    },
    /// Measure again the values a build produces (`nxl lock --resettle --root DIR`)
    Settle {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        /// The root whose attributes the probe builds
        #[arg(long)]
        root: PathBuf,
        /// Read the standard library from this directory: a file it holds and the compiler
        /// also carries (`flake.nxl`, `stdenv.nxl`, …) replaces that one
        #[arg(long)]
        std: Option<PathBuf>,
    },
    /// Say what a lock node holds and which source position asked for it
    Why {
        /// A package name, which prints every node it records, or one node id
        query: String,
        /// Files or directories holding the locks to read
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        /// Print one JSON object per node
        #[arg(long)]
        json: bool,
    },
    /// Serve an editor over stdin and stdout
    Lsp {
        /// Accepted and ignored: the protocol runs over stdin and stdout either way, and
        /// clients that pass this flag are the common case.
        #[arg(long)]
        stdio: bool,
    },
}

/// Reads the standard library from the directory a command named, when it named one.
fn read_library(dir: Option<PathBuf>) {
    if let Some(dir) = dir {
        nxl_std::use_directory(dir);
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Compile {
            paths,
            check,
            bundle,
            library,
            std,
        } => {
            read_library(std);
            compile(&paths, check, bundle, library, None)
        }
        Command::Check {
            paths,
            library,
            json,
            std,
        } => {
            read_library(std);
            check(&paths, library, json)
        }
        Command::Update {
            paths,
            dry_run,
            root,
        } => update(&paths, root.as_deref(), dry_run),
        Command::Flake { check, std } => {
            read_library(std);
            flake_root(check)
        }
        Command::Fmt { paths, check } => fmt(&paths, check),
        Command::Fix {
            paths,
            library,
            dry_run,
            std,
        } => {
            read_library(std);
            fix(&paths, library, dry_run)
        }
        Command::Explain { code } => explain(code.as_deref()),
        Command::Init { path, force } => init(&path, force),
        Command::Lock {
            paths,
            root,
            dry_run,
            provenance,
            r#move,
            resettle,
            std,
        } => {
            read_library(std);
            lock(
                &paths,
                root.as_deref(),
                dry_run,
                provenance,
                r#move,
                resettle,
            )
        }
        Command::Settle { paths, root, std } => {
            read_library(std);
            settle(&paths, &root)
        }
        Command::Why { query, paths, json } => why(&query, &paths, json),
        Command::Lsp { stdio: _ } => match nxl_lsp::run_stdio() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("lsp: {error}");
                ExitCode::FAILURE
            }
        },
    }
}
