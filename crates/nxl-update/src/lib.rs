//! What an update would change, before anything changes.
//!
//! A package states a version, a revision or a range; `track(…)` says where the answer comes
//! from. This crate finds those statements, asks a resolver what they would become now, and
//! reports the difference. Nothing here writes a file: the plan is a value, so a preview and
//! an apply share one answer.

pub mod apply;
pub mod git;
pub mod patch;
pub mod probe;
pub mod provenance;
pub mod provider;
pub mod read;
pub mod scan;
pub mod source;

use std::path::{Path, PathBuf};

use nxl_diagnostics::Span;
use nxl_syntax::ast;

use crate::read::{read_from_source, read_pattern_from_source, settle};

pub use scan::collect;

/// Where a tracked value's answer comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provider {
    /// The head of a branch: `githubBranchHead { owner, repo, branch, host }`.
    BranchHead {
        repository: Repository,
        branch: String,
    },
    /// The newest release: `githubReleases { owner, repo, host }`.
    Releases { repository: Repository },
    /// A branch of an arbitrary repository: `gitBranchHead { url, branch }`.
    GitBranch { url: String, branch: String },
    /// The newest tag a pattern accepts: `gitTags { url, tagPattern }`. The pattern names the
    /// version in its `(?<ver>…)` group.
    GitTags { url: String, pattern: String },
    /// A version only the source states: `fromSourceJson { path, pointer }`, read at the
    /// commit the package's own fetch tracks.
    SourceJson { path: String, pointer: String },
    /// A version only a file states, named by a pattern: `fromSourceRegex { path, pattern }`,
    /// read at the same commit. The pattern's first group is the answer.
    SourceRegex { path: String, pattern: String },
    /// A value only a build can produce: `fromBuild`.
    Settle,
    /// A provider this crate does not know; it is reported rather than guessed at.
    Unknown(String),
}

/// A repository a provider names, and the forge it lives on.
///
/// `host` is the forge's host name. Nothing is GitHub's in particular: `None` is
/// `github.com`, because that is where most tracked sources sit, and a repository on a
/// self-hosted forge states its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub host: Option<String>,
    pub owner: String,
    pub repo: String,
}

impl Repository {
    /// The host the repository is read from.
    pub fn host(&self) -> &str {
        self.host.as_deref().unwrap_or(GITHUB)
    }

    /// The coordinates as a report writes them: `owner/repo`, or `host/owner/repo` when the
    /// repository is not on GitHub.
    pub fn describe(&self) -> String {
        match &self.host {
            Some(host) => format!("{host}/{}/{}", self.owner, self.repo),
            None => format!("{}/{}", self.owner, self.repo),
        }
    }

    /// The repository a clone URL names.
    ///
    /// `https://host/owner/repo(.git)`, `ssh://git@host/owner/repo` and the scp form
    /// `git@host:owner/repo.git` are read; the path may be nested, which is what a GitLab
    /// subgroup is. A URL that names no repository is not a source.
    pub fn from_url(url: &str) -> Option<Repository> {
        let (host, path) = match url.split_once("://") {
            Some((_, rest)) => {
                let rest = rest.split_once('@').map_or(rest, |(_, after)| after);
                rest.split_once('/')?
            }
            // `git@host:owner/repo.git`: the separator is a colon rather than a slash.
            None => {
                let (host, path) = url.split_once(':')?;
                let host = host.rsplit_once('@').map_or(host, |(_, after)| after);
                (host, path)
            }
        };
        let host = host.trim_end_matches('/');
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let (owner, repo) = path.rsplit_once('/')?;
        if host.is_empty() || owner.is_empty() || repo.is_empty() {
            return None;
        }
        Some(Repository {
            host: (host != GITHUB).then(|| host.to_string()),
            owner: owner.to_string(),
            repo: repo.to_string(),
        })
    }
}

/// The forge a repository sits on when its declaration names none.
pub const GITHUB: &str = "github.com";

/// The fetch a tracked value belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub repository: Repository,
    /// The literal the fetch's `rev` states, when it tracks one.
    pub rev: Option<String>,
}

/// One value a package tracks.
#[derive(Debug, Clone, PartialEq)]
pub struct Tracked {
    pub package: String,
    /// `@witness("id")`: the node this value is locked under. A value that names one is
    /// recorded by its own name rather than by the declaration and binding around it, so the
    /// lock does not depend on the shape of the file that states it.
    pub witness: Option<String>,
    /// The attribute the value belongs to, such as `version` or `rev`; it names the lock node.
    pub attribute: Option<String>,
    /// The literal the source states.
    pub literal: String,
    /// The fetch this value belongs to, when it sits inside one: `fetchGitHub { owner, repo,
    /// rev = track(…) }`. A version read out of the source needs it.
    pub source: Option<Source>,
    /// `@inline`: the answer is written into the source rather than the lock.
    pub inline: bool,
    /// `@frozen`: the value does not move.
    pub frozen: bool,
    pub provider: Provider,
    /// The whole `track(…)` expression, for a diagnostic.
    pub span: Span,
    /// The literal the source states, for an `@inline` rewrite.
    pub literal_span: Span,
    pub file: PathBuf,
}

/// The answer a resolver gives, or why it gave none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    UpToDate,
    Move(String),
    Frozen,
    Unsupported(String),
    /// A provider that needs something the plan does not have, such as the source tree.
    Needs(String),
    Failed(String),
}

pub trait Resolver {
    /// The commit or version a provider answers with now.
    fn resolve(&self, provider: &Provider) -> Result<String, String>;

    /// The answer a version provider gives within the range the source states. A resolver
    /// that knows the tags can pick the newest one inside it; the default accepts the single
    /// answer only when it fits.
    fn resolve_version(&self, provider: &Provider, constraint: &str) -> Result<String, String> {
        let answer = self.resolve(provider)?;
        match crate::git::version_numbers(&answer) {
            Some(numbers) if !crate::git::satisfies(&numbers, constraint) => {
                Err(format!("`{answer}` is not within `{constraint}`"))
            }
            _ => Ok(answer),
        }
    }

    /// A text file at a commit, which `fromSourceJson` needs.
    fn read(&self, source: &Source, rev: &str, path: &str) -> Result<String, String> {
        let _ = (source, rev, path);
        Err("no reader".to_string())
    }

    /// The source tree at a commit, for a caller that classifies patches against it. The
    /// caller removes the directory when it is done.
    fn tree(&self, source: &Source, rev: &str) -> Result<std::path::PathBuf, String> {
        let _ = (source, rev);
        Err("no tree reader".to_string())
    }
}

/// A resolver with a fixed table, which is what the tests use.
#[derive(Default)]
pub struct Fixed {
    answers: Vec<(Provider, String)>,
}

impl Fixed {
    pub fn new() -> Fixed {
        Fixed::default()
    }

    pub fn with(mut self, provider: Provider, answer: impl Into<String>) -> Fixed {
        self.answers.push((provider, answer.into()));
        self
    }
}

impl Resolver for Fixed {
    fn resolve(&self, provider: &Provider) -> Result<String, String> {
        self.answers
            .iter()
            .find(|(known, _)| known == provider)
            .map(|(_, answer)| answer.clone())
            .ok_or_else(|| "no answer".to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub tracked: Tracked,
    pub answer: Answer,
}

impl Change {
    pub fn is_pending(&self) -> bool {
        matches!(self.answer, Answer::Move(_))
    }
}

/// What a plan may consult: the providers, the witnesses already recorded, and a way to
/// settle what only a build produces.
pub struct Context<'a> {
    pub resolver: &'a dyn Resolver,
    pub lock: Option<&'a nxl_lock::Lockfile>,
    pub probe: Option<&'a dyn probe::Probe>,
}

impl<'a> Context<'a> {
    pub fn new(resolver: &'a dyn Resolver) -> Context<'a> {
        Context {
            resolver,
            lock: None,
            probe: None,
        }
    }

    pub fn with_lock(mut self, lock: &'a nxl_lock::Lockfile) -> Context<'a> {
        self.lock = Some(lock);
        self
    }

    pub fn with_probe(mut self, probe: &'a dyn probe::Probe) -> Context<'a> {
        self.probe = Some(probe);
        self
    }
}

/// Plans the update of every tracked value in one file.
pub fn plan(file: &ast::File, source: &Path, resolver: &dyn Resolver) -> Vec<Change> {
    plan_with(file, source, &Context::new(resolver))
}

pub fn plan_with(file: &ast::File, source: &Path, context: &Context<'_>) -> Vec<Change> {
    let resolver = context.resolver;
    let tracked = collect(file, source);
    // A version read out of the source depends on the commit the fetch resolved to, so the
    // revisions are answered first and the answers are then used by the readers.
    let revisions: Vec<(String, String)> = tracked
        .iter()
        .filter(|tracked| {
            !tracked.frozen
                && matches!(
                    tracked.provider,
                    Provider::BranchHead { .. } | Provider::GitBranch { .. }
                )
        })
        .filter_map(|tracked| {
            resolver
                .resolve(&tracked.provider)
                .ok()
                .map(|answer| (tracked.package.clone(), answer))
        })
        .collect();
    tracked
        .into_iter()
        .map(|tracked| {
            let answer = if tracked.frozen {
                Answer::Frozen
            } else if let Provider::Unknown(name) = &tracked.provider {
                // The name as the source wrote it: the verdict says nothing was read, and the
                // caller names it back to the person who wrote it.
                Answer::Unsupported(name.clone())
            } else if matches!(tracked.provider, Provider::Settle) {
                settle(&tracked, context)
            } else if let Provider::SourceJson { path, pointer } = &tracked.provider {
                read_from_source(&tracked, path, pointer, &revisions, resolver)
            } else if let Provider::SourceRegex { path, pattern } = &tracked.provider {
                read_pattern_from_source(&tracked, path, pattern, &revisions, resolver)
            } else {
                match resolver.resolve_version(&tracked.provider, &tracked.literal) {
                    // A literal written as a range is the question, not the answer, so the
                    // answer the lock already holds is what says whether anything moves: a
                    // second run would write the same node again.
                    Ok(answer)
                        if answer == tracked.literal
                            || recorded(context, &tracked) == Some(answer.as_str()) =>
                    {
                        Answer::UpToDate
                    }
                    Ok(answer) => Answer::Move(answer),
                    Err(reason) => Answer::Failed(reason),
                }
            };
            Change { tracked, answer }
        })
        .collect()
}

/// The answer the lock already records for a value, when it records one.
///
/// The node is the one the compiler reads the value from, so an `@inline` value — which has
/// no node — is answered by its literal alone.
fn recorded<'a>(context: &'a Context<'_>, tracked: &Tracked) -> Option<&'a str> {
    context.lock?.answer(&apply::lock_id(tracked))
}

/// The source two test modules read: a package with everything a tracked value can sit in.
#[cfg(test)]
pub(crate) mod fixtures {
    use std::path::PathBuf;
    use std::sync::Arc;

    use nxl_syntax::ast;

    pub(crate) fn parse_file(text: &str) -> ast::File {
        let parsed = nxl_syntax::parse(text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("pkg.nxl"))).file
    }

    pub(crate) const PACKAGE: &str = r#"
package demo<Sys: BuildEnv> {
  meta {
    version = @inline track("1.2.3") {
      provider = githubBranchHead { owner = "o", repo = "r", branch = "main" }
    }
    src = fetchGitHub({
      owner = "o"
      repo = "r"
      rev = @frozen track("abc123") {
        provider = githubBranchHead { owner = "o", repo = "r", branch = "main" }
      }
    })
  }
}
"#;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{PACKAGE, parse_file};

    fn branch_provider() -> Provider {
        Provider::BranchHead {
            repository: Repository {
                host: None,
                owner: "o".into(),
                repo: "r".into(),
            },
            branch: "main".into(),
        }
    }

    #[test]
    fn a_value_at_its_answer_is_up_to_date() {
        let file = parse_file(PACKAGE);
        let resolver = Fixed::new().with(branch_provider(), "1.2.3");
        let changes = plan(&file, Path::new("pkg.nxl"), &resolver);
        assert_eq!(changes[0].answer, Answer::UpToDate);
    }

    #[test]
    fn a_moved_answer_is_a_pending_change() {
        let file = parse_file(PACKAGE);
        let resolver = Fixed::new().with(branch_provider(), "1.2.4");
        let changes = plan(&file, Path::new("pkg.nxl"), &resolver);
        assert_eq!(changes[0].answer, Answer::Move("1.2.4".into()));
        assert!(changes[0].is_pending());
        // the second value is frozen, so it is reported as frozen rather than moved
        assert_eq!(changes[1].answer, Answer::Frozen);
    }

    #[test]
    fn a_value_the_lock_already_records_is_up_to_date() {
        // A ranged literal is the question; the answer is what the lock holds, so a second
        // `nxl update` over the same tree reports nothing to do.
        let file = parse_file(
            r#"
package demo<Sys: BuildEnv> {
  meta {
    version = track("^1") {
      provider = githubBranchHead { owner = "o", repo = "r", branch = "main" }
    }
  }
}
"#,
        );
        let resolver = Fixed::new().with(branch_provider(), "1.4.0");
        let mut lock = nxl_lock::Lockfile::default();
        lock.record("demo.version", nxl_lock::Kind::Settled, "1.4.0", None);
        let context = Context::new(&resolver).with_lock(&lock);
        assert_eq!(
            plan_with(&file, Path::new("pkg.nxl"), &context)[0].answer,
            Answer::UpToDate
        );
        // without one, the range is still a question, and the answer is pending
        assert_eq!(
            plan(&file, Path::new("pkg.nxl"), &resolver)[0].answer,
            Answer::Move("1.4.0".into())
        );
    }

    #[test]
    fn a_resolver_that_fails_is_reported_not_guessed() {
        let file = parse_file(PACKAGE);
        let changes = plan(&file, Path::new("pkg.nxl"), &Fixed::new());
        assert_eq!(changes[0].answer, Answer::Failed("no answer".into()));
    }

    #[test]
    fn a_clone_url_names_the_repository_and_its_forge() {
        let github = Repository::from_url("https://github.com/o/r.git").expect("a repository");
        assert_eq!(
            github,
            Repository {
                host: None,
                owner: "o".into(),
                repo: "r".into()
            }
        );
        // A nested path is a GitLab subgroup, and the host keeps its name.
        assert_eq!(
            Repository::from_url("https://gitlab.example.com/group/sub/r"),
            Some(Repository {
                host: Some("gitlab.example.com".into()),
                owner: "group/sub".into(),
                repo: "r".into()
            })
        );
        assert_eq!(
            Repository::from_url("git@codeberg.org:o/r.git"),
            Some(Repository {
                host: Some("codeberg.org".into()),
                owner: "o".into(),
                repo: "r".into()
            })
        );
        assert_eq!(Repository::from_url("https://example.com"), None);
    }

    #[test]
    fn an_unknown_provider_is_named() {
        let file = parse_file(
            r#"
package demo<Sys: BuildEnv> {
  meta {
    version = track("1.0") { provider = fromSourceJson { path = "a.json" } }
  }
}
"#,
        );
        let changes = plan(&file, Path::new("pkg.nxl"), &Fixed::new());
        assert!(
            matches!(&changes[0].answer, Answer::Unsupported(name) if name.contains("fromSourceJson")),
            "{:#?}",
            changes[0].answer
        );
    }
}
