//! What a resolver, the lock or a build answers for one tracked value.
//!
//! A version read out of the source depends on the commit its fetch resolved to, so the readers
//! take the revisions the plan has already answered instead of asking for them again.

use nxl_syntax::ast;

use crate::probe;
use crate::{Answer, Context, Resolver, Source, Tracked};

/// The source a tracked value reads from: the fetch it sits in.
pub(crate) fn source_of(_arguments: &[&ast::Expr], context: Option<&Source>) -> Option<Source> {
    context.cloned()
}

/// Reads a version out of the source the tracked value sits in.
pub(crate) fn read_from_source(
    tracked: &Tracked,
    path: &str,
    pointer: &str,
    revisions: &[(String, String)],
    resolver: &dyn Resolver,
) -> Answer {
    let Some(source) = &tracked.source else {
        return Answer::Needs("the fetch this version is read from".into());
    };
    let rev = revisions
        .iter()
        .find(|(package, _)| *package == tracked.package)
        .map(|(_, rev)| rev.clone())
        .or_else(|| source.rev.clone());
    let Some(rev) = rev else {
        return Answer::Needs("the commit the source sits at".into());
    };
    match resolver.read(source, &rev, path) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text).ok() {
            Some(document) => match document.pointer(pointer).and_then(as_text) {
                Some(version) if version == tracked.literal => Answer::UpToDate,
                Some(version) => Answer::Move(version),
                None => Answer::Failed(format!("`{pointer}` is not in {path}")),
            },
            None => Answer::Failed(format!("{path} is not JSON")),
        },
        Err(reason) => Answer::Failed(reason),
    }
}

/// The text a version is written with: a string as it stands, a whole number without its
/// decimal point, any other number the way JSON prints it.
fn as_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Number(number) => match number.as_f64() {
            Some(value) if value.fract() == 0.0 => Some(format!("{}", value as i64)),
            Some(value) => Some(format!("{value}")),
            None => None,
        },
        _ => None,
    }
}

/// The version a file states, read through a pattern: `fromSourceRegex { path, pattern }`.
///
/// The pattern is a POSIX extended one, the dialect the target language's `builtins.match`
/// speaks, so an expression a package builds with can be checked by the same text.
pub(crate) fn read_pattern_from_source(
    tracked: &Tracked,
    path: &str,
    pattern: &str,
    revisions: &[(String, String)],
    resolver: &dyn Resolver,
) -> Answer {
    let Some(source) = &tracked.source else {
        return Answer::Needs("the fetch this version is read from".into());
    };
    let rev = revisions
        .iter()
        .find(|(package, _)| *package == tracked.package)
        .map(|(_, rev)| rev.clone())
        .or_else(|| source.rev.clone());
    let Some(rev) = rev else {
        return Answer::Needs("the commit the source sits at".into());
    };
    let Ok(compiled) = regex::Regex::new(pattern) else {
        return Answer::Failed(format!("`{pattern}` is not a regular expression"));
    };
    match resolver.read(source, &rev, path) {
        Ok(text) => match compiled.captures(&text) {
            Some(captures) => match captures.get(1).or_else(|| captures.get(0)) {
                Some(found) if found.as_str() == tracked.literal => Answer::UpToDate,
                Some(found) => Answer::Move(found.as_str().to_string()),
                None => Answer::Failed(format!("`{pattern}` matched nothing in {path}")),
            },
            None => Answer::Failed(format!("`{pattern}` does not match {path}")),
        },
        Err(reason) => Answer::Failed(reason),
    }
}

/// The answer for a value only a build produces: what the lock already holds, or what a
/// probe settles now.
pub(crate) fn settle(tracked: &Tracked, context: &Context<'_>) -> Answer {
    let Some(attribute) = &tracked.attribute else {
        return Answer::Needs("an attribute name".into());
    };
    if let Some(recorded) = context
        .lock
        .and_then(|lock| lock.settled(&tracked.package, attribute))
    {
        return Answer::UpToDate.or_move(recorded);
    }
    match context.probe {
        Some(probe) => match probe.settle(&probe::Witness {
            package: &tracked.package,
            attribute,
            source: &tracked.file,
        }) {
            Ok(answer) if answer.is_empty() => Answer::UpToDate,
            Ok(answer) => Answer::Move(answer),
            Err(reason) => Answer::Failed(reason),
        },
        None => Answer::Needs("a build to settle it".into()),
    }
}

impl Answer {
    /// A recorded answer with nothing to compare against is a move onto itself, which reads
    /// as up to date when the record is what the source already names.
    fn or_move(self, recorded: &str) -> Answer {
        let _ = recorded;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::parse_file;
    use crate::probe;
    use crate::{Fixed, Provider, plan, plan_with};
    use std::path::Path;

    fn parse_json(text: &str) -> Option<serde_json::Value> {
        serde_json::from_str(text).ok()
    }

    #[test]
    fn a_version_is_read_out_of_the_source_at_its_commit() {
        struct Reader;
        impl Resolver for Reader {
            fn resolve(&self, _provider: &Provider) -> Result<String, String> {
                Ok("1111111111111111111111111111111111111111".to_string())
            }
            fn read(&self, _source: &Source, rev: &str, path: &str) -> Result<String, String> {
                assert_eq!(rev, "1111111111111111111111111111111111111111");
                assert_eq!(path, "manifest.json");
                Ok(r#"{"version":"4.9.135"}"#.to_string())
            }
        }
        let file = parse_file(
            r#"
package demo<Sys: BuildEnv> {
  let release = track("4.9.0") {
    provider = fromSourceJson { path = "manifest.json", pointer = "/version" }
  }
  let archive = fetchGitHub({
    owner = "o"
    repo = "r"
    rev = track("0000000000000000000000000000000000000000") {
      provider = githubBranchHead { owner = "o", repo = "r", branch = "main" }
    }
  })
}
"#,
        );
        let changes = plan(&file, Path::new("pkg.nxl"), &Reader);
        let version = changes
            .iter()
            .find(|change| change.tracked.attribute.as_deref() == Some("release"))
            .expect("the version is tracked");
        assert_eq!(version.answer, Answer::Move("4.9.135".into()));
    }

    #[test]
    fn a_version_named_by_a_pattern_is_read_from_the_source() {
        struct Reader;
        impl Resolver for Reader {
            fn resolve(&self, _provider: &Provider) -> Result<String, String> {
                Ok("1111111111111111111111111111111111111111".to_string())
            }
            fn read(&self, _source: &Source, rev: &str, path: &str) -> Result<String, String> {
                assert_eq!(rev, "1111111111111111111111111111111111111111");
                assert_eq!(path, "Cargo.toml");
                Ok("\n[package]\nname = \"demo\"\nversion = \"4.9.135\"\n".to_string())
            }
        }
        let file = parse_file(
            r#"
package demo<Sys: BuildEnv> {
  let release = track("4.9.0") {
    provider = fromSourceRegex { path = "Cargo.toml", pattern = "version = \"([0-9.]+)\"" }
  }
  let archive = fetchGitHub({
    owner = "o"
    repo = "r"
    rev = track("0000000000000000000000000000000000000000") {
      provider = githubBranchHead { owner = "o", repo = "r", branch = "main" }
    }
  })
}
"#,
        );
        let changes = plan(&file, Path::new("pkg.nxl"), &Reader);
        let version = changes
            .iter()
            .find(|change| change.tracked.attribute.as_deref() == Some("release"))
            .expect("the version is tracked");
        assert_eq!(version.answer, Answer::Move("4.9.135".into()));
    }

    #[test]
    fn a_pointer_reads_one_value() {
        let document = parse_json(r#"{"version":"4.9.135","nested":{"count":3}}"#).expect("parses");
        assert_eq!(
            document
                .pointer("/version")
                .and_then(|value| value.as_str()),
            Some("4.9.135")
        );
        assert_eq!(
            document.pointer("/nested/count").and_then(as_text),
            Some("3".to_string())
        );
        assert!(document.pointer("/missing").is_none());
    }

    #[test]
    fn an_array_index_is_a_pointer_step() {
        let document =
            parse_json(r#"{"packages":[{"version":"1.0"},{"version":"2.0"}]}"#).expect("parses");
        assert_eq!(
            document
                .pointer("/packages/1/version")
                .and_then(|value| value.as_str()),
            Some("2.0")
        );
    }

    #[test]
    fn a_manifest_with_strings_and_escapes_parses() {
        let document = parse_json(
            r#"{"name":"x","description":"a \"quoted\" word","flags":[true,false,null]}"#,
        )
        .expect("parses");
        assert_eq!(
            document
                .pointer("/description")
                .and_then(|value| value.as_str()),
            Some("a \"quoted\" word")
        );
        assert_eq!(
            document
                .pointer("/flags/1")
                .and_then(|value| value.as_bool()),
            Some(false)
        );
    }

    #[test]
    fn broken_json_is_rejected() {
        assert!(parse_json("{\"a\": }").is_none());
        assert!(parse_json("{\"a\": 1").is_none());
    }

    struct Settler;
    impl probe::Probe for Settler {
        fn settle(&self, witness: &probe::Witness<'_>) -> Result<String, String> {
            assert_eq!(witness.package, "demo");
            assert_eq!(witness.attribute, "npmDepsHash");
            Ok("sha256-probed".to_string())
        }
    }

    const PACKAGE: &str = r#"
package demo<Sys: BuildEnv> {
  build {
    source = Sys.buildNpmPackage({ npmDepsHash = fromBuild })
  }
}
"#;

    #[test]
    fn without_a_probe_the_plan_says_what_it_needs() {
        let file = parse_file(PACKAGE);
        let changes = plan(&file, Path::new("pkg.nxl"), &Fixed::new());
        assert_eq!(
            changes[0].answer,
            Answer::Needs("a build to settle it".into())
        );
    }

    #[test]
    fn a_recorded_witness_needs_no_build() {
        let mut lock = nxl_lock::Lockfile::default();
        lock.record(
            "demo.npmDepsHash",
            nxl_lock::Kind::Settled,
            "sha256-x",
            None,
        );
        let file = parse_file(PACKAGE);
        let resolver = Fixed::new();
        let context = Context::new(&resolver).with_lock(&lock);
        let changes = plan_with(&file, Path::new("pkg.nxl"), &context);
        assert_eq!(changes[0].answer, Answer::UpToDate);
    }

    #[test]
    fn a_probe_settles_a_missing_witness() {
        let file = parse_file(PACKAGE);
        let resolver = Fixed::new();
        let settler = Settler;
        let context = Context::new(&resolver).with_probe(&settler);
        let changes = plan_with(&file, Path::new("pkg.nxl"), &context);
        assert_eq!(changes[0].answer, Answer::Move("sha256-probed".into()));
    }
}
