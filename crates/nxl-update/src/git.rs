//! The resolver that asks the repositories themselves.
//!
//! Nothing here writes anything: it runs `git ls-remote`, which answers with refs without
//! fetching a tree, and it reads one file at a commit over the forge's raw-file path when a
//! provider asks for one.
//!
//! A repository states the host that serves it, and the host's software decides how a file at
//! a commit is addressed. The host name is the only thing a declaration writes, so the reading
//! is the convention `forge_of` states.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::{Provider, Repository, Resolver};

/// How long a question to a remote may take before it is abandoned.
const REMOTE_TIMEOUT: Duration = Duration::from_secs(60);

/// How often a running command is looked at while it runs.
const POLL: Duration = Duration::from_millis(50);

/// The software serving a forge, which decides where a file at a commit sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Forge {
    /// `github.com`: a file is served from `raw.githubusercontent.com`.
    Github,
    /// GitLab: `/-/raw/<rev>/<path>` beside the repository.
    Gitlab,
    /// Gitea, Forgejo and Codeberg: `/raw/commit/<rev>/<path>`.
    Gitea,
}

/// Which software serves a host.
///
/// A host with `gitlab` in its name is GitLab's; `github.com` is GitHub's; anything else is
/// read as Gitea's, which is what Gitea, Forgejo and Codeberg serve. The reading is a
/// convention rather than a fact about the host, so a forge that is neither and serves its
/// files elsewhere needs an entry here.
fn forge_of(host: &str) -> Forge {
    if host == crate::GITHUB {
        Forge::Github
    } else if host.contains("gitlab") {
        Forge::Gitlab
    } else {
        Forge::Gitea
    }
}

/// Where a repository is cloned from.
fn clone_url(repository: &Repository) -> String {
    format!(
        "https://{}/{}/{}.git",
        repository.host(),
        repository.owner,
        repository.repo
    )
}

/// Where one file of a repository at a commit is read from.
fn raw_url(repository: &Repository, rev: &str, path: &str) -> String {
    let host = repository.host();
    let (owner, repo) = (&repository.owner, &repository.repo);
    match forge_of(host) {
        Forge::Github => format!("https://raw.githubusercontent.com/{owner}/{repo}/{rev}/{path}"),
        Forge::Gitlab => format!("https://{host}/{owner}/{repo}/-/raw/{rev}/{path}"),
        Forge::Gitea => format!("https://{host}/{owner}/{repo}/raw/commit/{rev}/{path}"),
    }
}

/// Runs a command to completion, or stops it when it takes too long.
///
/// The pipes are drained by threads of their own: a command that fills one would otherwise
/// wait for a reader that is waiting for it to exit, and the timeout would fire on a command
/// that was working.
fn run(mut command: Command, timeout: Duration) -> Result<std::process::Output, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let stdout = child.stdout.take().expect("a piped stdout");
    let stderr = child.stderr.take().expect("a piped stderr");
    let drain = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    };
    let out = drain(Box::new(stdout));
    let err = drain(Box::new(stderr));
    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) => break status,
            None if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer within {}s", timeout.as_secs().max(1)));
            }
            None => std::thread::sleep(POLL),
        }
    };
    Ok(std::process::Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

/// A resolver that asks git over the network.
pub struct Git;

impl Git {
    pub fn new() -> Git {
        Git
    }

    /// The source tree at a commit: a shallow clone that fetches only that commit. The
    /// caller removes the directory when it is done.
    pub fn tree(&self, source: &crate::Source, rev: &str) -> Result<std::path::PathBuf, String> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nxl-tree-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let fail = |error: String| -> String {
            let _ = std::fs::remove_dir_all(&dir);
            error
        };
        let url = clone_url(&source.repository);
        std::fs::create_dir_all(&dir).map_err(|error| fail(error.to_string()))?;
        self.git_step(&dir, &["init", "-q"]).map_err(fail)?;
        self.git_step(&dir, &["remote", "add", "origin", &url])
            .map_err(fail)?;
        self.git_step(&dir, &["fetch", "--depth", "1", "-q", "origin", rev])
            .map_err(fail)?;
        self.git_step(&dir, &["checkout", "-q", "--detach", "FETCH_HEAD"])
            .map_err(fail)?;
        Ok(dir)
    }

    fn git_step(&self, dir: &std::path::Path, args: &[&str]) -> Result<(), String> {
        let mut command = Command::new("git");
        command.arg("-C").arg(dir);
        command.args(args);
        command.env("GIT_TERMINAL_PROMPT", "0");
        let output = run(command, REMOTE_TIMEOUT)?;
        if output.status.success() {
            return Ok(());
        }
        Err(String::from_utf8_lossy(&output.stderr)
            .lines()
            .next()
            .unwrap_or("git failed")
            .to_string())
    }

    /// The refs a repository publishes, as `(sha, refname)`.
    fn refs(&self, url: &str, patterns: &[&str]) -> Result<Vec<(String, String)>, String> {
        let mut command = Command::new("git");
        command.arg("ls-remote");
        // `git ls-remote <repository> [refs…]`: the repository comes first, then what to ask.
        command.arg(url);
        for pattern in patterns {
            command.arg(pattern);
        }
        // A private repository would otherwise wait at a password prompt with no one to
        // answer it, and the timeout would report that as a remote that never answered.
        command.env("GIT_TERMINAL_PROMPT", "0");
        let output = run(command, REMOTE_TIMEOUT)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(stderr
                .lines()
                .next()
                .unwrap_or("git ls-remote failed")
                .to_string());
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(text
            .lines()
            .filter_map(|line| {
                let mut parts = line.split_whitespace();
                let sha = parts.next()?.to_string();
                let name = parts.next()?.to_string();
                Some((sha, name))
            })
            .collect())
    }

    fn head_of(&self, url: &str, branch: &str) -> Result<String, String> {
        let wanted = format!("refs/heads/{branch}");
        self.refs(url, &[&wanted])?
            .into_iter()
            .find(|(_, name)| *name == wanted)
            .map(|(sha, _)| sha)
            .ok_or_else(|| format!("no branch `{branch}`"))
    }

    /// The newest release's version, which is the tag without the prefix it added: a package
    /// writes `rev = "v${version}"`, so the `v` belongs to the tag and not to the answer.
    fn newest_tag(&self, url: &str, constraint: Option<&str>) -> Result<String, String> {
        let tags = self.refs(url, &["refs/tags/*"])?;
        let mut best: Option<(Vec<u64>, String)> = None;
        for (_, name) in tags {
            let tag = tag_text(&name);
            let Some(numbers) = version_numbers(tag) else {
                continue;
            };
            if constraint.is_some_and(|constraint| !satisfies(&numbers, constraint)) {
                continue;
            }
            if best.as_ref().is_none_or(|(known, _)| numbers > *known) {
                best = Some((numbers, tag_version(tag).to_string()));
            }
        }
        best.map(|(_, version)| version)
            .ok_or_else(|| "no release tag".to_string())
    }
}

impl Git {
    /// Fetches one file at a commit through the forge's raw path, which is what
    /// `fromSourceJson` needs and all it needs.
    fn raw(&self, source: &crate::Source, rev: &str, path: &str) -> Result<String, String> {
        let url = raw_url(&source.repository, rev, path);
        let mut command = Command::new("curl");
        command
            .arg("--fail")
            .arg("--silent")
            .arg("--show-error")
            .arg("--location")
            .arg("--max-time")
            .arg(REMOTE_TIMEOUT.as_secs().to_string())
            .arg(&url);
        let output = run(command, REMOTE_TIMEOUT + Duration::from_secs(5))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(stderr.lines().next().unwrap_or("fetch failed").to_string());
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}

impl Resolver for Git {
    fn read(&self, source: &crate::Source, rev: &str, path: &str) -> Result<String, String> {
        self.raw(source, rev, path)
    }

    fn tree(&self, source: &crate::Source, rev: &str) -> Result<std::path::PathBuf, String> {
        Git::tree(self, source, rev)
    }

    fn resolve_version(&self, provider: &Provider, constraint: &str) -> Result<String, String> {
        match provider {
            Provider::Releases { repository } => {
                self.newest_tag(&clone_url(repository), Some(constraint))
            }
            Provider::GitTags { url, pattern } => {
                let tags = self.refs(url, &["refs/tags/*"])?;
                newest_matching(&tags, pattern, Some(constraint))
                    .ok_or_else(|| format!("no tag matches `{pattern}` within `{constraint}`"))
            }
            _ => self.resolve(provider),
        }
    }

    fn resolve(&self, provider: &Provider) -> Result<String, String> {
        match provider {
            Provider::BranchHead { repository, branch } => {
                self.head_of(&clone_url(repository), branch)
            }
            Provider::GitBranch { url, branch } => self.head_of(url, branch),
            Provider::Releases { repository } => self.newest_tag(&clone_url(repository), None),
            Provider::GitTags { url, pattern } => {
                let tags = self.refs(url, &["refs/tags/*"])?;
                newest_matching(&tags, pattern, None)
                    .ok_or_else(|| format!("no tag matches `{pattern}`"))
            }
            Provider::SourceJson { .. } | Provider::SourceRegex { .. } => {
                Err("read through `Resolver::read`".into())
            }
            Provider::Settle => Err("only a build settles this".into()),
            Provider::Unknown(name) => Err(format!("`{name}` has no resolver")),
        }
    }
}

/// The tag a ref names, without the parts the remote adds: `refs/tags/…` and the `^{}` a
/// peeled annotated tag carries.
fn tag_text(reference: &str) -> &str {
    let tag = reference.trim_start_matches("refs/tags/");
    tag.trim_end_matches("^{}")
}

/// The version a tag names, which is what a release provider answers with: `v1.2.3` is
/// `1.2.3`, because the `v` is the tag's own prefix and the package writes it in its `rev`.
fn tag_version(tag: &str) -> &str {
    tag.strip_prefix('v').unwrap_or(tag)
}

/// The numeric parts of a tag, so `1.2.10` sorts after `1.2.9`.
pub(crate) fn version_numbers(tag: &str) -> Option<Vec<u64>> {
    let tag = tag.trim_start_matches('v');
    let mut numbers = Vec::new();
    for part in tag.split('.') {
        // A suffix such as `-beta` takes the numeric prefix and stops the comparison.
        let digits: String = part
            .chars()
            .take_while(|character| character.is_ascii_digit())
            .collect();
        if digits.is_empty() {
            return None;
        }
        numbers.push(digits.parse().ok()?);
        if digits.len() != part.len() {
            break;
        }
    }
    if numbers.is_empty() {
        None
    } else {
        Some(numbers)
    }
}

/// The newest tag a pattern accepts, with the version taken from its `(?<ver>…)` group.
///
/// The patterns in the tree name a literal prefix and a dotted number
/// (`browser-v(?<ver>\d+\.\d+\.\d+)`), so this reads the prefix and then the digits rather
/// than carrying a regular-expression engine.
fn newest_matching(
    tags: &[(String, String)],
    pattern: &str,
    constraint: Option<&str>,
) -> Option<String> {
    let (prefix, shape) = split_pattern(pattern)?;
    let mut best: Option<(Vec<u64>, String)> = None;
    for (_, name) in tags {
        let tag = tag_text(name);
        let Some(rest) = tag.strip_prefix(&prefix) else {
            continue;
        };
        let Some(numbers) = match_shape(rest, &shape) else {
            continue;
        };
        if constraint.is_some_and(|constraint| !satisfies(&numbers, constraint)) {
            continue;
        }
        if best.as_ref().is_none_or(|(known, _)| numbers > *known) {
            best = Some((numbers, rest.to_string()));
        }
    }
    best.map(|(_, version)| version)
}

/// Splits `prefix(?<ver>…)suffix` into the literal prefix and the group's shape.
fn split_pattern(pattern: &str) -> Option<(String, String)> {
    let open = pattern.find("(?<ver>")?;
    let prefix = pattern[..open].to_string();
    let rest = &pattern[open + "(?<ver>".len()..];
    let close = rest.find(')')?;
    Some((prefix, rest[..close].to_string()))
}

/// Whether a version falls inside a caret range such as `^1`, `^1.2` or `^0.5`.
///
/// A literal that is not a range is the current answer rather than a constraint, so it
/// accepts anything a provider hands back.
pub(crate) fn satisfies(version: &[u64], constraint: &str) -> bool {
    let Some(rest) = constraint.strip_prefix('^') else {
        return true;
    };
    let Some(lower) = version_numbers(rest) else {
        return true;
    };
    let mut upper = lower.clone();
    let pivot = lower
        .iter()
        .position(|part| *part != 0)
        .unwrap_or(lower.len().saturating_sub(1));
    upper[pivot] += 1;
    for part in upper.iter_mut().skip(pivot + 1) {
        *part = 0;
    }
    let width = lower.len().max(upper.len()).max(version.len());
    let pad = |mut parts: Vec<u64>| {
        parts.resize(width, 0);
        parts
    };
    let version = pad(version.to_vec());
    pad(lower) <= version && version < pad(upper)
}

/// Matches `\d+\.\d+…` against the text and returns the numbers it holds.
fn match_shape(text: &str, shape: &str) -> Option<Vec<u64>> {
    let mut numbers = Vec::new();
    let mut rest = text;
    let mut first = true;
    for piece in shape.split("\\.") {
        if piece != "\\d+" {
            return None;
        }
        if !first {
            rest = rest.strip_prefix('.')?;
        }
        first = false;
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        numbers.push(digits.parse().ok()?);
        rest = &rest[digits.len()..];
    }
    if rest.is_empty() { Some(numbers) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(name: &str) -> (String, String) {
        ("sha".to_string(), format!("refs/tags/{name}"))
    }

    #[test]
    fn tags_compare_by_their_numbers() {
        assert!(version_numbers("1.2.10") > version_numbers("1.2.9"));
        assert_eq!(version_numbers("v2.0.0"), Some(vec![2, 0, 0]));
        assert_eq!(version_numbers("0.1.0-beta.1"), Some(vec![0, 1, 0]));
        assert_eq!(version_numbers("release"), None);
    }

    #[test]
    fn the_newest_matching_tag_wins() {
        let tags = vec![
            tag("v1.2.9"),
            tag("v1.2.10"),
            tag("v2.0.0-beta1"),
            tag("release"),
        ];
        assert_eq!(
            newest_matching(&tags, "v(?<ver>\\d+\\.\\d+\\.\\d+)", None),
            Some("1.2.10".to_string())
        );
    }

    #[test]
    fn a_release_tag_answers_with_the_version_it_names() {
        // The tag's own prefix is not part of the answer: `rev = "v${version}"` writes it.
        assert_eq!(tag_version("v5.0.0"), "5.0.0");
        assert_eq!(tag_version("5.0.0"), "5.0.0");
        // a peeled annotated tag and the ref's prefix are the remote's, not the version's
        assert_eq!(tag_text("refs/tags/v5.0.0^{}"), "v5.0.0");
    }

    #[test]
    fn a_prefixed_pattern_only_accepts_its_prefix() {
        let tags = vec![tag("browser-v1.0.0"), tag("desktop-v9.0.0")];
        assert_eq!(
            newest_matching(&tags, "browser-v(?<ver>\\d+\\.\\d+\\.\\d+)", None),
            Some("1.0.0".to_string())
        );
    }

    #[test]
    fn a_caret_range_picks_the_newest_tag_inside_it() {
        let tags = vec![tag("v1.2.9"), tag("v1.2.10"), tag("v2.0.0")];
        assert_eq!(
            newest_matching(&tags, "v(?<ver>\\d+\\.\\d+\\.\\d+)", Some("^1")),
            Some("1.2.10".to_string())
        );
        assert!(satisfies(&[1, 2, 10], "^1"));
        assert!(satisfies(&[0, 5, 3], "^0.5"));
        assert!(!satisfies(&[0, 6, 0], "^0.5"));
        assert!(!satisfies(&[2, 0, 0], "^1"));
        assert!(satisfies(&[2, 0, 0], "2.0.0"));
    }

    #[test]
    fn a_pattern_without_a_group_is_not_supported() {
        assert_eq!(split_pattern("v\\d+\\.\\d+"), None);
    }

    fn repository(host: Option<&str>) -> Repository {
        Repository {
            host: host.map(str::to_string),
            owner: "o".into(),
            repo: "r".into(),
        }
    }

    #[test]
    fn a_repository_is_cloned_from_the_host_it_names() {
        assert_eq!(clone_url(&repository(None)), "https://github.com/o/r.git");
        assert_eq!(
            clone_url(&repository(Some("git.example.com"))),
            "https://git.example.com/o/r.git"
        );
    }

    #[test]
    fn a_file_at_a_commit_is_read_where_the_forge_serves_it() {
        assert_eq!(
            raw_url(&repository(None), "abc", "Cargo.toml"),
            "https://raw.githubusercontent.com/o/r/abc/Cargo.toml"
        );
        assert_eq!(
            raw_url(&repository(Some("gitlab.example.com")), "abc", "Cargo.toml"),
            "https://gitlab.example.com/o/r/-/raw/abc/Cargo.toml"
        );
        assert_eq!(
            raw_url(&repository(Some("codeberg.org")), "abc", "Cargo.toml"),
            "https://codeberg.org/o/r/raw/commit/abc/Cargo.toml"
        );
    }

    #[test]
    fn a_command_that_does_not_finish_is_stopped() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let started = Instant::now();
        let error = run(command, Duration::from_millis(100)).expect_err("times out");
        assert!(error.contains("no answer"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
