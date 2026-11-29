//! Reading a package body: the sections, the entries and the attributes they write.
//!
//! The state a body fills in while it is read — the builder, the base derivation, the phase
//! steps — is threaded through one `Runner`, which writes into the store the derived
//! attributes are rendered from.

use std::collections::{BTreeMap, BTreeSet};

use nxl_elab::core::{ExprKind, Statement, TypedExpr};
use nxl_elab::{CoreBuild, CoreEntry};
use nxl_nix::{Bind, NixExpr, Op, Selector, StrPart};

use super::merge::{
    Merge, Writes, append, expand_patch_directories, filter_out, is_text, join_records, joined,
    last_is_patches, mentions_self, read_old_with, strip_leading_line, strip_trailing_lines,
};
use super::steps::{Step, capitalise, collect_arguments, order_steps};
use super::{Builder, select_member};

use crate::lower::Lowering;

pub(super) struct Runner<'a> {
    /// The lowering the package's expressions are read through, which resolves the paths they
    /// hold against the file the package is written into.
    pub(super) lowering: &'a Lowering<'a>,
    /// The conventions `stdenv` builds by, which `@std/stdenv` states.
    pub(super) stdenv: &'a nxl_std::Stdenv,
    /// Names bound inside the package: `let` bindings and lambda parameters.
    pub(super) bound: &'a mut BTreeSet<String>,
    pub(super) generics: &'a [String],
    pub(super) arguments: &'a mut BTreeSet<String>,
    pub(super) version: &'a mut Option<TypedExpr>,
    pub(super) base: &'a mut Option<NixExpr>,
    /// The builder a mixin names: the function itself, such as
    /// `rustPlatform.buildRustPackage`, or the record that implements `DerivationBuilder`.
    pub(super) builder: &'a mut Option<Builder>,
    pub(super) lets: &'a mut Vec<Bind>,
    /// The attributes the body has written, by path.
    pub(super) writes: &'a mut Writes,
    /// Whether a check reads `self`, which needs the derivation bound by name.
    pub(super) needs_self: &'a mut bool,
    /// Whether `main <expr>` supplied the derivation itself, so nothing wraps it.
    pub(super) whole: &'a mut bool,
    /// The steps of each hook, by hook name, until the phases are rendered.
    pub(super) steps: &'a mut std::collections::BTreeMap<String, Vec<Step>>,
    /// The file the package is written from, which a directory in `patches` is read beside.
    pub(super) source: &'a str,
    /// Whether the package starts from a derivation underneath, which `old` names and which
    /// `+=` and `-=` read.
    pub(super) has_base: bool,

    /// The writes an `emit` states a partial order for, by attribute path, until the body
    /// has been read.
    pub(super) ordered: &'a mut BTreeMap<String, Vec<(nxl_elab::core::Order, NixExpr)>>,
    /// The programs the `path` role names, until the wrapper is written.
    pub(super) path_deps: &'a mut Option<NixExpr>,
    /// `build.wrapBins`: the programs `deps.path` wraps, when it is not all of `$out/bin`.
    pub(super) wrap_bins: &'a mut Option<Vec<String>>,
}

impl Runner<'_> {
    pub(super) fn entry(&mut self, entry: &CoreBuild) {
        match entry {
            CoreBuild::Section { section, entries } => {
                for entry in entries {
                    self.section(*section, entry);
                }
            }
            CoreBuild::Phase {
                name,
                raw,
                statements,
                value,
                order,
            } => self.collect_phase(name, statements, value.as_ref(), order, *raw),
            CoreBuild::Builder { value, interface } => {
                // The builder named by a mixin replaces the default derivation call. A record
                // is the interface `@std/pkg` states, so its two operations are the ones the
                // lowering calls; anything else is the function itself.
                let lowered = self.expression(value);
                *self.builder = Some(if *interface {
                    Builder::Interface {
                        build: select_member(&lowered, "build"),
                        over: Some(select_member(&lowered, "override")),
                    }
                } else {
                    Builder::Function(lowered)
                });
            }
            CoreBuild::Main(value) => {
                let lowered = self.expression(value);
                // `main = "program"` names the executable a package provides; any other value
                // is the derivation itself — a builder call, an override, a `callPackage` —
                // and the package becomes that value rather than a `mkDerivation` of its own.
                if matches!(value.ty, nxl_core::Type::Str) {
                    self.into_meta("mainProgram", lowered);
                } else {
                    *self.base = Some(lowered);
                    *self.whole = true;
                }
            }
            CoreBuild::From {
                target,
                statements,
                value,
            } => {
                *self.base = Some(match (target, value) {
                    (_, Some(value)) => self.expression(value),
                    (Some(path), None) => {
                        self.arguments.insert("prev".into());
                        NixExpr::select(
                            NixExpr::ident("prev"),
                            path.iter().map(|segment| Selector::Name(segment.clone())),
                        )
                    }
                    (None, None) => {
                        self.arguments.insert("prev".into());
                        NixExpr::ident("prev")
                    }
                });
                for statement in statements {
                    self.statement(statement);
                }
            }
            CoreBuild::Other(statement) => self.statement(statement),
        }
    }

    /// One `name op value` of a section, written where the section says it belongs.
    fn section(&mut self, section: nxl_syntax::ast::Section, entry: &CoreEntry) {
        match section {
            nxl_syntax::ast::Section::Identity => self.identity(entry),
            nxl_syntax::ast::Section::Meta => self.meta_entry(entry),
            nxl_syntax::ast::Section::Args => self.args_entry(entry),
            nxl_syntax::ast::Section::Build => self.build_entry(entry),
            nxl_syntax::ast::Section::Deps => self.dep(entry),
            nxl_syntax::ast::Section::Tests => self.tests_entry(entry),
            nxl_syntax::ast::Section::Passthru => self.passthru_entry(entry),
        }
    }

    /// `version = …`, `src = …`, `pname = …`: what the package is before any derivation.
    fn identity(&mut self, entry: &CoreEntry) {
        let lowered = self.expression(&entry.value);
        match entry.path.first().map(String::as_str) {
            // The version is bound in the `let` so the derivation can inherit it.
            Some("version") => *self.version = Some(entry.value.clone()),
            // The source is an attribute of the derivation rather than metadata.
            Some("src") => self.push("src", lowered),
            Some("pname") => {
                self.bound.insert("pname".to_string());
                self.push("pname", lowered);
            }
            _ => {}
        }
    }

    fn meta_entry(&mut self, entry: &CoreEntry) {
        let name = entry.path.join(".");
        let lowered = self.expression(&entry.value);
        match name.as_str() {
            "version" => *self.version = Some(entry.value.clone()),
            "src" => self.push("src", lowered),
            _ => self.into_meta(&name, lowered),
        }
    }

    /// `args { … }`: arguments of a `from` package's `.override`, or attributes of a plain
    /// derivation when there is nothing to override.
    fn args_entry(&mut self, entry: &CoreEntry) {
        let name = entry.path.join(".");
        let lowered = self.expression(&entry.value);
        match &mut *self.base {
            Some(base) => {
                *base = NixExpr::apply(
                    NixExpr::select(
                        base.clone(),
                        [Selector::Name(self.stdenv.override_args.clone())],
                    ),
                    vec![NixExpr::attrs(vec![Bind::Named {
                        name: name.clone(),
                        value: lowered,
                        docs: Vec::new(),
                    }])],
                );
            }
            None => self.push(&name, lowered),
        }
    }

    fn passthru_entry(&mut self, entry: &CoreEntry) {
        let name = entry.path.join(".");
        let lowered = self.expression(&entry.value);
        // A test may already have written `tests`: the two say what a package carries, so
        // they merge like any other passthru field rather than writing a second key.
        self.into_passthru(&name, lowered);
    }

    /// `tests { name = … }`: a verification derivation, which lands in `passthru.tests` and
    /// is exported as a check of its own.
    fn tests_entry(&mut self, entry: &CoreEntry) {
        let Some(name) = entry.path.first() else {
            return;
        };
        let lowered = self.expression(&entry.value);
        // The elaborator wrote the derivation's name where the test reads it, so whether the
        // wrapper is needed is a question about the typed body rather than about the text.
        if mentions_self(&entry.value) {
            *self.needs_self = true;
        }
        self.writes.write(
            &["passthru".to_string(), "tests".to_string(), name.clone()],
            lowered,
        );
    }

    /// One entry of `build { … }`, with what `=` / `+=` / `-=` do to an attribute the
    /// derivation already carries.
    fn build_entry(&mut self, entry: &CoreEntry) {
        let key = entry.path.join(".");
        // `wrapBins` says which programs `deps.path` wraps; it is not an attribute of the
        // derivation, so it is kept aside.
        if key == "wrapBins" {
            if let CoreEntry {
                path: _,
                op: nxl_syntax::ast::UpdateOp::Assign,
                value,
                ..
            } = entry
                && let nxl_elab::core::ExprKind::List(items) = &value.kind
            {
                *self.wrap_bins = Some(
                    items
                        .iter()
                        .filter_map(|item| match &item.kind {
                            nxl_elab::core::ExprKind::Str(parts) => {
                                parts.first().and_then(|part| part.text.clone())
                            }
                            _ => None,
                        })
                        .collect(),
                );
            }
            return;
        }
        // A patch stack is read from the source the literal was written in, so it is
        // expanded before the literal is resolved to the output's place: after that, the
        // path no longer says where the stack is.
        let lowered = if last_is_patches(&entry.path, &self.stdenv) {
            self.patch_list(&entry.value)
        } else {
            self.expression(&entry.value)
        };
        let written = match entry.op {
            nxl_syntax::ast::UpdateOp::Assign => {
                self.attribute(&entry.path, &lowered);
                return;
            }
            nxl_syntax::ast::UpdateOp::Add => {
                // A list is extended and text follows text, so the value the attribute does
                // not carry yet is the empty one of its own shape.
                let fallback = if is_text(&entry.value.ty) {
                    NixExpr::string("")
                } else {
                    NixExpr::List(Vec::new())
                };
                match self.previous(&key, fallback) {
                    Some(previous) => append(previous, lowered, &entry.value.ty),
                    // With nothing written yet there is nothing to append to, and a later
                    // `+=` of the same attribute merges the way any two writes do.
                    None => lowered,
                }
            }
            nxl_syntax::ast::UpdateOp::Remove => {
                let previous = self
                    .previous(&key, NixExpr::List(Vec::new()))
                    .unwrap_or_else(|| NixExpr::List(Vec::new()));
                filter_out(previous, lowered)
            }
            nxl_syntax::ast::UpdateOp::Merge => {
                match self.previous(&key, NixExpr::attrs(Vec::new())) {
                    Some(previous) => join_records(previous, lowered),
                    None => lowered,
                }
            }
        };
        // `+=`, `-=` and `&=` read the attribute and write the whole of it back, so the value
        // replaces the cell: joining it again would count the earlier write twice.
        self.writes.assign(&entry.path, written);
    }

    /// What an attribute holds before the entry rewrites it: the derivation underneath when
    /// there is one, and what the body has written so far otherwise. `fallback` is what the
    /// derivation underneath is read as when it may not carry the attribute at all.
    fn previous(&self, key: &str, fallback: NixExpr) -> Option<NixExpr> {
        // What the body has written to the attribute is what `+=`, `-=` and `&=` rewrite; the
        // derivation underneath only supplies a value the body left alone. Reading `old`
        // first would drop the write in between, so `+=` after `=` would lose the `=`.
        let path = key.split('.').map(str::to_string).collect::<Vec<String>>();
        if let Some(written) = self.writes.cell(&path) {
            return Some(written);
        }
        if self.has_base {
            return Some(read_old_with(key, fallback));
        }
        None
    }

    /// The patch list, with each stack a directory names expanded from the source it was
    /// written in. A literal that names a file, or one that is not a list, is lowered as it
    /// stands.
    fn patch_list(&mut self, value: &TypedExpr) -> NixExpr {
        let ExprKind::List(items) = &value.kind else {
            return self.expression(value);
        };
        let mut expanded = Vec::new();
        for item in items {
            let ExprKind::Path(path) = &item.kind else {
                expanded.push(self.expression(item));
                continue;
            };
            let directory = path
                .source
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join(path.literal.trim_start_matches("./"));
            let Ok(series) = std::fs::read_to_string(directory.join(&self.stdenv.patch_series))
            else {
                expanded.push(self.expression(item));
                continue;
            };
            for line in series.lines() {
                let name = line.trim();
                if name.is_empty() || name.starts_with('#') {
                    continue;
                }
                let file = directory.join(name);
                let written = crate::rebase::literal_for(
                    &file,
                    std::path::Path::new(&self.source),
                    self.lowering.target(),
                );
                expanded.push(NixExpr::Path(written));
            }
        }
        NixExpr::List(expanded)
    }

    /// `deps { … }`, `deps.tool += [ … ]`: the lists the derivation is built against.
    fn dep(&mut self, entry: &CoreEntry) {
        let role = entry.path.join(".");
        let lowered = self.expression(&entry.value);
        match entry.op {
            nxl_syntax::ast::UpdateOp::Assign => self.dep_write(&role, lowered, true),
            nxl_syntax::ast::UpdateOp::Add => self.dep_write(&role, lowered, false),
            // Every role is a list, so a record has no field to join it by; the elaborator
            // reports the entry, and there is nothing to write for it.
            nxl_syntax::ast::UpdateOp::Merge => {}
            nxl_syntax::ast::UpdateOp::Remove => {
                let items = match lowered {
                    NixExpr::List(items) => items,
                    other => vec![other],
                };
                if role == self.stdenv.path_role {
                    match self.path_deps.take() {
                        Some(NixExpr::List(mut held)) => {
                            held.retain(|item| !items.contains(item));
                            *self.path_deps = Some(NixExpr::List(held));
                        }
                        // A list the body built rather than wrote: the filter is the target
                        // language's, because which elements it holds is not known here.
                        Some(other) => {
                            *self.path_deps = Some(filter_out(other, NixExpr::list(items)));
                        }
                        None => {}
                    }
                    return;
                }
                let attribute = self.attribute_of(&role).to_string();
                if let Some(previous) = self.writes.cell(&[attribute.clone()]) {
                    self.writes
                        .write(&[attribute], filter_out(previous, NixExpr::list(items)));
                }
            }
        }
    }

    /// The derivation attribute a role's packages are listed under.
    fn attribute_of(&self, role: &str) -> &str {
        self.stdenv
            .inputs
            .iter()
            .find(|(known, _)| known == role)
            .map(|(_, attribute)| attribute.as_str())
            .unwrap_or(&self.stdenv.default_input)
    }

    /// One role's list, written or joined with what is there.
    ///
    /// A role holds a list, and most writes are literal ones: `deps.tool = [ Sys.cmake ]`. The
    /// value may also be an expression that builds a list — a mixin's `deps.tool +=` of what a
    /// package chose, or `[ … ] ++ …` — and then joining it element by element would nest one
    /// list inside another, which the target language has deprecated for an input list. Such a
    /// value is concatenated instead.
    fn dep_write(&mut self, role: &str, lowered: NixExpr, assign: bool) {
        let literal = matches!(lowered, NixExpr::List(_));
        // Kept whole for the writes that concatenate it, and unwrapped for the ones that join
        // element by element.
        let whole = lowered.clone();
        let items = match lowered {
            NixExpr::List(items) => items,
            other => vec![other],
        };
        if role == self.stdenv.path_role {
            // The programs are wrapped onto `PATH` rather than listed, so their order is kept
            // as written until the wrapper is made; the value is handed to the wrapper whole.
            let appended = if literal {
                NixExpr::list(items)
            } else {
                whole.clone()
            };
            if assign {
                *self.path_deps = Some(appended);
            } else {
                let previous = self.path_deps.take();
                *self.path_deps = Some(match previous {
                    Some(previous) => nxl_nix::NixExpr::op(Op::Concat, previous, appended),
                    None => appended,
                });
            }
            return;
        }
        // The role a development shell adds is not an input list: it travels on `passthru`,
        // so the build closure stays as it is.
        if role == self.stdenv.dev_role.0 {
            let path = ["passthru".to_string(), self.stdenv.dev_role.1.clone()];
            if assign {
                self.writes.assign(&path, NixExpr::list(items));
            } else if literal {
                self.writes.write(&path, NixExpr::list(items));
            } else {
                self.writes.concat(&path, whole);
            }
            return;
        }
        let attribute = self.attribute_of(role).to_string();
        if assign {
            self.writes.assign(&[attribute], NixExpr::list(items));
        } else if literal {
            self.writes.write(&[attribute], NixExpr::list(items));
        } else {
            self.writes.concat(&[attribute], whole);
        }
    }

    fn statement(&mut self, statement: &Statement) {
        match statement {
            Statement::Let { names, value, .. } => {
                let lowered = self.expression(value);
                if let Some(name) = names.first() {
                    self.lets.push(Bind::Named {
                        name: name.clone(),
                        value: lowered,
                        docs: Vec::new(),
                    });
                }
            }
            // A reassigned local is one more binding in the body's `let`: the version under
            // the name the compiler gave it.
            Statement::Bind { target, value, .. } => {
                let lowered = self.expression(value);
                self.lets.push(Bind::Named {
                    name: target.clone(),
                    value: lowered,
                    docs: Vec::new(),
                });
            }
            // `emit <section>.<name> = v` is the statement the section makes, written as the
            // one form both a module body and a package body use: the first segment names the
            // section, and the rest is the path inside it.
            Statement::Emit {
                path,
                value,
                // Named apart from the `append` the join uses: the field says `+=` was
                // written, and the function writes the two values together.
                append: more,
                order,
                ..
            } => {
                let Some(nxl_core::unit::Segment::Name(first)) = path.first() else {
                    return;
                };
                let names: Vec<String> = path[1..]
                    .iter()
                    .filter_map(|segment| match segment {
                        nxl_core::unit::Segment::Name(name) => Some(name.clone()),
                        nxl_core::unit::Segment::Dynamic(_) => None,
                    })
                    .collect();
                let lowered = self.expression(value);
                let more = *more;
                // `emit build.<attr> += { value; id; after = [ … ] }`: the entries of one
                // path are a partial order, so they are kept aside and sorted once the body
                // has been read, the way a list a module states is.
                if let Some(order) = order {
                    let key = format!("{}.{}", first, names.join("."));
                    self.ordered
                        .entry(key)
                        .or_default()
                        .push((order.clone(), lowered));
                    return;
                }
                match first.as_str() {
                    "build" => {
                        let written = if more {
                            let fallback = if is_text(&value.ty) {
                                NixExpr::string("")
                            } else {
                                NixExpr::List(Vec::new())
                            };
                            match self.previous(&names.join("."), fallback) {
                                Some(previous) => append(previous, lowered, &value.ty),
                                None => lowered,
                            }
                        } else {
                            lowered
                        };
                        self.attribute(&names, &written);
                    }
                    "deps" => self.dep_write(&names.join("."), lowered, !more),
                    "meta" => self.into_meta(&names.join("."), lowered),
                    "passthru" => self.into_passthru(&names.join("."), lowered),
                    "args" if self.has_base => {
                        *self.base = Some(NixExpr::apply(
                            NixExpr::select(
                                self.base.take().expect("a base"),
                                [Selector::Name(self.stdenv.override_args.clone())],
                            ),
                            vec![NixExpr::attrs(vec![Bind::Named {
                                name: names.join("."),
                                value: lowered,
                                docs: Vec::new(),
                            }])],
                        ));
                    }
                    "args" => self.push(&names.join("."), lowered),
                    "tests" => {
                        if let Some(name) = names.first() {
                            self.writes.write(
                                &["passthru".to_string(), "tests".to_string(), name.clone()],
                                lowered,
                            );
                        }
                    }
                    _ => {}
                }
            }
            Statement::Expr(_) | Statement::Assert { .. } | Statement::Opaque { .. } => {}
        }
    }

    /// One attribute of the derivation's `meta`.
    fn into_meta(&mut self, name: &str, value: NixExpr) {
        self.writes
            .write(&["meta".to_string(), name.to_string()], value);
    }

    /// One attribute of the derivation's `passthru`.
    fn into_passthru(&mut self, name: &str, value: NixExpr) {
        self.writes
            .write(&["passthru".to_string(), name.to_string()], value);
    }

    /// Writes an attribute into the derivation, merging with one already written: two `need
    /// tool` items concatenate their lists, and two records merge field by field.
    fn push(&mut self, name: &str, value: NixExpr) {
        self.writes.write(&[name.to_string()], value);
    }

    /// One attribute of the derivation, nested when the path is longer than a name.
    fn attribute(&mut self, path: &[String], lowered: &NixExpr) {
        let Some(last) = path.last() else {
            return;
        };
        // `patches = [ ./patches/mutter ]` names a stack; the target language applies the
        // files its `series` lists.
        let lowered = if *last == self.stdenv.patches {
            expand_patch_directories(lowered.clone(), &self.stdenv, self.source)
        } else {
            lowered.clone()
        };
        self.writes.write(path, lowered);
    }

    /// The writes an `emit` put a partial order on: each path is sorted by the ids its
    /// entries name, then joined the way any other two writes at that path are.
    pub(super) fn flush_ordered(&mut self) {
        let keys: Vec<String> = self.ordered.keys().cloned().collect();
        for key in keys {
            let Some(entries) = self.ordered.remove(&key) else {
                continue;
            };
            let sorted = crate::sort_by_order(entries);
            let Some(first) = sorted.first().cloned() else {
                continue;
            };
            let path: Vec<String> = key.split('.').map(str::to_string).collect();
            let (section, rest) = path.split_first().expect("a section");
            let value = sorted.iter().skip(1).fold(first, |accumulated, next| {
                joined(accumulated, next.clone(), Merge::Script, None)
            });
            match section.as_str() {
                "build" => self.attribute(rest, &value),
                "deps" => {
                    let role = rest.join(".");
                    self.dep_write(&role, value, false);
                }
                "meta" => self.into_meta(&rest.join("."), value),
                "passthru" => self.into_passthru(&rest.join("."), value),
                _ => {}
            }
        }
    }

    /// `deps { … }`: what the derivation is built against, one input list per role. A
    /// `runtime` is a dependency the consumer also needs, which the target language writes as
    /// the propagated list; a `path` is a program the package runs, which is wrapped.
    pub(super) fn flush_deps(&mut self) {
        self.wrap_path();
    }

    /// `deps.path`: the programs the package runs at runtime, which `wrapProgram` puts on its
    /// `PATH` and a consumer does not have to know about.
    fn wrap_path(&mut self) {
        let Some(items) = self.path_deps.take() else {
            return;
        };
        // Nothing to wrap: a list the body wrote empty says no program is run at run time.
        if matches!(&items, NixExpr::List(list) if list.is_empty()) {
            return;
        }
        // The wrapper joins the input list rather than replacing it: a package that names its
        // own build inputs, or a mixin that appended a list it built, keeps them.
        self.writes.concat(
            &[self.stdenv.wrap_input.clone()],
            NixExpr::list(vec![NixExpr::ident(&self.stdenv.wrap_program)]),
        );
        // `lib.makeBinPath` is what `wrapProgram --prefix PATH` takes, and the `lib` argument
        // follows from the body mentioning the name.
        self.arguments.insert("lib".to_string());
        self.arguments.insert(self.stdenv.wrap_program.clone());
        let path = NixExpr::apply(
            NixExpr::select(
                NixExpr::ident("lib"),
                [Selector::Name("makeBinPath".into())],
            ),
            vec![items],
        );
        // The script is the library's: it is a shell loop, not a property of the compiler.
        let script = &self.stdenv.wrap;
        let programs = match self.wrap_bins.clone() {
            Some(bins) => bins
                .iter()
                .map(|name| format!("{}{name}", script.bin))
                .collect::<Vec<String>>(),
            None => vec![script.all.clone()],
        };
        let mut parts = Vec::new();
        for program in programs {
            parts.push(StrPart::Text(format!("{}{program}", script.open)));
            parts.push(StrPart::Text(script.opens_body.clone()));
            if program == script.all {
                parts.push(StrPart::Text(script.skip.clone()));
            }
            parts.push(StrPart::Text(script.wrap.clone()));
            parts.push(StrPart::Interpolation(path.clone()));
            parts.push(StrPart::Text(script.close.clone()));
        }
        // A derivation whose `postFixup` already does something keeps it: the wrap runs after.
        let script = NixExpr::Str(parts);
        let previous = self.previous("postFixup", NixExpr::string(""));
        let written = match previous {
            Some(previous) => append(previous, script, &nxl_core::Type::Str),
            None => script,
        };
        self.attribute(&["postFixup".to_string()], &written);
    }

    /// The steps of each hook, in the order they were written.
    fn collect_phase(
        &mut self,
        name: &str,
        statements: &[Statement],
        value: Option<&TypedExpr>,
        order: &[(bool, String)],
        raw: bool,
    ) {
        let hook = name.split('.').next().unwrap_or(name).to_string();
        let step = name.split('.').nth(1).unwrap_or("").to_string();
        self.steps.entry(hook).or_default().push(Step {
            name: step,
            statements: statements.to_vec(),
            value: value.cloned(),
            order: order.to_vec(),
            raw,
        });
    }

    /// Renders one script per hook, with its steps in the order `before`/`after` state.
    ///
    /// A stage (`build`, `install`) is a phase the package replaces, and its steps are the
    /// phase's body. A hook (`preBuild`, `postInstall`) is a script the phase already calls,
    /// so appending to it leaves the upstream installation alone.
    pub(super) fn flush_phases(&mut self) {
        let hooks: Vec<String> = self.steps.keys().cloned().collect();
        for hook in hooks {
            let steps = self.steps.remove(&hook).unwrap_or_default();
            let ordered = order_steps(steps);
            let raw = ordered.iter().any(|step| step.raw);
            let mut scripts: Vec<NixExpr> = Vec::new();
            for step in &ordered {
                for statement in &step.statements {
                    if let Statement::Expr(value) = statement {
                        scripts.push(self.expression(value));
                    }
                }
                if let Some(value) = &step.value {
                    scripts.push(self.expression(value));
                }
            }
            if self.stdenv.hooks.iter().any(|known| *known == hook) {
                self.hook_script(&hook, &scripts);
            } else {
                self.phase(&hook, &scripts, raw);
            }
        }
    }

    /// `phase postInstall.completions { … }`: steps added to a hook the install phase already
    /// calls, which a `from` package appends to rather than replacing.
    fn hook_script(&mut self, hook: &str, scripts: &[NixExpr]) {
        let mut parts = Vec::new();
        for (index, script) in scripts.iter().enumerate() {
            if index > 0 {
                parts.push(StrPart::Text("\n".to_string()));
            }
            match script.clone() {
                NixExpr::Str(inner) => parts.extend(inner),
                other => parts.push(StrPart::Interpolation(other)),
            }
        }
        let script = NixExpr::Str(parts);
        let previous = self.previous(hook, NixExpr::string(""));
        let written = match previous {
            Some(previous) => append(previous, script, &nxl_core::Type::Str),
            None => script,
        };
        self.attribute(&[hook.to_string()], &written);
    }

    fn phase(&mut self, hook: &str, scripts: &[NixExpr], raw: bool) {
        // `install.program` is the install phase's own body, and the step's name only orders
        // it among its siblings. It goes in `<hook>Phase`: a package that writes the hook
        // calls (`runHook preInstall … postInstall`) is writing the phase, and one that does
        // not gets them wrapped around its script — the target language's `postInstall` would
        // otherwise call itself.
        let capital = capitalise(hook);
        let attribute = format!("{hook}{}", self.stdenv.phase_suffix);
        let mut parts = vec![StrPart::Text(format!("{}\n", self.stdenv.phase_header))];
        for (index, script) in scripts.iter().enumerate() {
            if index > 0 {
                // Each script is a line of the phase; without the separator the first one's
                // last word and the next one's first would run together.
                parts.push(StrPart::Text("\n".to_string()));
            }
            match script.clone() {
                // A script is often a multi-line string already; interpolating it would nest
                // one indented string inside another. Its text is dedented, because the
                // outer string adds the indentation the block needs.
                // The script keeps the indentation it was written with; the outer string is
                // an indented string, so what the shell sees is the same text the source
                // holds. Only the blank line the literal opens with is dropped, because the
                // outer string's own newline already separates it from `set -euo`.
                NixExpr::Str(inner) => {
                    // Only the *ends* of the whole script are trimmed. Trimming every text
                    // part dropped the newline that follows an interpolation, which glued one
                    // shell line onto the next.
                    let last = inner.len().saturating_sub(1);
                    for (index, part) in inner.iter().enumerate() {
                        match part {
                            StrPart::Text(text) if index == 0 => {
                                parts.push(StrPart::Text(strip_leading_line(text)))
                            }
                            StrPart::Text(text) if index == last => {
                                parts.push(StrPart::Text(strip_trailing_lines(text)))
                            }
                            StrPart::Text(text) => parts.push(StrPart::Text(text.clone())),
                            interpolation => parts.push(interpolation.clone()),
                        }
                    }
                }
                other => parts.push(StrPart::Interpolation(other)),
            }
        }
        // A script that names the hook calls is the phase; one that does not has them put
        // around it, so the phase a package replaces still runs what it announced. The calls
        // are the library's, so a target that names them differently is a library change.
        let hook_call = format!("{}{capital}", self.stdenv.hook_prefix);
        let calls_hooks = raw
            || parts
                .iter()
                .any(|part| matches!(part, StrPart::Text(text) if text.contains(&hook_call)));
        if !calls_hooks {
            parts.insert(
                1,
                StrPart::Text(format!("{}{capital}\n", self.stdenv.hook_prefix)),
            );
            parts.push(StrPart::Text(format!(
                "\n{}{capital}\n",
                self.stdenv.hook_suffix
            )));
        }
        self.push(&attribute, NixExpr::Str(parts));
    }

    /// `tests { … }` lands in `passthru.tests`, which is where a repository's
    /// verification derivations are looked for; the entries themselves are lowered as they
    /// are met, so nothing is left to do here.
    pub(super) fn checks(&mut self) {}

    /// An expression, with a generic parameter's field turned into the argument it stands
    /// for: `Sys.makeWrapper` is `makeWrapper`, while `Unstable.wechat` keeps its prefix
    /// because the whole set is one argument.
    fn expression(&mut self, expr: &TypedExpr) -> NixExpr {
        // The names this value reads are the caller's arguments, which is a question about
        // the typed body: a `Local` bound outside the body is an environment the flake
        // supplies, an `Ambient` is a name the surroundings provide.
        collect_arguments(expr, self.generics, self.bound, self.arguments);
        // A check's body reads `self` for the derivation it verifies; the lowering writes
        // that as `__self`, and the derivation is bound to that name once the package has
        // one that reads it.
        // An interpolation holds a value, not text: it is lowered here so that a name inside
        // it (`${self}/bin/x`) follows the same rules as one outside.
        if let ExprKind::Str(parts) = &expr.kind {
            return NixExpr::Str(
                parts
                    .iter()
                    .map(|part| match (&part.text, &part.value) {
                        (Some(text), _) => nxl_nix::StrPart::Text(text.clone()),
                        (None, Some(value)) => {
                            nxl_nix::StrPart::Interpolation(self.expression(value))
                        }
                        (None, None) => nxl_nix::StrPart::Text(String::new()),
                    })
                    .collect(),
            );
        }
        self.lowering.expression(expr)
    }
}
