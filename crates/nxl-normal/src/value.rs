//! A file that is a value rather than a module or a package.
//!
//! Some sources hold a plain expression — an overlay, a helper a module imports by path.
//! They have no place in the configuration and no derivation to build, so their generated
//! `.nix` is the expression itself, with the file's `let` bindings around it.

use nxl_elab::TopItem;
use nxl_nix::{Bind, NixExpr, Param};

use crate::lower::Lowering;

/// The expression a file holds, or `None` when it holds no value at the end. `lowering` says
/// which file it is written into, which is what its path literals are written from.
pub fn file(items: &[TopItem], lowering: &Lowering) -> Option<NixExpr> {
    let mut bindings = Vec::new();
    let mut value = None;
    for item in items {
        match item {
            TopItem::Let {
                value: bound,
                bindings: pattern,
                ..
            } => {
                // A pattern binds the field or position it names (`let { a } = r` is
                // `a = r.a`), and a plain name keeps the value itself; the reads are the
                // ones the elaborator recorded for the pattern.
                for binding in pattern {
                    bindings.push(Bind::Named {
                        name: binding.name.clone(),
                        value: crate::lower::read_path(
                            lowering.expression(bound),
                            &binding.path,
                            binding.default.as_deref().map(|it| lowering.expression(it)),
                        ),
                        docs: Vec::new(),
                    });
                }
            }
            TopItem::Value(expr) => value = Some(lowering.expression(expr)),
            // `import "./a.nxl" as A`: the alias is the other file's value, so the binding is
            // the import itself. Its path is rewritten to the compiled file beside the source.
            TopItem::Import { name, source } => {
                bindings.push(Bind::Named {
                    name: name.clone(),
                    value: NixExpr::apply(
                        NixExpr::ident("import"),
                        vec![NixExpr::Path(source.clone())],
                    ),
                    docs: Vec::new(),
                });
            }
            // A `type` or an `interface` declares no value of its own: the file is still the
            // expression at its end.
            TopItem::Alias | TopItem::Interface { .. } => {}
            _ => return None,
        }
    }
    let body = value?;
    let body = if bindings.is_empty() {
        body
    } else {
        NixExpr::Let {
            bindings,
            body: Box::new(body),
        }
    };
    // A value that reads a name the file does not bind takes it as a parameter: `{ lib, ... }:
    // <value>`. The caller that applies the file — the package engine through `callPackage`, or
    // the module system — has those names, and a file written beside its source would otherwise
    // hold a free variable the target language refuses.
    let read = free_names(items);
    if read.is_empty() || matches!(body, NixExpr::Lambda { .. }) {
        return Some(body);
    }
    Some(NixExpr::Lambda {
        param: Param::Record {
            fields: read.into_iter().map(|name| (name, None)).collect(),
            rest: true,
        },
        body: Box::new(body),
    })
}

/// The names a value file's items read from their surroundings.
fn free_names(items: &[TopItem]) -> Vec<String> {
    let mut names = Vec::new();
    let mut holds_a_pipe = false;
    let mut binds_lib = false;
    for item in items {
        let value = match item {
            TopItem::Let {
                value, bindings, ..
            } => {
                binds_lib |= bindings.iter().any(|binding| binding.name == "lib");
                value
            }
            TopItem::Value(value) => value,
            _ => continue,
        };
        holds_a_pipe |= crate::lower::writes_lib(value);
        for name in crate::lower::expression_globals(value) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    // A pipe is written as `lib.pipe`, which the target language has no builtin for, so a
    // file that holds one takes `lib` — unless its own `let` is what names it.
    if holds_a_pipe && !binds_lib && !names.iter().any(|name| name == "lib") {
        names.push("lib".to_string());
    }
    names
}
