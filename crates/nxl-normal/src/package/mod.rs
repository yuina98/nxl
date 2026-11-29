//! Lowering a package body to the builder call.
//!
//! A package is a builder applied to an attribute set, and each item names one part of that
//! set: `need` an input list, `phase` a hook script, `build { … }` an attribute of the
//! derivation itself, `meta` the metadata. The names the body reads become the function's
//! arguments, which is how the target language hands a package its dependencies.

use std::collections::{BTreeMap, BTreeSet};

use nxl_elab::core::Statement;
use nxl_elab::{CoreBuild, CorePackage};
use nxl_nix::{Bind, NixExpr, Param, Selector};

use crate::lower::{LinkMode, Lowering};
use crate::rebase::OutputTarget;

mod merge;
mod runner;
mod steps;

use merge::{
    Writes, has_attribute, mark_intentional_version, merge_inputs, merge_meta, merge_passthru,
};
use runner::Runner;
use steps::{PackageRules, Step, body_mentions};

/// Whether the lowering is the file's function or the derivation a value stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// The `default.nix` of a package directory: a function of the packages it reads.
    File,
    /// `package { … }` where a value is expected: the derivation itself, whose names are
    /// read from the place it stands in.
    Value,
}

/// A package as the target language reads it: a function from the packages it uses to the
/// derivation it builds, or that derivation as a value.
pub struct Package<'a> {
    pub package: &'a CorePackage,
    /// The file it came from, used where a diagnostic needs a place.
    pub source: String,
    /// Where the generated file goes, which is what its path literals are written from.
    pub target: OutputTarget,
    /// How a reference to another module is written here.
    pub link: LinkMode,
    /// The witnesses beside the package: a `track(…)` states a range, and the exact
    /// version the rendering writes is the one recorded here.
    pub version: Option<String>,
    /// Every answer the file's lock holds, by node id: a package written as a value names
    /// its nodes the way a declaration does, and reads them from here.
    pub answers: Option<&'a BTreeMap<String, String>>,
    /// The generic names in scope in the body: the package's own, or, for a value, the ones
    /// the package it is written in named. `Sys.foo` is an argument of the caller's in both.
    pub generics: Vec<String>,
    pub form: Form,
}

impl Package<'_> {
    /// The file's `default.nix`: the derivation wrapped in the function the engine applies.
    pub fn lower(&self) -> NixExpr {
        let (body, arguments) = self.derive();
        let arguments = arguments.into_iter().map(|name| (name, None)).collect();
        NixExpr::Lambda {
            param: Param::Record {
                fields: arguments,
                rest: false,
            },
            body: Box::new(body),
        }
    }

    /// The derivation a value-position package stands for, and the names it reads, which the
    /// package it sits in takes as its own arguments.
    pub fn lower_value(&self) -> (NixExpr, BTreeSet<String>) {
        self.derive()
    }

    fn derive(&self) -> (NixExpr, BTreeSet<String>) {
        let rules = PackageRules {
            generics: &self.generics,
            answers: self.answers,
            nested: Default::default(),
        };
        let lowering = Lowering::with(self.target.clone(), self.link.clone(), self.source.clone())
            .with_rules(&rules);
        let mut writes = Writes::default();
        let mut needs_self = false;
        let mut whole = false;
        let mut steps: std::collections::BTreeMap<String, Vec<Step>> =
            std::collections::BTreeMap::new();
        let mut lets = Vec::new();

        let mut version = None;
        let mut base = None;
        let mut builder = None;
        let mut arguments = BTreeSet::new();
        // The names the body binds. A `from inner` clause reads one before its value is
        // elaborated, so the question "did the body bind this?" is answered from the entries
        // rather than from the order they are met in.
        let mut bound = BTreeSet::new();
        for entry in &self.package.entries {
            if let CoreBuild::Other(Statement::Let { names, .. }) = entry {
                for name in names {
                    bound.insert(name.clone());
                }
            }
        }
        // The derivation underneath, which a package that starts `from` something has.
        let has_base = self
            .package
            .entries
            .iter()
            .any(|entry| matches!(entry, CoreBuild::From { .. }));
        {
            // A `from` clause may name a value the body binds (`from inner`), and the entry that
            // carries it is lowered first, so the body's names are known before anything is.
            for entry in &self.package.entries {
                if let CoreBuild::Other(Statement::Let { names, .. }) = entry {
                    for name in names {
                        bound.insert(name.clone());
                    }
                }
            }
            let mut wrap_bins = None;
            let mut path_deps: Option<Vec<NixExpr>> = None;
            let mut ordered: BTreeMap<String, Vec<(nxl_elab::core::Order, NixExpr)>> =
                BTreeMap::new();
            let stdenv = nxl_std::stdenv();
            let mut runner = Runner {
                lowering: &lowering,
                stdenv: &stdenv,
                bound: &mut bound,
                generics: &self.generics,
                arguments: &mut arguments,

                version: &mut version,
                base: &mut base,
                builder: &mut builder,
                lets: &mut lets,
                writes: &mut writes,
                needs_self: &mut needs_self,
                whole: &mut whole,
                steps: &mut steps,
                source: &self.source,
                has_base,
                ordered: &mut ordered,
                path_deps: &mut path_deps,
                wrap_bins: &mut wrap_bins,
            };
            for entry in &self.package.entries {
                runner.entry(entry);
            }
            runner.flush_deps();
            runner.flush_ordered();
            runner.flush_phases();
            runner.checks();
        }
        let mut derivation = writes.render();

        // `pname` and `version` are bound in the `let`; a body that writes one into the
        // derivation itself keeps its own write.
        let mut inherited = Vec::new();
        if self.package.name.is_some() {
            // A derivation is named by `name`, or by `pname` together with `version`: a
            // `pname` on its own leaves the target language without a name to read. A value
            // that states no version therefore names its derivation from the `pname` the
            // body binds, which is the name its place lent it.
            if version.is_some() || self.form == Form::File {
                inherited.push("pname".to_string());
            } else if !has_attribute(&derivation, "name") {
                derivation.push(Bind::Named {
                    name: "name".into(),
                    value: NixExpr::ident("pname"),
                    docs: Vec::new(),
                });
            }
        }
        if version.is_some() {
            inherited.push("version".to_string());
        }
        let inherited: Vec<String> = inherited
            .into_iter()
            .filter(|name| !has_attribute(&derivation, name))
            .collect();
        if !inherited.is_empty() {
            derivation.push(Bind::Inherit {
                from: None,
                names: inherited,
            });
        }
        // `from <target> { … }` transforms an existing derivation, so the builder call
        // becomes `prev.<target>.overrideAttrs (old: { … })`.
        let named_builder = builder.is_some();
        let stdenv = nxl_std::stdenv();
        let layer = |base: NixExpr, patch: Vec<Bind>| match &builder {
            // A builder that implements the interface states how a layer is applied to a
            // derivation it did not make.
            Some(Builder::Interface {
                over: Some(over), ..
            }) => NixExpr::apply(over.clone(), vec![base, NixExpr::attrs(patch)]),
            _ => NixExpr::apply(
                NixExpr::select(base, [Selector::Name(stdenv.override_attrs.clone())]),
                vec![NixExpr::Lambda {
                    param: Param::Name("old".into()),
                    body: Box::new(NixExpr::attrs(patch)),
                }],
            ),
        };
        let call = match (&base, whole) {
            // The `main` value is the derivation: the metadata a body declares still has to
            // reach it, which `overrideAttrs` is the one way to do without a second builder.
            (Some(base), true) if !derivation.is_empty() => {
                join_with_base(&mut derivation, &stdenv, &builder);
                layer(base.clone(), derivation)
            }
            (Some(base), true) => base.clone(),
            (Some(base), false) => {
                join_with_base(&mut derivation, &stdenv, &builder);
                layer(base.clone(), derivation)
            }
            (None, _) => {
                // Without a named builder the derivation comes from the call the library
                // states, which is `stdenv.mkDerivation` unless a project says otherwise.
                let call = match &builder {
                    Some(Builder::Interface { build, .. }) => build.clone(),
                    Some(Builder::Function(written)) => written.clone(),
                    None => select_path(&stdenv.builder),
                };
                NixExpr::apply(call, vec![NixExpr::attrs(derivation)])
            }
        };

        // A body that binds `version` itself keeps that binding: the derivation inherits it,
        // and writing ours as well would be a second definition of the same name.
        let bound_in_body: Vec<String> = lets
            .iter()
            .filter_map(|binding| match binding {
                Bind::Named { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        let mut bindings = Vec::new();
        // A generic package set is also bound by name, because a value that arrived through
        // a mixin may still read it; the argument rewrite above has already turned the
        // fields it saw into arguments of their own.
        // `Sys` is the package set the file is called with, which the lowering binds itself.
        // `Unstable` is not bound here: it is a second *environment*, which the flake's
        // `bind environments` supplies as an argument.
        for (generic, value) in [(nxl_core::reserved::SYS, NixExpr::ident("pkgs"))] {
            if self.form == Form::File
                && self.generics.iter().any(|known| known == generic)
                && !bound_in_body.contains(&generic.to_string())
            {
                bindings.push(Bind::Named {
                    name: generic.into(),
                    value,
                    docs: Vec::new(),
                });
                arguments.insert("pkgs".to_string());
            }
        }
        // A value has no name to bind, so only a body that writes `pname` itself has one.
        if let Some(name) = &self.package.name
            && !bound_in_body.contains(&"pname".to_string())
        {
            bindings.push(Bind::Named {
                name: "pname".into(),
                value: NixExpr::string(name.clone()),
                docs: Vec::new(),
            });
        }
        if let Some(version) = &version
            && !bound_in_body.contains(&"version".to_string())
        {
            // A `track(…)` states the range to resolve, so what the rendering writes is the
            // answer the lock holds; without one the literal is the answer.
            let value = match &self.version {
                Some(answered) => NixExpr::string(answered.clone()),
                None => lowering.expression(version),
            };
            bindings.push(Bind::Named {
                name: "version".into(),
                value,
                docs: Vec::new(),
            });
        }
        bindings.extend(lets);
        // A check that reads `self` names the derivation, which a `let` makes possible:
        // the binding is recursive, so `__self` is the value being defined.
        let call = if needs_self {
            NixExpr::Let {
                bindings: vec![Bind::Named {
                    name: "__self".into(),
                    value: call,
                    docs: Vec::new(),
                }],
                body: Box::new(NixExpr::ident("__self")),
            }
        } else {
            call
        };
        // A value may bind nothing at all: a body with no `version`, no `pname` and no
        // `let` of its own is its derivation, and an empty `let` says nothing.
        let body = if bindings.is_empty() {
            call
        } else {
            NixExpr::Let {
                bindings,
                body: Box::new(call),
            }
        };

        // The target language passes packages as a function argument, so the names the body
        // reads are collected while lowering and written into the pattern by `lower`. `stdenv`
        // and `lib` are the two the lowering writes itself: the set is an argument when the
        // call is `stdenv.mkDerivation`, which is the case with neither a builder nor a value
        // of its own, and `lib` when the metadata or an option type mentions it. A body that
        // reads either through a name of its own says so with an `Ambient`, which the
        // collector has already taken.
        if !named_builder && (base.is_none() || !body_mentions(&body, "stdenv")) {
            arguments.insert("stdenv".to_string());
        }
        if body_mentions(&body, "lib") {
            arguments.insert("lib".to_string());
        }
        // A package written as a value is lowered by the package it sits in, which has to
        // take the same names as its own arguments.
        arguments.extend(rules.nested.borrow().iter().cloned());
        (body, arguments)
    }
}

/// Joins what a `from` package writes with what the derivation underneath carries.
///
/// The joins read `old`, which a builder of the interface shape does not bind: its `override`
/// receives the package's writes and decides itself how they meet the derivation, so nothing
/// is joined here.
fn join_with_base(derivation: &mut Vec<Bind>, stdenv: &nxl_std::Stdenv, builder: &Option<Builder>) {
    if matches!(builder, Some(Builder::Interface { .. })) {
        return;
    }
    // The value `main` names may already have a `passthru` of its own — a builder records the
    // extension's identity there — so the package's own tests join it instead of replacing it.
    merge_passthru(derivation);
    merge_meta(derivation);
    merge_inputs(derivation, stdenv);
    mark_intentional_version(derivation);
}

/// The builder a mixin names.
enum Builder {
    /// A call: `rustPlatform.buildRustPackage` applied to the attributes.
    Function(NixExpr),
    /// A record implementing `DerivationBuilder`: `build` makes a derivation from the
    /// attributes, and `override` applies a further layer to one the mixin did not make.
    Interface {
        build: NixExpr,
        over: Option<NixExpr>,
    },
}

/// One member of a builder record.
///
/// The value may be a record literal or a call that returns one — a mixin may state the
/// builder itself or compute it — so the member is selected from whatever it lowered to.
fn select_member(lowered: &NixExpr, name: &str) -> NixExpr {
    NixExpr::select(lowered.clone(), [Selector::Name(name.into())])
}

/// A selection written as the path a reader names it by: `[ "stdenv" "mkDerivation" ]` is
/// `stdenv.mkDerivation`.
fn select_path(segments: &[String]) -> NixExpr {
    let mut segments = segments.iter();
    let Some(first) = segments.next() else {
        return NixExpr::ident("stdenv");
    };
    NixExpr::select(
        NixExpr::ident(first.clone()),
        segments.map(|segment| Selector::Name(segment.clone())),
    )
}
