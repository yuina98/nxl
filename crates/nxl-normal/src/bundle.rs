//! One file instead of a tree.
//!
//! A bundle is an attribute set keyed by module id, with a `self` that lets one module name
//! another: `imports = [ self."home/profiles/base" ]`. Sibling `.nxl` imports therefore stop
//! being file paths — they are selects into the same file — while a path to a hand-written
//! `.nix` helper stays a path and is rebased to the bundle's place.

use std::collections::BTreeMap;

use nxl_nix::{Bind, NixExpr};

/// The id a source path is known by inside the bundle: its path without the extension.
pub fn id_of(source: &str) -> String {
    let path = std::path::Path::new(source);
    let without_extension = path.with_extension("");
    let text = without_extension.display().to_string();
    text.trim_start_matches("./").to_string()
}

/// Builds the bundle: a recursive attribute set of the modules, in the order given.
///
/// A module arrives lowered for this file: a reference to another module is already the select
/// into this set, and every path literal is written from where the bundle sits.
pub fn build(modules: Vec<(String, NixExpr)>) -> NixExpr {
    wrap(attributes(modules))
}

/// The same set without the `self` around it: a caller that binds the name itself — the
/// generated flake, which holds the modules beside its outputs — inlines this value.
pub fn attributes(modules: Vec<(String, NixExpr)>) -> NixExpr {
    let mut bindings = Vec::new();
    for (id, module) in modules {
        // Linking happens first, on the paths as written beside the module — a `.nxl`
        // spelling is the one fact that tells a module reference from a path a caller reads.
        // What is left is then compiled, because the target language cannot read a `.nxl`.
        // A module reference was already lowered to a select into this file, so what is left
        // to do is the `.nxl` spelling an asset may still carry.
        let compiled = crate::rebase::compiled_paths(module);
        bindings.push(Bind::Named {
            name: id,
            value: compiled,
            docs: Vec::new(),
        });
    }
    NixExpr::attrs(bindings)
}

/// `let self = attributes; in self`: the target language's `let` is recursive, so a module
/// can name another one through `self` without a parameter for the caller to pass.
pub fn wrap(attributes: NixExpr) -> NixExpr {
    NixExpr::Let {
        bindings: vec![Bind::Named {
            name: "self".into(),
            value: attributes,
            docs: Vec::new(),
        }],
        body: Box::new(NixExpr::ident("self")),
    }
}

pub fn ids(modules: &[(String, NixExpr)]) -> Vec<String> {
    let map: BTreeMap<String, ()> = modules.iter().map(|(id, _)| (id.clone(), ())).collect();
    map.into_keys().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxl_nix::Selector;

    #[test]
    fn an_id_is_the_path_without_its_extension() {
        assert_eq!(id_of("./home/profiles/base.nxl"), "home/profiles/base");
        assert_eq!(id_of("a/b.nxl"), "a/b");
    }

    #[test]
    fn the_set_is_recursive_and_holds_what_it_is_given() {
        // A reference arrives as the select the lowering wrote, because the bundle it names
        // is the `let` this function builds.
        let module = NixExpr::attrs(vec![Bind::Named {
            name: "imports".into(),
            value: NixExpr::list(vec![NixExpr::select(
                NixExpr::ident("self"),
                [Selector::Quoted("other".into())],
            )]),
            docs: Vec::new(),
        }]);
        let built = build(vec![("other".into(), module)]);
        let printed = nxl_nix::printer::print(&built);
        assert!(printed.starts_with("let"), "{printed}");
        assert!(printed.contains("self.\"other\""), "{printed}");
    }

    #[test]
    fn a_path_a_caller_reads_is_the_compiled_file() {
        let module = NixExpr::attrs(vec![Bind::Named {
            name: "files".into(),
            value: NixExpr::Path("./notes.nxl".into()),
            docs: Vec::new(),
        }]);
        let built = build(vec![("x".into(), module)]);
        assert!(nxl_nix::printer::print(&built).contains("./notes.nix"));
    }
}
