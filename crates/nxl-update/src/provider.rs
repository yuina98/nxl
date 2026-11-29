//! What a `track(…)` call or a `@witness` annotation names as the origin of an answer.
//!
//! A provider is a record whose first entry is the call, so a name this crate does not know is
//! reported as `Provider::Unknown` rather than guessed at.

use nxl_syntax::ast;

use crate::Provider;
use crate::Repository;
use crate::scan::entry_name;

impl Provider {
    /// A short name for a report.
    pub fn describe(&self) -> String {
        match self {
            Provider::BranchHead { repository, branch } => {
                format!("{}@{branch}", repository.describe())
            }
            Provider::Releases { repository } => {
                format!("{} (releases)", repository.describe())
            }
            Provider::GitBranch { url, branch } => format!("{url}@{branch}"),
            Provider::GitTags { url, pattern } => format!("{url} ({pattern})"),
            Provider::SourceJson { path, pointer } => {
                format!("{path} at {pointer}")
            }
            Provider::SourceRegex { path, pattern } => {
                format!("{path} matching {pattern}")
            }
            Provider::Settle => "a build".to_string(),
            Provider::Unknown(name) => format!("{name} (unsupported)"),
        }
    }
}

/// The provider record a `track(…)` call names.
pub(crate) fn provider_of(record: &ast::Expr) -> Provider {
    let ast::ExprKind::Record(record) = &record.kind else {
        return Provider::Unknown(render(record));
    };
    // The provider is the record's first entry: `provider = githubBranchHead { … }`.
    let Some(first) = record.entries.first() else {
        return Provider::Unknown("empty provider".into());
    };
    let (name, body) = match &first.value {
        ast::RecordValue::Expr(ast::Expr {
            kind: ast::ExprKind::Call { callee, arguments },
            ..
        }) => match &callee.kind {
            ast::ExprKind::Name(name) => (name.clone(), arguments.first().cloned()),
            _ => (render(callee), None),
        },
        ast::RecordValue::Expr(other) => (render(other), None),
        _ => ("unknown".to_string(), None),
    };
    provider_named(name, body.as_ref())
}

/// A provider written as the call itself, which is what an annotation holds: `@witness("id",
/// githubBranchHead { … })`.
pub(crate) fn provider_of_call(expr: &ast::Expr) -> Provider {
    let ast::ExprKind::Call { callee, arguments } = &expr.kind else {
        return Provider::Unknown(render(expr));
    };
    let ast::ExprKind::Name(name) = &callee.kind else {
        return Provider::Unknown(render(callee));
    };
    provider_named(name.clone(), arguments.first())
}

/// What a provider name and the record it carries say.
fn provider_named(name: String, body: Option<&ast::Expr>) -> Provider {
    let body = body.expect("a provider call carries a record");
    let ast::ExprKind::Record(arguments) = &body.kind else {
        return Provider::Unknown(name);
    };
    let argument = |wanted: &str| -> Option<String> {
        arguments.entries.iter().find_map(|entry| {
            if entry_name(entry) != wanted {
                return None;
            }
            match &entry.value {
                ast::RecordValue::Expr(ast::Expr {
                    kind: ast::ExprKind::Str(text),
                    ..
                }) => Some(ast::unquote(&text.raw)),
                _ => None,
            }
        })
    };
    match name.as_str() {
        "githubBranchHead" => match (argument("owner"), argument("repo"), argument("branch")) {
            (Some(owner), Some(repo), Some(branch)) => Provider::BranchHead {
                repository: Repository {
                    host: argument("host"),
                    owner,
                    repo,
                },
                branch,
            },
            _ => Provider::Unknown(name),
        },
        "githubReleases" => match (argument("owner"), argument("repo")) {
            (Some(owner), Some(repo)) => Provider::Releases {
                repository: Repository {
                    host: argument("host"),
                    owner,
                    repo,
                },
            },
            _ => Provider::Unknown(name),
        },
        "gitBranchHead" => match (argument("url"), argument("branch")) {
            (Some(url), Some(branch)) => Provider::GitBranch { url, branch },
            _ => Provider::Unknown(name),
        },
        "gitTags" => match (
            argument("url"),
            argument("tagPattern").or(argument("pattern")),
        ) {
            // The pattern is written with NXL's escapes, so `\\d` reaches here as `\\d`.
            (Some(url), Some(pattern)) => Provider::GitTags {
                url,
                pattern: pattern.replace("\\\\", "\\"),
            },
            _ => Provider::Unknown(name),
        },
        "fromSourceJson" => match (argument("path"), argument("pointer")) {
            (Some(path), Some(pointer)) => Provider::SourceJson { path, pointer },
            _ => Provider::Unknown(name),
        },
        "fromSourceRegex" => match (argument("path"), argument("pattern")) {
            (Some(path), Some(pattern)) => Provider::SourceRegex { path, pattern },
            _ => Provider::Unknown(name),
        },
        _ => Provider::Unknown(name),
    }
}

/// A short rendering of an expression, enough to name an unsupported provider.
pub(crate) fn render(expr: &ast::Expr) -> String {
    match &expr.kind {
        ast::ExprKind::Name(name) => name.clone(),
        ast::ExprKind::Str(text) => text.raw.clone(),
        ast::ExprKind::Int(value) => value.to_string(),
        ast::ExprKind::Field { base, segment } => match segment {
            ast::Segment::Name(name) | ast::Segment::Quoted(name) => {
                format!("{}.{name}", render(base))
            }
            ast::Segment::Dynamic(_) => format!("{}.${{…}}", render(base)),
        },
        ast::ExprKind::Call { callee, .. } => format!("{}(…)", render(callee)),
        _ => "…".to_string(),
    }
}
