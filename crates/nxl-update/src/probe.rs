//! Settling a value only a build can produce.
//!
//! A vendored dependency tree is a hash of what a tool produced, so the honest way to learn it
//! is to ask a build to produce it once: the builder reports the hash it wanted, the value is
//! recorded, and the next build uses it. This module carries the interface and the command
//! that asks; what a probe prints is the package manager's business, not the plan's.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The arguments a caller adds to the build the probe runs, split on whitespace.
///
/// A tree whose root is a flake needs the flake and `nix-command` features enabled, and that
/// is the caller's Nix configuration to state — the compiler does not turn them on behind its
/// back. A CI that builds through its own cache or settings says so here.
pub const EXTRA_ARGS: &str = "NXL_NIX_ARGS";

/// What a probe is asked to settle: one package's attribute, and the file that states it.
pub struct Witness<'a> {
    pub package: &'a str,
    pub attribute: &'a str,
    pub source: &'a Path,
}

pub trait Probe {
    /// The answer a build settles for one attribute of one package.
    fn settle(&self, witness: &Witness<'_>) -> Result<String, String>;
}

/// What a probe builds: the root `nxl flake` wrote.
///
/// The flake carries the compiled package expressions, so the probe builds the tree the
/// sources and the lock state together make — and a flake older than either answers for values
/// that are no longer the tree's.
pub enum Target {
    Root(PathBuf),
}

/// A probe that runs a build for one witness.
pub struct Nix {
    pub target: Target,
}

impl Probe for Nix {
    fn settle(&self, witness: &Witness<'_>) -> Result<String, String> {
        let mut command = build_command(&self.target, witness, extra_args().as_deref())?;
        let output = command.output().map_err(|error| error.to_string())?;
        // The builder reports the hash it wanted in its failure, which is the value to
        // record; a successful build means the recorded value is already right.
        if output.status.success() {
            return Ok(String::new());
        }
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        wanted_hash(&text).ok_or_else(|| cause(&text))
    }
}

/// What a failed build says went wrong.
///
/// The build tool prints its trace first and the cause last, each line starting with `error:`,
/// so the last one is the reason; a tool that prints none is quoted by its first line.
pub fn cause(text: &str) -> String {
    let last = text
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("error:"))
        .last();
    last.or_else(|| text.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or("the build failed")
        .to_string()
}

/// The arguments the caller added, if any.
fn extra_args() -> Option<String> {
    std::env::var(EXTRA_ARGS)
        .ok()
        .filter(|text| !text.trim().is_empty())
}

/// The command one witness is built by.
///
/// A directory is a flake, and a flake is built by the `nix` command the caller's
/// configuration has to have enabled. A single source is built from the product written beside
/// it, through `nix-build` and the caller's `<nixpkgs>`, which needs nothing enabled. `extra`
/// is appended in both cases.
fn build_command(
    target: &Target,
    witness: &Witness<'_>,
    extra: Option<&str>,
) -> Result<Command, String> {
    let Target::Root(root) = target;
    let mut command = Command::new("nix");
    command
        .arg("build")
        .arg("--no-link")
        .arg("--print-build-logs")
        .arg(format!("{}#{}", root.display(), witness.package));
    if let Some(extra) = extra {
        for argument in extra.split_whitespace() {
            command.arg(argument);
        }
    }
    // The message the hash is read out of is the build tool's, and a translated one would not
    // be found: the probe asks for the one language it parses.
    command.env("LC_ALL", "C");
    Ok(command)
}

/// The hash a failed build says it wanted: `got: sha256-…`, or `specified: … got: …` on one
/// line.
///
/// Only a whole hash is an answer. A fetcher's helper text quotes the advice it gives a person
/// — `Copy the 'got: sha256-' value back into the npmDepsHash field` — and the token in it
/// starts like a hash, so a reader that took the first word after `got:` recorded advice as a
/// hash. The scan therefore skips whatever is not the length a hash has.
pub fn wanted_hash(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let Some(index) = line.find("got:") else {
            continue;
        };
        let rest = line[index + 4..].trim_start();
        // The hash is the first word that has the shape of one: the words before it are the
        // advice a fetcher prints, and the ones after it are the rest of its sentence.
        for token in rest.split_whitespace().take(4) {
            let token = token.trim_matches(['\'', '(', ')', '"', ',', '.', ';', '\\']);
            if is_hash(token) {
                return Some(token.to_string());
            }
        }
    }
    None
}

/// Whether a token is a whole hash: SRI (base64, 44 characters for sha256 and 88 for sha512) or
/// the base32 one nix prints for a file (52 and 104).
fn is_hash(token: &str) -> bool {
    match token.split_once('-') {
        Some(("sha256", rest)) => matches!(rest.len(), 44 | 52),
        Some(("sha512", rest)) => matches!(rest.len(), 88 | 104),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRI: &str = "sha256-RuRB9sUdBKqb0SV1wa/JpBoXecILgDPH64ooKqHJzmg=";

    #[test]
    fn the_hash_a_failed_fetch_reports_is_read() {
        let text = format!(
            "error: hash mismatch in fixed-output derivation:\n  specified: sha256-AAAA\n  got:    {SRI}\n"
        );
        assert_eq!(wanted_hash(&text), Some(SRI.to_string()));
    }

    #[test]
    fn a_build_that_says_nothing_gives_no_hash() {
        assert_eq!(wanted_hash("error: something else\n"), None);
    }

    #[test]
    fn the_advice_a_fetcher_quotes_is_not_a_hash() {
        // The npm hooks print the words to copy, and the token in them starts like a hash.
        let advice = "To fix the issue:\n1. Use `lib.fakeHash` as the npmDepsHash value\n2. Build the derivation and wait for it to fail with a hash mismatch\n3. Copy the 'got: sha256-' value back into the npmDepsHash field\n";
        assert_eq!(wanted_hash(advice), None);
        // and the real mismatch that follows such advice is still found
        let both = format!(
            "{advice}\nerror: hash mismatch in fixed-output derivation:\n  specified: sha256-AAAA\n  got:    {SRI}\n"
        );
        assert_eq!(wanted_hash(&both), Some(SRI.to_string()));
    }

    #[test]
    fn a_short_or_long_token_is_not_a_hash() {
        for token in ["sha256-", "sha256-AAAA", "sha512-AAAA", "sha1-AAAA", "got:"] {
            assert!(!is_hash(token), "{token}");
        }
        assert!(is_hash(SRI));
        assert!(is_hash(&format!("sha256-{}", "a".repeat(52))));
        assert!(is_hash(&format!("sha512-{}", "a".repeat(88))));
    }

    #[test]
    fn a_failed_build_is_quoted_by_the_reason_it_names_last() {
        let text = "error:\n       … while calling the 'findFile' builtin\n\n       error: file 'nixpkgs' was not found in the Nix search path\n";
        assert_eq!(
            cause(text),
            "error: file 'nixpkgs' was not found in the Nix search path"
        );
        assert_eq!(cause("\n\nplain failure\n"), "plain failure");
        assert_eq!(cause(""), "the build failed");
    }

    fn written(command: &Command) -> (String, Vec<String>) {
        let program = command.get_program().to_string_lossy().to_string();
        let arguments = command
            .get_args()
            .map(|argument| argument.to_string_lossy().to_string())
            .collect();
        (program, arguments)
    }

    fn witness(source: &Path) -> Witness<'_> {
        Witness {
            package: "demo",
            attribute: "npmDepsHash",
            source,
        }
    }

    #[test]
    fn a_root_is_built_as_a_flake() {
        let target = Target::Root(PathBuf::from("/root"));
        let (program, arguments) = written(
            &build_command(&target, &witness(Path::new("p.nxl")), None).expect("a command"),
        );
        assert_eq!(program, "nix");
        assert_eq!(
            arguments,
            ["build", "--no-link", "--print-build-logs", "/root#demo"]
        );
    }

    #[test]
    fn the_arguments_a_caller_adds_are_appended() {
        let target = Target::Root(PathBuf::from("/root"));
        let command = build_command(
            &target,
            &witness(Path::new("p.nxl")),
            Some("--option sandbox false"),
        )
        .expect("a command");
        let (_, arguments) = written(&command);
        assert_eq!(
            arguments,
            [
                "build",
                "--no-link",
                "--print-build-logs",
                "/root#demo",
                "--option",
                "sandbox",
                "false"
            ]
        );
    }
}
