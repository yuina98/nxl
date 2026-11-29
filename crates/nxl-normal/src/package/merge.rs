//! How two writes at one attribute of a package's derivation meet.
//!
//! The body writes a path more than once — two `build.patches`, a step added to a phase, a
//! value a mixin supplied — and the rule is the value's own: two lists are one list, two
//! records merge field by field, and text follows text.

use std::collections::BTreeMap;

use nxl_elab::core::{ExprKind, TypedExpr};
use nxl_nix::{Bind, NixExpr, Op, Param, Selector, StrPart};

/// Writes a binding, merging with one of the same name already present: two lists
/// concatenate, two attribute sets merge, anything else is replaced by the later write.
fn merge_into(bindings: &mut Vec<Bind>, name: &str, value: NixExpr) {
    match bindings.iter_mut().find(|binding| match binding {
        Bind::Named { name: existing, .. } => existing == name,
        _ => false,
    }) {
        Some(Bind::Named {
            value: existing, ..
        }) => {
            *existing = joined(existing.clone(), value, Merge::Script, None);
        }
        _ => bindings.push(Bind::Named {
            name: name.to_string(),
            value,
            docs: Vec::new(),
        }),
    }
}

/// Writes the fields a nested path adds to an attribute the body already wrote.
///
/// A record literal merges field by field. An attribute that is an expression is joined with
/// `//`, because a path says where a field goes and not what the value around it is:
/// `build.env &= …` leaves an expression there, and a later `build.env.X = …` adds to it.
fn join_nested(bindings: &mut Vec<Bind>, name: &str, value: NixExpr) {
    match bindings.iter_mut().find(|binding| match binding {
        Bind::Named { name: existing, .. } => existing == name,
        _ => false,
    }) {
        Some(Bind::Named {
            value: existing, ..
        }) => {
            *existing = match existing.clone() {
                NixExpr::Attrs(_) => joined(existing.clone(), value, Merge::Script, None),
                existing => NixExpr::op(Op::Update, existing, value),
            };
        }
        _ => bindings.push(Bind::Named {
            name: name.to_string(),
            value,
            docs: Vec::new(),
        }),
    }
}

/// What a package body has written into its derivation, by path.
///
/// The shape is the one a module body's tree has: a path holds one value, and a second write
/// at the same path joins what is there (see `joined`) instead of standing beside it. The
/// paths are rendered once, at the end, so the order the body wrote them in is the order the
/// attributes come out.
#[derive(Default)]
pub(super) struct Writes {
    order: Vec<Vec<String>>,
    cells: BTreeMap<Vec<String>, NixExpr>,
}

impl Writes {
    /// One write that replaces what the path holds.
    pub(super) fn assign(&mut self, path: &[String], value: NixExpr) {
        if path.is_empty() || matches!(value, NixExpr::Null) {
            return;
        }
        if self.cells.insert(path.to_vec(), value.clone()).is_none() {
            self.order.push(path.to_vec());
        }
        let _ = value;
    }

    /// One write joined to what the path holds with `++`, which is what `+=` means for a
    /// value that is not a list of its own: a list wrapped in a one-element list would nest,
    /// and the target language has deprecated that for an input list.
    pub(super) fn concat(&mut self, path: &[String], value: NixExpr) {
        if path.is_empty() || matches!(value, NixExpr::Null) {
            return;
        }
        match self.cells.get_mut(path) {
            // Two literal lists are one literal list, which is what a reader expects to see.
            Some(NixExpr::List(items)) => {
                if let NixExpr::List(more) = value {
                    items.extend(more);
                } else {
                    let previous = std::mem::replace(items, Vec::new());
                    *self.cells.get_mut(path).expect("the cell") =
                        NixExpr::op(Op::Concat, NixExpr::List(previous), value);
                }
            }
            Some(existing) => {
                let previous = std::mem::replace(existing, NixExpr::Null);
                *existing = NixExpr::op(Op::Concat, previous, value);
            }
            None => {
                self.order.push(path.to_vec());
                self.cells.insert(path.to_vec(), value);
            }
        }
    }

    /// What the path holds, if anything has written it.
    pub(super) fn cell(&self, path: &[String]) -> Option<NixExpr> {
        self.cells.get(path).cloned()
    }

    /// One write, joined with what the path holds.
    pub(super) fn write(&mut self, path: &[String], value: NixExpr) {
        if path.is_empty() {
            return;
        }
        // An attribute left at `null` is one the body did not set: writing `x = null` into a
        // derivation would be a different statement.
        if matches!(value, NixExpr::Null) {
            return;
        }
        match self.cells.get_mut(path) {
            Some(existing) => *existing = joined(existing.clone(), value, Merge::Script, None),
            None => {
                self.order.push(path.to_vec());
                self.cells.insert(path.to_vec(), value);
            }
        }
    }

    /// The attributes, nested by path.
    ///
    /// Three destinations share the store: the derivation itself, its `meta`, and its
    /// `passthru`. Which one a path belongs to is its first segment, so a body that writes
    /// `meta.description` writes the same place `meta { description = … }` does.
    pub(super) fn render(self) -> Vec<Bind> {
        let mut bindings = Vec::new();
        let mut meta = Vec::new();
        let mut passthru = Vec::new();
        for key in self.order {
            let Some(lowered) = self.cells.get(&key) else {
                continue;
            };
            // The first segment says where the write lands; the rest is the path inside it.
            let (destination, path) = match key.first().map(String::as_str) {
                Some("meta") => (&mut meta, &key[1..]),
                Some("passthru") => (&mut passthru, &key[1..]),
                _ => (&mut bindings, &key[..]),
            };
            if path.is_empty() {
                continue;
            }
            let mut nested = NixExpr::attrs(vec![Bind::Named {
                name: path.last().cloned().unwrap_or_default(),
                value: lowered.clone(),
                docs: Vec::new(),
            }]);
            for name in path[..path.len() - 1].iter().rev() {
                nested = NixExpr::attrs(vec![Bind::Named {
                    name: name.clone(),
                    value: nested,
                    docs: Vec::new(),
                }]);
            }
            if let NixExpr::Attrs(entries) = nested {
                for entry in entries {
                    if let Bind::Named { name, value, .. } = entry {
                        join_nested(destination, &name, value);
                    }
                }
            }
        }
        // `meta` and `passthru` are one attribute each, so they follow the derivation's own.
        if !meta.is_empty() {
            bindings.push(Bind::Named {
                name: "meta".into(),
                value: NixExpr::attrs(meta),
                docs: Vec::new(),
            });
        }
        if !passthru.is_empty() {
            bindings.push(Bind::Named {
                name: "passthru".into(),
                value: NixExpr::attrs(passthru),
                docs: Vec::new(),
            });
        }
        bindings
    }
}

/// Whether a value is text, whichever stage it sits in.
pub(super) fn is_text(ty: &nxl_core::Type) -> bool {
    matches!(
        ty.unstage_ref(),
        nxl_core::Type::Str | nxl_core::Type::Lines
    )
}

/// How two writes at one attribute meet.
///
/// A body writes one path more than once — two `build.patches`, a step added to a phase, a
/// value a mixin supplied — and the rule is the value's own: two lists are one list, two
/// records merge field by field, and text follows text. This is the package side of the join
/// the module tree performs in `crate::Value`, kept here on the target expression because the
/// lowering has already left the typed form by the time it writes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Merge {
    /// `+=`: the value is written after the one already there, whatever the two are.
    Append,
    /// Two steps of one script: text follows text on its own line.
    Script,
}

pub(super) fn joined(
    previous: NixExpr,
    value: NixExpr,
    mode: Merge,
    ty: Option<&nxl_core::Type>,
) -> NixExpr {
    match mode {
        // `+=` is the language's own operator: the target language writes the two together,
        // and which operator that is follows from the value the body wrote.
        Merge::Append => {
            // A string that interpolates is a `⟨Str⟩`, and it is still text: the stage a
            // value sits in does not change how two of them meet.
            let op = if ty.is_some_and(is_text) {
                Op::Add
            } else {
                Op::Concat
            };
            return NixExpr::op(op, previous, value);
        }
        Merge::Script => {}
    }
    match (previous, value) {
        (NixExpr::List(mut a), NixExpr::List(b)) => {
            a.extend(b);
            NixExpr::List(a)
        }
        (NixExpr::Attrs(mut a), NixExpr::Attrs(b)) => {
            for binding in b {
                if let Bind::Named { name, value, .. } = binding {
                    merge_into(&mut a, &name, value);
                }
            }
            NixExpr::Attrs(a)
        }
        // Two steps of one phase are one script, not two statements of the same attribute:
        // the later step runs after the earlier one.
        (NixExpr::Str(mut a), NixExpr::Str(b)) => {
            a.push(StrPart::Text("\n".to_string()));
            a.extend(b);
            NixExpr::Str(a)
        }
        // An input list a body built (`[ a ] ++ b`) is a list like any other, and dropping it
        // for the write that comes after would take the inputs away with it. The two are
        // concatenated, which is what `++` already says.
        (previous, later) if is_list(&previous) && is_list(&later) => {
            NixExpr::op(Op::Concat, previous, later)
        }
        (_, later) => later,
    }
}

/// Whether an expression is a list, written out or built with `++` from ones that are.
pub(super) fn is_list(expr: &NixExpr) -> bool {
    match expr {
        NixExpr::List(_) => true,
        NixExpr::Op {
            op: Op::Concat,
            left,
            right,
        } => is_list(left) && is_list(right),
        _ => false,
    }
}

/// Collects the names bound by the lambdas inside one expression, so a parameter is not
/// mistaken for a package argument.

/// Whether the derivation writes an attribute of this name already.
/// A package that transforms an existing derivation sets its own `version` while the `src`
/// stays the one underneath, and the target language reads that as a mistake: the switch it
/// documents for the deliberate case is `__intentionallyOverridingVersion`.
pub(super) fn mark_intentional_version(derivation: &mut Vec<Bind>) {
    let overrides_version = has_attribute(derivation, "version");
    let overrides_src = has_attribute(derivation, "src");
    let marked = has_attribute(derivation, "__intentionallyOverridingVersion");
    if overrides_version && !overrides_src && !marked {
        derivation.push(Bind::Named {
            name: "__intentionallyOverridingVersion".into(),
            value: NixExpr::Bool(true),
            docs: Vec::new(),
        });
    }
}

pub(super) fn has_attribute(bindings: &[Bind], name: &str) -> bool {
    bindings.iter().any(|binding| match binding {
        Bind::Named { name: existing, .. } => existing == name,
        Bind::Inherit { names, .. } => names.iter().any(|existing| existing == name),
        _ => false,
    })
}

/// Drops the newline a multi-line literal opens with and the whitespace-only line it closes
/// with; the outer indented string supplies both.
/// A script's opening newline and the blank line before its closing quotes are not part of
/// it; the indented string the lowering writes supplies both.
pub(super) fn strip_leading_line(text: &str) -> String {
    text.strip_prefix('\n').unwrap_or(text).to_string()
}

pub(super) fn strip_trailing_lines(text: &str) -> String {
    let mut text = text.to_string();
    while text.ends_with('\n') || text.ends_with(' ') {
        if text.ends_with('\n') {
            text.pop();
            while text.ends_with(' ') || text.ends_with('\t') {
                text.pop();
            }
        } else {
            break;
        }
    }
    text
}

/// Whether a body reads the derivation its test verifies, which the lowering names `__self`.
pub(super) fn mentions_self(value: &TypedExpr) -> bool {
    nxl_elab::core::visit(
        value,
        &mut |expr| matches!(&expr.kind, ExprKind::Local { name, .. } if name == "__self"),
    )
}

/// Adds a `from` package's inputs to the ones the derivation underneath declares.
///
/// `need tool [ … ]` in a patch package means "and also these": `overrideAttrs` would
/// otherwise *replace* `nativeBuildInputs`, taking `b2` or a compiler away from the
/// derivation being patched.
pub(super) fn merge_inputs(derivation: &mut Vec<Bind>, stdenv: &nxl_std::Stdenv) {
    for binding in derivation.iter_mut() {
        if let Bind::Named { name, value, .. } = binding
            && stdenv.inherited_inputs.iter().any(|list| list == name)
            && matches!(value, NixExpr::List(_))
        {
            let ours = std::mem::replace(value, NixExpr::Null);
            *value = NixExpr::op(Op::Concat, read_old_list(name), ours);
        }
    }
}

/// Joins a package's `meta` with the one the derivation underneath carries: a `from`
/// package states a description and inherits the rest, and replacing the whole set would
/// drop the license the upstream derivation declares.
pub(super) fn merge_meta(derivation: &mut Vec<Bind>) {
    for binding in derivation.iter_mut() {
        if let Bind::Named { name, value, .. } = binding
            && name == "meta"
        {
            let ours = std::mem::replace(value, NixExpr::Null);
            *value = NixExpr::op(Op::Update, read_old("meta"), ours);
        }
    }
}

/// Joins a package's `passthru` with the one the derivation underneath carries: a builder
/// records the extension's identity there, and the package's tests must not replace it.
pub(super) fn merge_passthru(derivation: &mut Vec<Bind>) {
    for binding in derivation.iter_mut() {
        if let Bind::Named { name, value, .. } = binding
            && name == "passthru"
        {
            let ours = std::mem::replace(value, NixExpr::Null);
            *value = NixExpr::op(Op::Update, existing_passthru(), ours);
        }
    }
}

/// The `passthru` the derivation underneath already carries, as an expression that reads it
/// from `old`.
fn existing_passthru() -> NixExpr {
    read_old("passthru")
}

/// `old.<name> or <fallback>`, for an attribute a derivation may not carry.
pub(super) fn read_old_with(name: &str, fallback: NixExpr) -> NixExpr {
    NixExpr::Select {
        base: Box::new(NixExpr::ident("old")),
        path: name
            .split('.')
            .map(|segment| Selector::Name(segment.into()))
            .collect(),
        fallback: Some(Box::new(fallback)),
    }
}

/// `old.<name> or [ ]`, for an attribute that holds a list.
fn read_old_list(name: &str) -> NixExpr {
    NixExpr::Select {
        base: Box::new(NixExpr::ident("old")),
        path: vec![Selector::Name(name.into())],
        fallback: Some(Box::new(NixExpr::List(Vec::new()))),
    }
}

/// `+=` on an attribute the derivation carries: a list is extended, a string is joined to
/// what it already holds.
pub(super) fn append(previous: NixExpr, value: NixExpr, ty: &nxl_core::Type) -> NixExpr {
    joined(previous, value, Merge::Append, Some(ty))
}

/// `&=` on an attribute: the record the derivation carries, joined with the one written.
/// A field both records name is the one written here, which is what `//` says.
pub(super) fn join_records(previous: NixExpr, value: NixExpr) -> NixExpr {
    NixExpr::op(Op::Update, previous, value)
}

/// `-=` on an attribute: every element the right-hand side names is dropped, and the order of
/// the rest is kept.
pub(super) fn filter_out(previous: NixExpr, items: NixExpr) -> NixExpr {
    let element = NixExpr::ident("x");
    let held = NixExpr::apply(
        NixExpr::select(NixExpr::ident("builtins"), [Selector::Name("elem".into())]),
        vec![element.clone(), items],
    );
    // There is no negation node, so the test is written as equality with `false`.
    let keep = NixExpr::Lambda {
        param: Param::Name("x".into()),
        body: Box::new(NixExpr::op(Op::Eq, held, NixExpr::Bool(false))),
    };
    NixExpr::apply(
        NixExpr::select(
            NixExpr::ident("builtins"),
            [Selector::Name("filter".into())],
        ),
        vec![keep, previous],
    )
}

fn read_old(name: &str) -> NixExpr {
    NixExpr::Select {
        base: Box::new(NixExpr::ident("old")),
        path: vec![Selector::Name(name.into())],
        fallback: Some(Box::new(NixExpr::attrs(Vec::new()))),
    }
}

/// Replaces a directory in `patches` with the patches its `series` lists.
///
/// The declaration names the stack (`patches = [ ./patches/mutter ]`), and the target
/// language applies a *file*; the `series` file says which files and in what order, which is
/// a fact of the source rather than of the configuration, so it is read here.
/// Whether the write is the patch list.
pub(super) fn last_is_patches(path: &[String], stdenv: &nxl_std::Stdenv) -> bool {
    path.last().is_some_and(|last| *last == stdenv.patches)
}

/// The patch list, with every directory replaced by the files its `series` names.
///
/// The declaration names the stack (`patches = [ ./patches/mutter ]`), and the target
/// language applies a *file*; the `series` file says which files and in what order, which is
/// a fact of the source rather than of the configuration, so it is read here — from the file
/// the literal was written in, before the literal is resolved.
pub(super) fn expand_patch_directories(
    value: NixExpr,
    stdenv: &nxl_std::Stdenv,
    source: &str,
) -> NixExpr {
    let NixExpr::List(items) = value else {
        return value;
    };
    let base = std::path::Path::new(source)
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let mut expanded = Vec::new();
    for item in items {
        let NixExpr::Path(literal) = &item else {
            expanded.push(item);
            continue;
        };
        let directory = base.join(literal);
        let Ok(series) = std::fs::read_to_string(directory.join(&stdenv.patch_series)) else {
            expanded.push(item);
            continue;
        };
        for line in series.lines() {
            let name = line.trim();
            if name.is_empty() || name.starts_with('#') {
                continue;
            }
            // The path is written as the source wrote it, with the directory still in front.
            let joined = format!("{literal}/{name}");
            expanded.push(NixExpr::Path(joined));
        }
    }
    NixExpr::List(expanded)
}
