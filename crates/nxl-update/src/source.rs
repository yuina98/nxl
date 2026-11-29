//! The tree a fetch pins, at the revision its source states.
//!
//! A revision and the hash of the tree it names are one fact: `nxl update` moves the first,
//! so it refreshes the second. The hash is the one the fetcher itself records, read from the
//! build that rejects a tree it did not expect — no second implementation of "unpack an
//! archive and hash the modes of what comes out", which is a thing only the fetcher knows.
//!
//! A revision this compiler cannot read out of the source (`rev = someExpression`) is
//! reported and left where it is: a hash written for the wrong tree is worse than a hash a
//! build rejects.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use nxl_lock::Lockfile;
use nxl_syntax::ast;

use crate::probe::{self, EXTRA_ARGS};
use crate::scan::{Fetch, entry_name};

/// A fetch whose hash pins the tree it is fetched from: the call to build, and what the file
/// records now.
pub struct Target {
    pub fetch: Fetch,
    /// The revision the `rev` — or the `tag` a fetch states instead — names now, when the
    /// fetch names one.
    pub rev: Option<String>,
    /// The hash the source writes, or the lock holds, for this fetch.
    pub recorded: Option<String>,
    /// The fetcher the call names, with the arguments it states.
    pub fetcher: Fetcher,
    /// What the answer is measured against: the revision the fetch asks for, or the url it
    /// reads. A recorded answer whose pairing differs from this one belongs to another tree.
    pub pairing: Option<String>,
}

/// A fetcher as the target language knows it: the attribute to call and its arguments.
pub struct Fetcher {
    pub name: String,
    pub fields: Vec<(String, Field)>,
}

/// An argument a fetch states as a value rather than as an expression.
pub enum Field {
    Str(String),
    Bool(bool),
    Int(i64),
}

impl Field {
    fn nix(&self) -> String {
        match self {
            Field::Str(text) => format!("\"{}\"", escape(text)),
            Field::Bool(flag) => flag.to_string(),
            Field::Int(number) => number.to_string(),
        }
    }
}

impl Fetcher {
    /// The call to build, with the hash the answer is measured against.
    ///
    /// The fetcher is the target language's own, from the `nixpkgs` the caller's registry
    /// names: `fetchFromGitHub` and its siblings unpack an archive and hash what comes out,
    /// which is why the answer is asked of them rather than computed here.
    fn expression(&self, hash: &str) -> String {
        let mut fields: String = self
            .fields
            .iter()
            .map(|(name, value)| format!("{name} = {}; ", value.nix()))
            .collect();
        fields.push_str(&format!("hash = \"{hash}\";"));
        format!(
            "let pkgs = (builtins.getFlake \"nixpkgs\").legacyPackages.${{builtins.currentSystem}}; in pkgs.{name} {{ {fields} }}",
            name = self.name,
        )
    }
}

/// The hashes a bump carries with it, and the fetches it cannot carry.
#[derive(Default)]
pub struct Planned {
    pub targets: Vec<Target>,
    /// The fetches whose hash could not be planned, with the reason.
    pub skipped: Vec<(String, String)>,
}

/// The fetches of the named packages whose hash has to follow their revision.
///
/// `answers` holds the answer the plan would write for each node it moves, so a preview sees
/// the revision an `--apply` would write without the tree being touched.
pub fn planned(
    file: &ast::File,
    path: &Path,
    lock: &Lockfile,
    answers: &BTreeMap<String, String>,
) -> Planned {
    let mut planned = Planned::default();
    for fetch in crate::scan::scanned(file, path).fetches {
        // A fetcher this does not know — the ones that vendor a dependency tree — is settled
        // by a build, so its hash is not one to measure here.
        let Some(name) = fetch.callee.as_deref().and_then(nixpkgs_name) else {
            continue;
        };
        let resolved = || {
            let fields = fields(&fetch, file, lock, answers)?;
            let pairing = pairing(&fetch, file, lock, answers)?;
            Some((fields, pairing))
        };
        match resolved() {
            Some((fields, pairing)) => {
                let recorded = fetch
                    .hash_text
                    .clone()
                    .or_else(|| lock.nar_hash_by_id(&fetch.id()).map(str::to_string));
                let rev = revision(&fetch, file, lock, answers);
                planned.targets.push(Target {
                    fetcher: Fetcher {
                        name: name.to_string(),
                        fields,
                    },
                    fetch,
                    rev,
                    recorded,
                    pairing: Some(pairing),
                });
            }
            None => planned.skipped.push((
                fetch.id(),
                "its revision or its arguments are not values this compiler reads".to_string(),
            )),
        }
    }
    planned
}

/// The witnesses a build settles, by package and node id: a `fromBuild` value, and the hash
/// of a fetch this compiler does not prefetch. Those are the ones a bump has to measure again.
pub fn build_settled(file: &ast::File, source: &Path) -> Vec<(String, String)> {
    let scanned = crate::scan::scanned(file, source);
    let mut witnesses: Vec<(String, String)> = scanned
        .values
        .iter()
        .filter(|value| value.provider == crate::Provider::Settle)
        .map(|value| (value.package.clone(), crate::apply::lock_id(value)))
        .collect();
    for fetch in scanned.fetches {
        if !is_prefetchable(&fetch) {
            witnesses.push((fetch.package.clone(), fetch.id()));
        }
    }
    witnesses.sort();
    witnesses.dedup();
    witnesses
}

/// Whether the hash this call records is one `nxl update` can measure by prefetching: a forge
/// archive, a url read as it is, a git checkout. A fetcher this does not know — the ones that
/// vendor a dependency tree — is settled by a build instead.
pub fn is_prefetchable(fetch: &Fetch) -> bool {
    fetch.callee.as_deref().and_then(nixpkgs_name).is_some()
}

/// The target language's name for a fetcher whose hash pins a forge archive, and `None` for a
/// call that is something else. `fetchGitHub` is this repository's spelling of
/// `fetchFromGitHub`, which is the only rename.
fn nixpkgs_name(callee: &str) -> Option<&'static str> {
    Some(match callee {
        "fetchGitHub" | "fetchFromGitHub" => "fetchFromGitHub",
        "fetchFromGitLab" => "fetchFromGitLab",
        "fetchFromGitea" => "fetchFromGitea",
        "fetchurl" => "fetchurl",
        "fetchzip" => "fetchzip",
        "fetchGit" | "fetchgit" => "fetchgit",
        _ => return None,
    })
}

/// What the recorded answer is measured against: the revision the fetch asks for, or — for a
/// fetch that only states a url — that url. A value whose pairing has moved belongs to another
/// tree, which is what says it has to be measured again.
fn pairing(
    fetch: &Fetch,
    file: &ast::File,
    lock: &Lockfile,
    answers: &BTreeMap<String, String>,
) -> Option<String> {
    if let Some(rev) = revision(fetch, file, lock, answers) {
        let source = fetch.source.as_ref()?;
        return Some(format!("{}@{}", source.repository.describe(), rev));
    }
    let record = fetch.record.as_ref()?;
    let entry = record
        .entries
        .iter()
        .find(|entry| entry_name(entry) == "url")?;
    let ast::RecordValue::Expr(value) = &entry.value else {
        return None;
    };
    let hint = nxl_lock::node_id(&fetch.package, "url");
    let url = text(value, Some(&hint), fetch, file, lock, answers)?;
    Some(format!("url:{url}"))
}

/// The fingerprint of the inputs a value only a build produces derives from: every answer the
/// package records for the sources it pins, so a moved source is a different fingerprint.
///
/// A settled node is left out: what it holds is what the fingerprint is compared against.
pub fn fingerprint(lock: &Lockfile, package: &str) -> String {
    let mut parts: Vec<String> = lock
        .ids_for(package)
        .into_iter()
        .filter(|id| {
            lock.nodes[*id]
                .kind
                .is_some_and(|kind| matches!(kind, nxl_lock::Kind::Url | nxl_lock::Kind::Revision))
        })
        .filter_map(|id| {
            let node = &lock.nodes[id];
            node.answer().map(|answer| format!("{id}={answer}"))
        })
        .collect();
    parts.sort();
    parts.join(" ")
}

/// The revision a fetch asks for now, read from the field that states it.
fn revision(
    fetch: &Fetch,
    file: &ast::File,
    lock: &Lockfile,
    answers: &BTreeMap<String, String>,
) -> Option<String> {
    let record = fetch.record.as_ref()?;
    let entry = ["rev", "tag"].iter().find_map(|wanted| {
        record
            .entries
            .iter()
            .find(|entry| entry_name(entry) == *wanted)
    })?;
    let ast::RecordValue::Expr(value) = &entry.value else {
        return None;
    };
    let field = entry_name(entry);
    let hint = nxl_lock::node_id(&fetch.package, &field);
    text(value, Some(&hint), fetch, file, lock, answers)
}

/// The arguments the call states, resolved: every field but the hash, which is what is being
/// measured.
fn fields(
    fetch: &Fetch,
    file: &ast::File,
    lock: &Lockfile,
    answers: &BTreeMap<String, String>,
) -> Option<Vec<(String, Field)>> {
    let record = fetch.record.as_ref()?;
    let mut fields = Vec::new();
    for entry in &record.entries {
        let name = entry_name(entry);
        if crate::scan::HASH_FIELDS.contains(&name.as_str()) {
            continue;
        }
        let ast::RecordValue::Expr(value) = &entry.value else {
            return None;
        };
        let hint = nxl_lock::node_id(&fetch.package, &name);
        let field = match &value.unannotated().kind {
            ast::ExprKind::Bool(flag) => Field::Bool(*flag),
            ast::ExprKind::Int(number) => Field::Int(*number),
            // Every other argument is asked for as text, which is what a revision is:
            // `rev = "v${version}"`, `rev = track(…)`, `tag = "v" + release`.
            _ => Field::Str(text(value, Some(&hint), fetch, file, lock, answers)?),
        };
        fields.push((name, field));
    }
    Some(fields)
}

/// The text a fetch field states now, with the answers a bump would write read first.
///
/// The shapes a revision is written as in this tree: a literal, an interpolation of a binding
/// (`"v${version}"`), a concatenation (`"v" + release`), a name bound to one of those, and a
/// `track(…)`, whose answer is the lock's or the source's own when the value is `@inline`.
fn text(
    expr: &ast::Expr,
    hint: Option<&str>,
    fetch: &Fetch,
    file: &ast::File,
    lock: &Lockfile,
    answers: &BTreeMap<String, String>,
) -> Option<String> {
    let expr = expr.unannotated();
    match &expr.kind {
        ast::ExprKind::Str(literal) => {
            let raw = ast::unquote(&literal.raw);
            substitute(&raw, fetch, file, lock, answers)
        }
        ast::ExprKind::Name(name) => {
            let hint = nxl_lock::node_id(&fetch.package, name);
            lookup(name, &hint, fetch, file, lock, answers)
        }
        ast::ExprKind::Binary {
            op: ast::BinaryOp::Add | ast::BinaryOp::Concat,
            left,
            right,
        } => {
            let left = text(left, None, fetch, file, lock, answers)?;
            let right = text(right, None, fetch, file, lock, answers)?;
            Some(format!("{left}{right}"))
        }
        ast::ExprKind::Call { .. } => {
            let (head, arguments) = expr.flattened_call();
            if head != Some("track") {
                return None;
            }
            let id = expr
                .witness_id()
                .or_else(|| hint.map(str::to_string))
                .unwrap_or_else(|| fetch.package.clone());
            // An answer the plan is about to write wins, then the lock's, and a value the
            // source pins with `@inline` is the literal it states.
            answers
                .get(&id)
                .cloned()
                .or_else(|| lock.answer(&id).map(str::to_string))
                .or_else(|| arguments.first().and_then(|first| literal_text(first)))
        }
        _ => None,
    }
}

/// A string with its `${…}` holes filled from the bindings, when every hole names one.
fn substitute(
    raw: &str,
    fetch: &Fetch,
    file: &ast::File,
    lock: &Lockfile,
    answers: &BTreeMap<String, String>,
) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find("${") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let close = after.find('}')?;
        let hole = after[..close].trim();
        let hint = nxl_lock::node_id(&fetch.package, hole);
        out.push_str(&lookup(hole, &hint, fetch, file, lock, answers)?);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// The text a name stands for: its binding's value, read through the same rules.
fn lookup(
    name: &str,
    hint: &str,
    fetch: &Fetch,
    file: &ast::File,
    lock: &Lockfile,
    answers: &BTreeMap<String, String>,
) -> Option<String> {
    let value = binding(file, name)?;
    text(value, Some(hint), fetch, file, lock, answers)
}

/// The expression a name is bound to in the file: a `let`, or a field the body assigns.
fn binding<'a>(file: &'a ast::File, name: &str) -> Option<&'a ast::Expr> {
    fn in_body<'a>(items: &'a [ast::ModuleItem], name: &str) -> Option<&'a ast::Expr> {
        items.iter().find_map(|item| match item {
            ast::ModuleItem::Let(statement) => match &statement.pattern {
                ast::Pattern::Ident { name: bound, .. } if bound == name => Some(&statement.value),
                _ => None,
            },
            ast::ModuleItem::Assign(statement) if statement.name == name => Some(&statement.value),
            // `src = …` at the top of a package body is a section entry, not a binding.
            ast::ModuleItem::Build(ast::BuildItem::Section { entries, .. }) => entries
                .iter()
                .find(|entry| entry.path.len() == 1 && entry.path[0] == name)
                .map(|entry| &entry.value),
            _ => None,
        })
    }
    file.items.iter().find_map(|item| match &item.kind {
        ast::ItemKind::Let(statement) => match &statement.pattern {
            ast::Pattern::Ident { name: bound, .. } if bound == name => Some(&statement.value),
            _ => None,
        },
        ast::ItemKind::Package(package) => in_body(&package.body, name),
        ast::ItemKind::Module(module) => in_body(&module.body, name),
        _ => None,
    })
}

/// The text a plain string literal states, which is what `track("…")` pins.
fn literal_text(expr: &ast::Expr) -> Option<String> {
    match &expr.unannotated().kind {
        ast::ExprKind::Str(literal) if !literal.raw.contains("${") => {
            Some(ast::unquote(&literal.raw))
        }
        _ => None,
    }
}

/// The placeholder a build rejects, which is `lib.fakeHash`'s value: a hash no store path holds,
/// so the fetcher always fetches and its failure states the hash the tree actually has.
const PLACEHOLDER: &str = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

/// The hash the tree at this fetch's revision has, asked of the fetcher itself.
///
/// The build is the fetcher's own, so `stripRoot`, submodules and the modes of what comes out
/// are its business. The hash it is given is the placeholder rather than the recorded one: a
/// fetched tree whose recorded hash is already in the store is answered without a fetch, and
/// then a revision whose tree moved would look unchanged.
pub fn nar_hash(fetcher: &Fetcher) -> Result<String, String> {
    let mut command = Command::new("nix");
    command
        .args(["build", "--impure", "--no-link", "--expr"])
        .arg(fetcher.expression(PLACEHOLDER))
        .env("LC_ALL", "C");
    if let Some(extra) = std::env::var(EXTRA_ARGS)
        .ok()
        .filter(|text| !text.trim().is_empty())
    {
        for argument in extra.split_whitespace() {
            command.arg(argument);
        }
    }
    let output = command
        .output()
        .map_err(|error| format!("`nix build` could not run: {error}"))?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        return Err(format!(
            "the fetcher accepted the placeholder hash; {}",
            probe::cause(&text)
        ));
    }
    probe::wanted_hash(&text).ok_or_else(|| probe::cause(&text))
}

/// A string as the target language spells one, for the expression a fetcher is built from.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' if chars.peek() == Some(&'{') => out.push_str("\\$"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::fixtures::parse_file;

    fn planned_for(source: &str, lock: &Lockfile, answers: &[(&str, &str)]) -> Planned {
        let file = parse_file(source);
        let answers = answers
            .iter()
            .map(|(id, answer)| (id.to_string(), answer.to_string()))
            .collect();
        planned(&file, Path::new("pkg.nxl"), lock, &answers)
    }

    #[test]
    fn an_interpolated_revision_is_read_with_the_answer_the_plan_writes() {
        let source = r#"
package demo<Sys: BuildEnv> {
  version = track("^1") {
    provider = githubReleases { owner = "o", repo = "r" }
  }
  src = fetchGitHub {
    owner = "o"
    repo = "r"
    rev = "v${version}"
    hash = "sha256-old"
  }
  meta { description = "demo" }
}
"#;
        let planned = planned_for(source, &Lockfile::default(), &[("demo.version", "1.4.0")]);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
        let target = &planned.targets[0];
        assert_eq!(target.rev.as_deref(), Some("v1.4.0"));
        assert_eq!(target.recorded.as_deref(), Some("sha256-old"));
        // the call the target language knows, with every argument the record states
        let call = target.fetcher.expression("sha256-x");
        assert!(call.contains("pkgs.fetchFromGitHub"), "{call}");
        assert!(call.contains("rev = \"v1.4.0\";"), "{call}");
        assert!(call.contains("owner = \"o\";"), "{call}");
        assert!(call.contains("hash = \"sha256-x\";"), "{call}");
        // the hash is what the build is asked about, not an argument of its own
        assert_eq!(call.matches("hash = ").count(), 1, "{call}");
    }

    #[test]
    fn a_revision_the_lock_holds_is_read_from_the_lock() {
        // `rev = track("…")` without `@inline`: the source keeps its literal, the lock holds
        // the commit, and that is the tree the hash pins.
        let source = r#"
package demo<Sys: BuildEnv> {
  let archive = fetchGitHub({
    owner = "o"
    repo = "r"
    rev = track("0000000000000000000000000000000000000000") {
      provider = githubBranchHead { owner = "o", repo = "r", branch = "main" }
    }
  })
  src = archive
  meta { description = "demo" }
}
"#;
        let lock = Lockfile::parse(
            "version = 2\n\n[nodes.\"demo.rev\"]\ntype = \"revision\"\nrev = \"1111111111111111111111111111111111111111\"\n",
        )
        .expect("parses");
        let planned = planned_for(source, &lock, &[]);
        let target = &planned.targets[0];
        assert_eq!(
            target.rev.as_deref(),
            Some("1111111111111111111111111111111111111111")
        );
        assert_eq!(target.fetch.id(), "demo.archive");
    }

    #[test]
    fn a_release_tag_names_the_revision_an_archive_is_asked_for() {
        let source = r#"
package demo<Sys: BuildEnv> {
  let release = "2026.11.0"
  src = fetchFromGitHub {
    owner = "bitwarden"
    repo = "clients"
    tag = "browser-v${release}"
  }
  meta { description = "demo" }
}
"#;
        let planned = planned_for(source, &Lockfile::default(), &[]);
        assert_eq!(
            planned.targets[0].rev.as_deref(),
            Some("browser-v2026.11.0")
        );
        assert_eq!(planned.targets[0].recorded, None);
    }

    #[test]
    fn a_fetcher_from_another_forge_keeps_its_name_and_its_domain() {
        let source = r#"
package demo<Sys: BuildEnv> {
  src = fetchFromGitLab {
    domain = "gitlab.com"
    owner = "pixivfe"
    repo = "PixivFE"
    rev = "e79b02671266c844b19ce17922d2531580579b28"
  }
  meta { description = "demo" }
}
"#;
        let planned = planned_for(source, &Lockfile::default(), &[]);
        let call = planned.targets[0].fetcher.expression("sha256-x");
        assert!(call.contains("pkgs.fetchFromGitLab"), "{call}");
        assert!(call.contains("domain = \"gitlab.com\";"), "{call}");
    }

    #[test]
    fn a_revision_that_is_not_a_string_is_reported_rather_than_guessed() {
        let source = r#"
package demo<Sys: BuildEnv> {
  src = fetchGitHub {
    owner = "o"
    repo = "r"
    rev = someExternalValue
  }
  meta { description = "demo" }
}
"#;
        let planned = planned_for(source, &Lockfile::default(), &[]);
        assert!(planned.targets.is_empty(), "{:?}", planned.skipped);
        assert_eq!(planned.skipped.len(), 1);
        assert_eq!(planned.skipped[0].0, "demo.src");
    }

    #[test]
    fn a_url_fetch_is_paired_with_the_url_it_reads() {
        // A `fetchurl` has no revision, so what its hash is measured against is its url: the
        // text the record states now, interpolations resolved.
        let source = r#"
package demo<Sys: BuildEnv> {
  let revision = "abc123"
  let model = Sys.fetchurl({
      url = "https://example.com/${revision}/model.onnx"
    })
  src = model
  meta { description = "demo" }
}
"#;
        let planned = planned_for(source, &Lockfile::default(), &[]);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
        let target = &planned.targets[0];
        assert_eq!(target.fetch.id(), "demo.model");
        assert_eq!(
            target.pairing.as_deref(),
            Some("url:https://example.com/abc123/model.onnx")
        );
        assert_eq!(target.fetcher.name, "fetchurl");
    }

    #[test]
    fn a_fetcher_that_vendors_a_tree_is_left_to_a_build() {
        // The hash of a dependency tree is what a build produces, so the plan does not offer
        // to prefetch it.
        let source = r#"
package demo<Sys: BuildEnv> {
  let store = Sys.fetchPnpmDeps({
      pname = "demo"
      version = "1"
      src = ./.
    })
  src = store
  meta { description = "demo" }
}
"#;
        let planned = planned_for(source, &Lockfile::default(), &[]);
        assert!(planned.targets.is_empty(), "{:?}", planned.targets.len());
        assert_eq!(
            build_settled(&parse_file(source), Path::new("pkg.nxl")),
            vec![("demo".to_string(), "demo.store".to_string())]
        );
    }

    #[test]
    fn the_fingerprint_is_every_source_the_package_pins() {
        // What a build-settled value derives from is the sources, and the commits they sit at;
        // its own value is not in the fingerprint, or it could never match itself.
        let lock = Lockfile::parse(
            "version = 2\n\n[nodes.\"demo.src\"]\ntype = \"url\"\nnar_hash = \"sha256-AAAA\"\n\n[nodes.\"demo.rev\"]\ntype = \"revision\"\nrev = \"abc\"\n\n[nodes.\"demo.npmDepsHash\"]\ntype = \"settled\"\nvalue = \"sha256-BBBB\"\n",
        )
        .expect("parses");
        assert_eq!(
            fingerprint(&lock, "demo"),
            "demo.rev=abc demo.src=sha256-AAAA"
        );
    }

    #[test]
    fn a_string_is_spelt_so_the_target_language_reads_it_back() {
        assert_eq!(escape("a\"b"), "a\\\"b");
        assert_eq!(escape("a${b}"), "a\\${b}");
        assert_eq!(escape("a\\b"), "a\\\\b");
    }
}
