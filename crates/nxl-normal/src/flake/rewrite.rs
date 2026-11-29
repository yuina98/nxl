//! The module set a flake declaration names, pointed at the bundle.
//!
//! `flake.nxl` writes `modules = [ ./modules ]`, which the lowering has already turned into a
//! select the bundle answers to. This module inserts the package module in front of that
//! select and hands the package table to the module set through `specialArgs`.

use nxl_nix::{Bind, NixExpr, Selector};

use super::MODULES;

/// Replaces the module set with a select into the bundle, and leaves every other path alone.
///
/// `flake.nxl` writes `modules = [ ./modules ]`; in the bundle that directory is one entry,
/// so it becomes `modules = [ (import ./bundle.nix)."modules/default" ]`, or
/// `modules = [ self."modules/default" ]` when the flake carries the bundle.
pub(super) fn link_entry(
    outputs: &NixExpr,
    entry: Option<&str>,
    table: Option<&str>,
    module: Option<&NixExpr>,
) -> NixExpr {
    let Some(entry) = entry else {
        return outputs.clone();
    };
    let select = NixExpr::select(
        NixExpr::ident(MODULES),
        [Selector::Quoted(entry.to_string())],
    );
    let table = table
        .map(|id| NixExpr::select(NixExpr::ident(MODULES), [Selector::Quoted(id.to_string())]));
    rewrite(outputs, &select, table.as_ref(), module)
}

fn rewrite(
    expr: &NixExpr,
    select: &NixExpr,
    table: Option<&NixExpr>,
    module: Option<&NixExpr>,
) -> NixExpr {
    match expr {
        // The module set is written as a directory; the bundle holds it under one id.
        NixExpr::List(items) => {
            let mut linked: Vec<NixExpr> = Vec::new();
            for item in items {
                match item {
                    // The module set is one entry of the bundle, and the lowering wrote it as
                    // the select: the package module goes in front of it, because that is what
                    // puts the packages into every `pkgs` instance the set builds.
                    other if other == select => {
                        if let Some(module) = module {
                            linked.push(module.clone());
                        }
                        linked.push(other.clone());
                    }
                    other => linked.push(rewrite(other, select, table, module)),
                }
            }
            NixExpr::List(linked)
        }
        // The package table reaches the module set as a `specialArgs` member: the engine
        // reads it while modules are collected, and only `specialArgs` is available then.
        NixExpr::Attrs(bindings) => NixExpr::Attrs(
            bindings
                .iter()
                .map(|binding| match binding {
                    Bind::Named { name, value, docs } if name == "specialArgs" => {
                        let mut fields = match value {
                            NixExpr::Attrs(fields) => fields.clone(),
                            other => vec![Bind::Named {
                                name: "extra".into(),
                                value: other.clone(),
                                docs: Vec::new(),
                            }],
                        };
                        if let Some(table) = table {
                            fields.push(Bind::Named {
                                name: nxl_core::protocol::PACKAGES_ARG.into(),
                                value: table.clone(),
                                docs: Vec::new(),
                            });
                        }
                        Bind::Named {
                            name: name.clone(),
                            value: NixExpr::Attrs(fields),
                            docs: docs.clone(),
                        }
                    }
                    Bind::Named { name, value, docs } => Bind::Named {
                        name: name.clone(),
                        value: rewrite(value, select, table, module),
                        docs: docs.clone(),
                    },
                    Bind::NamedQuoted { name, value } => Bind::NamedQuoted {
                        name: name.clone(),
                        value: rewrite(value, select, table, module),
                    },
                    Bind::NamedDynamic { name, value } => Bind::NamedDynamic {
                        name: name.clone(),
                        value: rewrite(value, select, table, module),
                    },
                    Bind::Inherit { from, names } => Bind::Inherit {
                        from: from
                            .as_ref()
                            .map(|from| rewrite(from, select, table, module)),
                        names: names.clone(),
                    },
                })
                .collect(),
        ),
        NixExpr::Lambda { param, body } => NixExpr::Lambda {
            param: param.clone(),
            body: Box::new(rewrite(body, select, table, module)),
        },
        NixExpr::Apply {
            function,
            arguments,
            trailing_record,
        } => NixExpr::Apply {
            function: Box::new(rewrite(function, select, table, module)),
            arguments: arguments
                .iter()
                .map(|argument| rewrite(argument, select, table, module))
                .collect(),
            trailing_record: *trailing_record,
        },
        NixExpr::Let { bindings, body } => NixExpr::Let {
            bindings: bindings.clone(),
            body: Box::new(rewrite(body, select, table, module)),
        },
        NixExpr::If {
            condition,
            then_branch,
            else_branch,
        } => NixExpr::If {
            condition: Box::new(rewrite(condition, select, table, module)),
            then_branch: Box::new(rewrite(then_branch, select, table, module)),
            else_branch: Box::new(rewrite(else_branch, select, table, module)),
        },
        // `(evalModules { … }).config.flake`: the selection is the outermost node, so the walk
        // has to go through it to reach the module list.
        NixExpr::Select {
            base,
            path,
            fallback,
        } => NixExpr::Select {
            base: Box::new(rewrite(base, select, table, module)),
            path: path.clone(),
            fallback: fallback
                .as_ref()
                .map(|fallback| Box::new(rewrite(fallback, select, table, module))),
        },
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_over_the_option_set_is_walked_through() {
        // The lowering wrote the module set as the select the flake's modules answer to.
        let module_set = NixExpr::select(
            NixExpr::ident(MODULES),
            [Selector::Quoted("modules/default".into())],
        );
        let record = NixExpr::attrs(vec![Bind::Named {
            name: "modules".into(),
            value: NixExpr::list(vec![module_set]),
            docs: Vec::new(),
        }]);
        let outputs = NixExpr::Select {
            base: Box::new(NixExpr::apply(NixExpr::ident("evalModules"), vec![record])),
            path: vec![
                Selector::Name("config".into()),
                Selector::Name("flake".into()),
            ],
            fallback: None,
        };
        let linked = link_entry(&outputs, Some("modules/default"), None, None);
        let printed = nxl_nix::printer::print(&linked);
        assert!(
            printed.contains("__modules.\"modules/default\""),
            "{printed}"
        );
    }

    #[test]
    fn other_paths_are_left_alone() {
        let outputs = NixExpr::list(vec![NixExpr::Path("./dev/shell.nix".into())]);
        let linked = link_entry(&outputs, Some("modules/default"), None, None);
        assert_eq!(nxl_nix::printer::print(&linked), "[ ./dev/shell.nix ]\n");
    }
}
