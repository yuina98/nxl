//! Finding the statements a package body writes: the `track(…)` calls and the values only a
//! build settles, with the annotation and the attribute each belongs to.

use std::path::Path;

use nxl_diagnostics::Span;
use nxl_syntax::ast;

use crate::provider::{provider_of, provider_of_call, render};
use crate::read::source_of;
use crate::{Provider, Repository, Source, Tracked};

/// A fetch the file states: a call whose nar hash comes from the lock, with the places a
/// reader would open to see what the value is.
#[derive(Debug, Clone, PartialEq)]
pub struct Fetch {
    pub package: String,
    /// The binding that holds the call: `let archive = fetch…` names the node `archive`.
    pub binding: Option<String>,
    /// `@witness("id")` on the call, which names the node instead of the binding.
    pub witness: Option<String>,
    /// The repository the call fetches, when its record names one and asks for a commit.
    pub source: Option<Source>,
    /// The call, whose first line a fetch with no written hash sends the reader to.
    pub span: Span,
    /// The `hash = …` field, which holds the value when the file states one.
    pub hash_span: Option<Span>,
    /// The function the call names — `fetchFromGitHub`, this repository's `fetchGitHub`,
    /// `fetchurl` — which says what its record asks for and how its tree is hashed.
    pub callee: Option<String>,
    /// The record the call is given: where the revision and the hash are written, which a
    /// bump has to read and rewrite.
    pub record: Option<ast::RecordExpr>,
    /// The hash the file writes, when the field is a plain string. An `@inline` source keeps
    /// its hash here, so this is the value a bump compares against and rewrites.
    pub hash_text: Option<String>,
}

impl Fetch {
    /// The lock node its nar hash is recorded under. The compiler asks for the same id.
    pub fn id(&self) -> String {
        if let Some(id) = &self.witness {
            return id.clone();
        }
        match &self.binding {
            Some(binding) => nxl_lock::node_id(&self.package, binding),
            None => self.package.clone(),
        }
    }
}

/// What one file states: the values that need a lock node, and the fetches whose nar hash
/// the lock holds.
#[derive(Debug, Default)]
pub struct Scanned {
    pub values: Vec<Tracked>,
    pub fetches: Vec<Fetch>,
}

/// The fields a fetch may write its hash in; the name convention is what the elaborator
/// reads too, so a fetch of its own gets the same treatment.
pub(crate) const HASH_FIELDS: [&str; 3] = ["hash", "sha256", "narHash"];

/// Every witness a file states, with the declaration and the binding it belongs to.
///
/// A witness is a `track(…)` call or a value that comes from a build, wherever it sits: a
/// package states one for its source, a module for a hash it fetches, an input for a
/// revision. The scan walks the whole file rather than a package body, so a value that needs
/// a lock node is found without the file having to be a package.
pub fn collect(file: &ast::File, source: &Path) -> Vec<Tracked> {
    scanned(file, source).values
}

/// Every value and every fetch a file states.
pub fn scanned(file: &ast::File, source: &Path) -> Scanned {
    let mut tracked = Vec::new();
    let mut fetches: Vec<Fetch> = Vec::new();
    // A declaration that is a package names itself; anything else is named by its file,
    // which is the name a bundle holds for it too.
    let stem = source
        .file_stem()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    for item in &file.items {
        match &item.kind {
            ast::ItemKind::Package(package) => {
                for body in &package.body {
                    scan_item(body, &package.name, source, &mut tracked, &mut fetches);
                }
            }
            ast::ItemKind::Module(module) => {
                for body in &module.body {
                    scan_item(body, &stem, source, &mut tracked, &mut fetches);
                }
            }
            ast::ItemKind::Let(item) => visit(
                &item.value,
                &stem,
                pattern_name(&item.pattern),
                source,
                &mut tracked,
                &mut fetches,
            ),
            ast::ItemKind::Expr(expr) => {
                visit(expr, &stem, None, source, &mut tracked, &mut fetches)
            }
            // A declaration's own `outputs` and its bindings hold the values a flake hands
            // out, and an input's revision is one of them.
            ast::ItemKind::Flake(flake) => {
                if let Some(outputs) = &flake.outputs {
                    visit(outputs, &stem, None, source, &mut tracked, &mut fetches);
                }
                for binding in &flake.bindings {
                    visit(
                        &binding.value,
                        &stem,
                        pattern_name(&binding.pattern),
                        source,
                        &mut tracked,
                        &mut fetches,
                    );
                }
            }
            _ => {}
        }
    }
    // A version read out of the source names only a file and a pointer; the fetch that
    // carries the source is its sibling in the same package.
    let mut sources: Vec<(String, Source)> = tracked
        .iter()
        .filter_map(|value| {
            value
                .source
                .clone()
                .map(|source| (value.package.clone(), source))
        })
        .collect();
    sources.extend(fetches.iter().filter_map(|fetch| {
        fetch
            .source
            .clone()
            .map(|source| (fetch.package.clone(), source))
    }));
    for value in &mut tracked {
        if value.source.is_none()
            && matches!(
                value.provider,
                Provider::SourceJson { .. } | Provider::SourceRegex { .. }
            )
        {
            value.source = sources
                .iter()
                .find(|(package, _)| *package == value.package)
                .map(|(_, source)| source.clone());
        }
    }
    Scanned {
        values: tracked,
        fetches,
    }
}

/// The name a `let` pattern binds, when it binds one.
fn pattern_name(pattern: &ast::Pattern) -> Option<String> {
    match pattern {
        ast::Pattern::Ident { name, .. } => Some(name.clone()),
        _ => None,
    }
}

/// One item of a declaration's body, with what a witness inside it belongs to.
fn scan_item(
    item: &ast::ModuleItem,
    name: &str,
    source: &Path,
    out: &mut Vec<Tracked>,
    fetches: &mut Vec<Fetch>,
) {
    match item {
        ast::ModuleItem::Let(item) => visit(
            &item.value,
            name,
            pattern_name(&item.pattern),
            source,
            out,
            fetches,
        ),
        // A reassignment states a value under the name it replaces, so a tracked source
        // written there is that name's.
        ast::ModuleItem::Assign(item) => visit(
            &item.value,
            name,
            Some(item.name.clone()),
            source,
            out,
            fetches,
        ),
        ast::ModuleItem::Build(build) => match build {
            ast::BuildItem::Section { entries, .. } => {
                for entry in entries {
                    visit(
                        &entry.value,
                        name,
                        Some(entry.path.join(".")),
                        source,
                        out,
                        fetches,
                    );
                }
            }
            ast::BuildItem::Builder(value) => visit(
                value,
                name,
                Some("builder".to_string()),
                source,
                out,
                fetches,
            ),
            ast::BuildItem::Phase { body, .. } => {
                for item in &body.items {
                    if let ast::ModuleItem::Build(inner) = item {
                        visit_build(inner, name, source, out, fetches);
                    }
                }
            }
            ast::BuildItem::Main(value) => visit(value, name, None, source, out, fetches),
            _ => {}
        },
        ast::ModuleItem::Emit(emit) => {
            if let Some(value) = &emit.value {
                visit(value, name, None, source, out, fetches);
            }
        }
        ast::ModuleItem::Options(block) => scan_options(&block.entries, name, source, out, fetches),
        ast::ModuleItem::Use(use_item) => {
            if let Some(arguments) = &use_item.arguments {
                for entry in &arguments.entries {
                    if let ast::RecordValue::Expr(value) = &entry.value {
                        visit(value, name, Some(entry_name(entry)), source, out, fetches);
                    }
                }
            }
        }
        ast::ModuleItem::Assert(item) => {
            visit(&item.condition, name, None, source, out, fetches);
            if let Some(message) = &item.message {
                visit(message, name, None, source, out, fetches);
            }
        }
        ast::ModuleItem::Expr(expr) => visit(expr, name, None, source, out, fetches),
        _ => {}
    }
}

fn scan_options(
    entries: &[ast::OptionEntry],
    name: &str,
    source: &Path,
    out: &mut Vec<Tracked>,
    fetches: &mut Vec<Fetch>,
) {
    for entry in entries {
        match entry {
            ast::OptionEntry::Field(field) => {
                if let Some(default) = &field.default {
                    visit(
                        default,
                        name,
                        Some(field.name.clone()),
                        source,
                        out,
                        fetches,
                    );
                }
            }
            ast::OptionEntry::Group { entries, .. } => {
                scan_options(entries, name, source, out, fetches)
            }
        }
    }
}

fn visit_build(
    build: &ast::BuildItem,
    package: &str,
    source: &Path,
    out: &mut Vec<Tracked>,
    fetches: &mut Vec<Fetch>,
) {
    if let ast::BuildItem::Section { entries, .. } = build {
        for entry in entries {
            visit(
                &entry.value,
                package,
                Some(entry.path.join(".")),
                source,
                out,
                fetches,
            );
        }
    }
    if let ast::BuildItem::Main(value) = build {
        visit(value, package, None, source, out, fetches);
    }
}

/// The name a call is written under: `fetchurl` for `fetchurl { … }` and for
/// `Sys.fetchurl { … }`, since a generic's field is the same fetch.
fn callee_name(expr: &ast::Expr) -> Option<&str> {
    let ast::ExprKind::Call { callee, .. } = &expr.kind else {
        return None;
    };
    match &callee.kind {
        ast::ExprKind::Name(name) => Some(name.as_str()),
        ast::ExprKind::Field {
            segment: ast::Segment::Name(name) | ast::Segment::Quoted(name),
            ..
        } => Some(name.as_str()),
        _ => None,
    }
}

pub(crate) fn entry_name(entry: &ast::RecordEntry) -> String {
    match &entry.key {
        ast::RecordKey::Path(path) => path
            .iter()
            .filter_map(|segment| match segment {
                ast::Segment::Name(name) | ast::Segment::Quoted(name) => Some(name.clone()),
                ast::Segment::Dynamic(_) => None,
            })
            .collect::<Vec<_>>()
            .join("."),
        ast::RecordKey::Type(name) => name.clone(),
    }
}

/// Walks an expression looking for `track(…)`, carrying the annotations written above it.
fn visit(
    expr: &ast::Expr,
    package: &str,
    attribute: Option<String>,
    source: &Path,
    out: &mut Vec<Tracked>,
    fetches: &mut Vec<Fetch>,
) {
    visit_in(expr, package, attribute, source, out, None, fetches)
}

fn visit_in(
    expr: &ast::Expr,
    package: &str,
    attribute: Option<String>,
    source: &Path,
    out: &mut Vec<Tracked>,
    source_ctx: Option<&Source>,
    fetches: &mut Vec<Fetch>,
) {
    // `fromBuild` asks a build for the value it stands for, and the annotation above it — if
    // there is one — names the node the answer is recorded under. Everywhere a value may be
    // written the same rule holds, so it is checked before the shape decides anything.
    let inner = expr.unannotated();
    let witness = expr.witness_id();
    if inner.settles_by_build() {
        out.push(Tracked {
            package: package.to_string(),
            witness,
            attribute: inner.settled_attribute().or(attribute),
            literal: "fromBuild".to_string(),
            source: source_ctx.cloned(),
            inline: false,
            frozen: false,
            provider: Provider::Settle,
            span: inner.span.clone(),
            literal_span: inner.span.clone(),
            file: source.to_path_buf(),
        });
        return;
    }
    match &expr.kind {
        ast::ExprKind::Attributed { attrs, value } => {
            let mut annotations: Vec<&str> = attrs.iter().map(|attr| attr.name.as_str()).collect();
            annotations.sort();
            // `@witness("id")` names the lock node outright; it is not a flag, so it is read
            // here rather than in the annotation list.
            let witness = expr.witness_id();
            // `@witness("id", provider) "1.2.3"`: the annotation carries the probe itself, so
            // the literal needs no `track(…)` around it. The value is the literal the witness
            // stands for; anything else is a value a probe cannot answer for.
            if let (Some(id), Some(probe)) = (
                &witness,
                attrs
                    .iter()
                    .find(|attr| attr.name == "witness")
                    .and_then(|attr| attr.args.get(1)),
            ) && let ast::ExprKind::Str(text) = &value.kind
            {
                out.push(Tracked {
                    package: package.to_string(),
                    witness: Some(id.clone()),
                    attribute: attribute.clone(),
                    literal: ast::unquote(&text.raw),
                    source: source_ctx.cloned(),
                    inline: false,
                    frozen: false,
                    provider: provider_of_call(probe),
                    span: expr.span.clone(),
                    literal_span: value.span.clone(),
                    file: source.to_path_buf(),
                });
                return;
            }
            let before = out.len();
            let fetches_before = fetches.len();
            visit_annotated(
                value,
                package,
                attribute,
                source,
                &mut annotations,
                out,
                fetches,
            );
            for tracked in &mut out[before..] {
                if let Some(id) = &witness {
                    tracked.witness = Some(id.clone());
                }
            }
            // The compiler records a fetch under the name the annotation gives it, so the
            // position kept here is matched by the same id.
            for fetch in &mut fetches[fetches_before..] {
                if let Some(id) = &witness {
                    fetch.witness = Some(id.clone());
                }
            }
        }
        ast::ExprKind::Call { .. } => {
            // `track("x") { … }` is curried by the time it is lowered: the record is the
            // argument of a call whose function is the call that took the literal.
            let (head, arguments) = expr.flattened_call();
            // A fetch of a repository is the source a `fromSourceJson`/`fromSourceRegex`
            // provider reads, so its fields are visited with it in hand. What makes a call
            // one is its record — the repository it names and the `rev` it asks for — not the
            // name of the function: a fetcher this repository adds is the same thing.
            if let Some(record) = arguments.last()
                && let ast::ExprKind::Record(record) = &record.kind
            {
                let field = |wanted: &str| {
                    record.entries.iter().find_map(|entry| {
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
                // A fetch asks for a revision with `rev`, or with the `tag` it may state
                // instead; either names the tree the hash pins.
                let asked_for = record
                    .entries
                    .iter()
                    .any(|entry| matches!(entry_name(entry).as_str(), "rev" | "tag"));
                // The repository is named either by its coordinates — `fetchGitHub { owner,
                // repo }`, with `domain` when the forge is not GitHub — or by the URL it is
                // cloned from, which is how a repository on a forge other than GitHub is
                // written: `fetchGit { url = "…" }`.
                let repository = match (field("owner"), field("repo")) {
                    (Some(owner), Some(repo)) => Some(Repository {
                        host: field("domain").filter(|domain| domain != crate::GITHUB),
                        owner,
                        repo,
                    }),
                    _ => field("url").and_then(|url| Repository::from_url(&url)),
                };
                let source_ctx = match (repository, asked_for) {
                    (Some(repository), true) => Some(Source {
                        repository,
                        rev: record
                            .entries
                            .iter()
                            .find(|entry| matches!(entry_name(entry).as_str(), "rev" | "tag"))
                            .and_then(|entry| match &entry.value {
                                ast::RecordValue::Expr(value) => Some(value.clone()),
                                _ => None,
                            })
                            .and_then(|value| {
                                let (head, arguments) = value.flattened_call();
                                (head == Some("track"))
                                    .then(|| arguments.first().map(|first| render(first)))
                                    .flatten()
                            }),
                    }),
                    _ => None,
                };
                // A fetch takes its nar hash from the lock, so the lock's node for it is
                // named after the binding that holds the call and records the place the
                // value was asked for: the `hash = …` line when the file states one, the
                // call's first line otherwise. `@witness("id")` on the call names the node
                // outright.
                if source_ctx.is_some()
                    || callee_name(expr).is_some_and(|name| name.starts_with("fetch"))
                {
                    let hash_entry = record
                        .entries
                        .iter()
                        .find(|entry| HASH_FIELDS.contains(&entry_name(entry).as_str()));
                    fetches.push(Fetch {
                        package: package.to_string(),
                        binding: attribute.clone(),
                        witness: None,
                        source: source_ctx.clone(),
                        span: expr.span.clone(),
                        hash_span: hash_entry.and_then(|entry| match &entry.value {
                            ast::RecordValue::Expr(value) => Some(value.span.clone()),
                            _ => None,
                        }),
                        callee: callee_name(expr).map(str::to_string),
                        record: Some(record.clone()),
                        hash_text: hash_entry.and_then(|entry| match &entry.value {
                            ast::RecordValue::Expr(ast::Expr {
                                kind: ast::ExprKind::Str(text),
                                ..
                            }) if !text.raw.contains("${") => Some(ast::unquote(&text.raw)),
                            _ => None,
                        }),
                    });
                }
                if let Some(context) = source_ctx {
                    for entry in &record.entries {
                        if let ast::RecordValue::Expr(value) = &entry.value {
                            visit_in(
                                value,
                                package,
                                Some(entry_name(entry)),
                                source,
                                out,
                                Some(&context),
                                fetches,
                            );
                        }
                    }
                    return;
                }
            }
            if head == Some("track")
                && let Some(literal) = arguments.first()
            {
                let literal_span = literal.span.clone();
                let literal = match &literal.kind {
                    ast::ExprKind::Str(text) => ast::unquote(&text.raw),
                    _ => render(literal),
                };
                let provider = arguments
                    .get(1)
                    .map(|argument| provider_of(argument))
                    .unwrap_or(Provider::Unknown("no provider".into()));
                out.push(Tracked {
                    package: package.to_string(),
                    witness: None,
                    attribute: attribute.clone(),
                    literal,
                    source: source_of(&arguments, source_ctx),
                    inline: false,
                    frozen: false,
                    provider,
                    span: expr.span.clone(),
                    literal_span,
                    file: source.to_path_buf(),
                });
                return;
            }
            // The arguments of the chain are visited on their own, so a `track` nested in
            // one of them is found with its own head.
            for argument in &arguments {
                visit_in(
                    argument,
                    package,
                    attribute.clone(),
                    source,
                    out,
                    source_ctx,
                    fetches,
                );
            }
        }
        ast::ExprKind::Record(record) => {
            for entry in &record.entries {
                if let ast::RecordValue::Expr(value) = &entry.value {
                    // A field of a record is named by its key, which is the name a `fromBuild`
                    // inside it is recorded under when the value states none.
                    visit_in(
                        value,
                        package,
                        Some(entry_name(entry)),
                        source,
                        out,
                        source_ctx,
                        fetches,
                    );
                }
            }
        }
        ast::ExprKind::List(items) => {
            for item in items {
                visit_in(
                    item,
                    package,
                    attribute.clone(),
                    source,
                    out,
                    source_ctx,
                    fetches,
                );
            }
        }
        ast::ExprKind::Lambda(lambda) => visit_in(
            &lambda.body,
            package,
            attribute,
            source,
            out,
            source_ctx,
            fetches,
        ),
        ast::ExprKind::If(branch) => {
            visit_in(
                &branch.condition,
                package,
                attribute.clone(),
                source,
                out,
                source_ctx,
                fetches,
            );
            visit_in(
                &branch.then_branch,
                package,
                attribute.clone(),
                source,
                out,
                source_ctx,
                fetches,
            );
            if let Some(other) = &branch.else_branch {
                visit_in(other, package, attribute, source, out, source_ctx, fetches);
            }
        }
        ast::ExprKind::Ascribe { value, .. } => {
            visit_in(value, package, attribute, source, out, source_ctx, fetches)
        }
        // A package written as a value states the same witnesses a declaration does, and
        // they belong to the package the file declares.
        ast::ExprKind::Package(body) => {
            for item in &body.body {
                scan_item(item, package, source, out, fetches);
            }
        }
        _ => {}
    }
}

fn visit_annotated(
    value: &ast::Expr,
    package: &str,
    attribute: Option<String>,
    source: &Path,
    annotations: &mut Vec<&str>,
    out: &mut Vec<Tracked>,
    fetches: &mut Vec<Fetch>,
) {
    let before = out.len();
    visit(value, package, attribute, source, out, fetches);
    for tracked in &mut out[before..] {
        if annotations.contains(&"inline") {
            tracked.inline = true;
        }
        if annotations.contains(&"frozen") {
            tracked.frozen = true;
        }
    }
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
    fn a_tracked_literal_is_found_with_its_provider_and_annotations() {
        let file = parse_file(PACKAGE);
        let tracked = collect(&file, Path::new("pkg.nxl"));
        assert_eq!(tracked.len(), 2, "{tracked:#?}");
        assert_eq!(tracked[0].package, "demo");
        assert_eq!(tracked[0].attribute.as_deref(), Some("version"));
        assert_eq!(tracked[0].literal, "1.2.3");
        assert!(tracked[0].inline);
        assert!(!tracked[0].frozen);
        assert_eq!(tracked[0].provider, branch_provider());
        assert_eq!(tracked[1].attribute.as_deref(), Some("rev"));
        assert!(tracked[1].frozen);
    }

    #[test]
    fn a_settled_value_states_its_own_node() {
        let file = parse_file(
            r#"
module VendorMixin<Sys: BuildEnv> {
  options {
    vendorHash: ?Str = @witness("tool/vendor") fromBuild
  }
}
"#,
        );
        let tracked = collect(&file, Path::new("mixins/vendor.nxl"));
        assert_eq!(tracked.len(), 1, "{tracked:#?}");
        assert_eq!(tracked[0].witness.as_deref(), Some("tool/vendor"));
        assert_eq!(tracked[0].provider, Provider::Settle);
        assert_eq!(tracked[0].literal, "fromBuild");
    }

    #[test]
    fn a_witness_carries_its_own_probe() {
        // The annotation is enough: no `track(…)` around the literal, and the provider is the
        // second argument.
        let file = parse_file(
            r#"
module(config, lib, pkgs, ...) services.tool {
  let release = @witness("tool/release", githubReleases { owner = "o", repo = "r" }) "1.4.2"
  emit services.tool.version = release
}
"#,
        );
        let tracked = collect(&file, Path::new("services/tool.nxl"));
        assert_eq!(tracked.len(), 1, "{tracked:#?}");
        assert_eq!(tracked[0].witness.as_deref(), Some("tool/release"));
        assert_eq!(tracked[0].literal, "1.4.2");
        assert_eq!(tracked[0].attribute.as_deref(), Some("release"));
        assert_eq!(
            tracked[0].provider,
            Provider::Releases {
                repository: Repository {
                    host: None,
                    owner: "o".into(),
                    repo: "r".into()
                }
            }
        );
        assert_eq!(crate::apply::lock_id(&tracked[0]), "tool/release");
    }

    #[test]
    fn a_witness_annotation_names_the_lock_node() {
        let file = parse_file(
            r#"
package demo<Sys: BuildEnv> {
  meta {
    src = @witness("vendor/archive") fetchGitHub({
      owner = "o"
      repo = "r"
      rev = track("0000000000000000000000000000000000000000") {
        provider = githubBranchHead { owner = "o", repo = "r", branch = "main" }
      }
    })
  }
}
"#,
        );
        let tracked = collect(&file, Path::new("pkg.nxl"));
        assert_eq!(tracked.len(), 1, "{tracked:#?}");
        assert_eq!(tracked[0].witness.as_deref(), Some("vendor/archive"));
        assert_eq!(crate::apply::lock_id(&tracked[0]), "vendor/archive");
    }

    #[test]
    fn a_repository_on_another_forge_states_its_host() {
        let file = parse_file(
            r#"
package demo<Sys: BuildEnv> {
  meta {
    version = @inline track("1.2.3") {
      provider = githubBranchHead { host = "gitlab.example.com", owner = "o", repo = "r", branch = "main" }
    }
    src = fetchGit({
      url = "https://gitlab.example.com/o/r.git"
      rev = track("0000000000000000000000000000000000000000") {
        provider = fromSourceJson { path = "Cargo.toml", pointer = "/version" }
      }
      hash = "sha256-AAAA"
    })
  }
}
"#,
        );
        let tracked = collect(&file, Path::new("pkg.nxl"));
        let host = Some("gitlab.example.com".to_string());
        assert_eq!(
            tracked[0].provider,
            Provider::BranchHead {
                repository: Repository {
                    host: host.clone(),
                    owner: "o".into(),
                    repo: "r".into(),
                },
                branch: "main".into()
            }
        );
        // The file a provider reads comes from the fetch, whose URL names the same forge.
        let source = tracked[1].source.as_ref().expect("a source");
        assert_eq!(source.repository.host, host);
        assert_eq!(source.repository.host(), "gitlab.example.com");
        assert_eq!(tracked[1].provider.describe(), "Cargo.toml at /version");
        assert_eq!(
            tracked[0].provider.describe(),
            "gitlab.example.com/o/r@main"
        );
    }

    #[test]
    fn a_witness_outside_a_package_is_found_too() {
        // A module fetches a source of its own; the lock and the update do not need the file
        // to be a package to find it.
        let file = parse_file(
            r#"
module(config, lib, pkgs, ...) services.tool {
  let archive = fetchGitHub({
    owner = "o"
    repo = "r"
    rev = track("0000000000000000000000000000000000000000") {
      provider = githubBranchHead { owner = "o", repo = "r", branch = "main" }
    }
  })
  emit services.tool.src = archive
}
"#,
        );
        let tracked = collect(&file, Path::new("services/tool.nxl"));
        assert_eq!(tracked.len(), 1, "{tracked:#?}");
        assert_eq!(tracked[0].package, "tool");
        assert_eq!(tracked[0].attribute.as_deref(), Some("rev"));
        assert_eq!(tracked[0].provider, branch_provider());
    }

    const BUILD_PACKAGE: &str = r#"
package demo<Sys: BuildEnv> {
  build {
    source = Sys.buildNpmPackage({ npmDepsHash = fromBuild })
  }
}
"#;

    #[test]
    fn a_value_a_build_settles_is_tracked() {
        let file = parse_file(BUILD_PACKAGE);
        let tracked = collect(&file, Path::new("pkg.nxl"));
        assert_eq!(tracked.len(), 1, "{tracked:#?}");
        assert_eq!(tracked[0].attribute.as_deref(), Some("npmDepsHash"));
        assert_eq!(tracked[0].provider, Provider::Settle);
    }

    #[test]
    fn a_fetch_names_the_binding_that_holds_it() {
        // The lock records a fetch's nar hash as `<package>.<binding>`, and the position of
        // that node is the fetch itself, which a generic writes under a field name.
        let file = parse_file(
            r#"
package demo<Sys: BuildEnv> {
  let archive = Sys.fetchurl({
    url = "https://example.com/x"
  })
  src = archive
}
"#,
        );
        let scanned = scanned(&file, Path::new("pkg.nxl"));
        assert_eq!(scanned.fetches.len(), 1, "{:#?}", scanned.fetches);
        assert_eq!(scanned.fetches[0].id(), "demo.archive");
        // fetchurl names no repository, so it is no source for a version provider.
        assert!(scanned.fetches[0].source.is_none());
        assert!(scanned.fetches[0].hash_span.is_none());
    }
}
