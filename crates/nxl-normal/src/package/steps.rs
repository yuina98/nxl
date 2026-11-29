//! The order of a hook's steps, and the names a package body reads.
//!
//! A step's `before`/`after` edges order it among its siblings, and the argument list of the
//! generated function is what the body names that a caller supplies.

use std::collections::{BTreeMap, BTreeSet};

use nxl_elab::core::{ExprKind, Statement, TypedExpr};
use nxl_nix::{NixExpr, Selector};

/// One `phase <hook>.<step> { … }` before the hook is rendered.
#[derive(Clone)]
pub(super) struct Step {
    pub(super) name: String,
    pub(super) statements: Vec<Statement>,
    pub(super) value: Option<TypedExpr>,
    /// `(before?, other)`: this step comes before (or after) the named one.
    pub(super) order: Vec<(bool, String)>,
    /// `phase raw …`: the script is written whole, with no `runHook` calls around it.
    pub(super) raw: bool,
}

/// The steps of one hook in the order the source's `before`/`after` state.
///
/// The edges are what the steps say — `b before "a"` means `b` runs first — and the written
/// order breaks every tie. A name the hook does not have, and a cycle, leave the rest in the
/// order they were written.
pub(super) fn order_steps(steps: Vec<Step>) -> Vec<Step> {
    let names: Vec<String> = steps.iter().map(|step| step.name.clone()).collect();
    // `edges[i]` names the steps that must run before `i`.
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); steps.len()];
    for (index, step) in steps.iter().enumerate() {
        for (before, other) in &step.order {
            let Some(target) = names.iter().position(|name| name == other) else {
                continue;
            };
            if target == index {
                continue;
            }
            // `step before other` is one edge; `step after other` is the same edge reversed.
            if *before {
                edges[target].push(index);
            } else {
                edges[index].push(target);
            }
        }
    }
    // A cycle leaves no step ready, and the rest keep the order they were written in; the
    // sort is the same one a list an `emit` states comes through.
    let (order, _cycle) = crate::ordered_by_edges(steps.len(), &edges);
    let mut slots: Vec<Option<Step>> = steps.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|index| slots[index].take())
        .collect()
}

/// Whether the generated text mentions a name, which is only used to add `lib` to the
/// argument list when the metadata or an override needs it.
pub(super) fn body_mentions(expr: &NixExpr, name: &str) -> bool {
    nxl_nix::printer::print(expr)
        .split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .any(|word| word == name)
}

pub(super) fn capitalise(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
        None => String::new(),
    }
}

/// The literal a `track`/`sha256` chain states: the first argument of the application whose
/// head names the provider, whatever the chain is applied to afterwards.
fn witness(expr: &TypedExpr) -> Option<&TypedExpr> {
    let ExprKind::Call { callee, arguments } = &expr.kind else {
        return None;
    };
    if let ExprKind::Ambient(name) = &callee.kind
        && matches!(name.as_str(), "track" | "sha256")
    {
        return arguments.first();
    }
    witness(callee)
}

/// The packaging vocabulary, applied to every node of a package body.
pub(super) struct PackageRules<'a> {
    pub(super) generics: &'a [String],
    /// The answers the file's lock holds, by node id, which a package written as a value
    /// reads its `@witness` from.
    pub(super) answers: Option<&'a BTreeMap<String, String>>,
    /// The names the packages written as values read: each is an argument of the body they
    /// sit in, as the names the body itself reads are.
    pub(super) nested: std::cell::RefCell<BTreeSet<String>>,
}

impl PackageRules<'_> {
    /// `package { … }` in the body this package lowers: its derivation is the value, and the
    /// names it reads are this body's arguments.
    fn value(
        &self,
        package: &nxl_elab::CorePackage,
        lowering: &crate::lower::Lowering<'_>,
    ) -> NixExpr {
        let (value, arguments) = crate::package::Package {
            package,
            source: lowering.source().display().to_string(),
            target: lowering.target().clone(),
            link: lowering.link().clone(),
            // A value has no name of its own, so the answer a `track(…)` resolved for the
            // declaration beside it is not its own either; an `@witness` id is.
            version: package
                .version_witness
                .as_deref()
                .and_then(|id| self.answers.and_then(|answers| answers.get(id).cloned())),
            answers: self.answers,
            generics: self.generics.to_vec(),
            form: crate::package::Form::Value,
        }
        .lower_value();
        self.nested.borrow_mut().extend(arguments);
        value
    }
}

impl crate::lower::Rules for PackageRules<'_> {
    fn node(&self, expr: &TypedExpr, lowering: &crate::lower::Lowering<'_>) -> Option<NixExpr> {
        match &expr.kind {
            // A field of a package set that is passed whole is the argument of that name:
            // `Sys.tool` is `tool`. `Unstable` is passed whole, so its fields keep their prefix.
            ExprKind::Field {
                base,
                name,
                dynamic: None,
            } if base
                .reference()
                .is_some_and(|generic| self.generics.iter().any(|known| known == generic)) =>
            {
                if base.reference() == Some("Unstable") {
                    return Some(NixExpr::select(
                        NixExpr::ident("Unstable"),
                        [Selector::Name(name.clone())],
                    ));
                }
                Some(NixExpr::ident(name.clone()))
            }
            // `track(x)` and `track(x) { provider = … }` state a witness the lock decides:
            // the body is the literal they wrap, and the record after it says where it came
            // from, which the updater reads rather than the output.
            ExprKind::Call { .. } => witness(expr).map(|only| lowering.expression(only)),
            // `tests.rust = package { … }`: the derivation the body builds is the value.
            ExprKind::Package(package) => Some(self.value(package, lowering)),
            // `fetchGitHub` is this repository's name for what the target calls
            // `fetchFromGitHub`.
            ExprKind::Ambient(name) if name == "fetchGitHub" => {
                Some(NixExpr::ident("fetchFromGitHub"))
            }
            _ => None,
        }
    }
}

/// The names a package body reads that a caller supplies.
///
/// A `Local` is bound inside the body, so it is not one of them. An `Ambient` is, unless the
/// lowering binds it itself (`Sys`) or the set it comes from is passed whole (`Unstable`,
/// whose fields keep their prefix). A field of a set that is passed whole is the argument:
/// `Sys.tool` is `tool`.
pub(super) fn collect_arguments(
    value: &TypedExpr,
    generics: &[String],
    bound: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    nxl_elab::core::visit(value, &mut |expr| {
        match &expr.kind {
            ExprKind::Field {
                base,
                name,
                dynamic: None,
            } => {
                if let Some(generic) = base.reference()
                    && generics.iter().any(|known| known == generic)
                    && generic != "Unstable"
                {
                    out.insert(name.clone());
                }
            }
            ExprKind::Ambient(name) if name == "fetchGitHub" => {
                out.insert("fetchFromGitHub".to_string());
            }
            // The vocabulary the body is written in is not an argument: `track` and `sha256`
            // become the literal they wrap, and a provider only reaches the updater.
            // `pname` and `version` are bound by the `let` the lowering writes, so a body that
            // reads one is not asking a caller for it.
            ExprKind::Ambient(name) if matches!(name.as_str(), "pname" | "version") => {}
            ExprKind::Ambient(name)
                if matches!(name.as_str(), "track" | "sha256")
                    || name.starts_with("githubBranchHead")
                    || name.starts_with("githubReleases")
                    || name.starts_with("gitTags")
                    || name.starts_with("gitBranchHead")
                    || name.starts_with("fromSource") => {}
            ExprKind::Ambient(name) if name != nxl_core::reserved::SYS && !bound.contains(name) => {
                out.insert(name.clone());
            }
            // A package set the body names is an argument too, unless the lowering binds it:
            // `Sys` is the set the body is written against.
            ExprKind::Local { name, .. } => {
                if name != nxl_core::reserved::SYS && generics.iter().any(|generic| generic == name)
                {
                    out.insert(name.clone());
                }
            }
            _ => {}
        }
        false
    });
}
