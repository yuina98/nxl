//! The module lists a host or a home declaration contributes.
//!
//! A host statement is a framework call built from the pieces the declaration mounts, and a
//! Home Manager block is the library's record of the users' modules; both lower into the
//! arguments the flake library's `configuration` and `homeUsers` read.

use nxl_nix::{Bind, NixExpr, Op, Param, Selector};

use super::{flake_lib_call_from, library_base, row_expr};

/// The `outputs` shape a flake needs when the declaration does not provide one.
/// The outputs a declaration without one starts from: nothing, so an export can fill it in.
pub fn default_outputs() -> NixExpr {
    NixExpr::Lambda {
        param: Param::Name("inputs".into()),
        body: Box::new(NixExpr::attrs(Vec::new())),
    }
}

/// `builtins.map (u: <mounts>) <source>`: the modules a `for` repeats.
pub fn mapped_modules(binding: &str, source: &NixExpr, mounts: Vec<NixExpr>) -> NixExpr {
    let mut pieces: Vec<NixExpr> = mounts
        .into_iter()
        .map(|mount| match mount {
            NixExpr::If { .. } => mount,
            other => NixExpr::list(vec![other]),
        })
        .collect();
    let body = if pieces.is_empty() {
        NixExpr::list(Vec::new())
    } else {
        let first = pieces.remove(0);
        pieces
            .into_iter()
            .fold(first, |acc, piece| NixExpr::op(Op::Concat, acc, piece))
    };
    concat_map(binding, source, body)
}

/// `builtins.concatMap (b: <body>) source`: the list a loop repeats, spliced.
///
/// `concatMap` rather than `map`: the body is a list of modules, and so is every `for` inside
/// it, which the module list takes as elements rather than a list of lists.
pub fn concat_map(binding: &str, source: &NixExpr, body: NixExpr) -> NixExpr {
    NixExpr::apply(
        NixExpr::select(
            NixExpr::ident("builtins"),
            [Selector::Name("concatMap".into())],
        ),
        vec![
            NixExpr::Lambda {
                param: Param::Name(binding.to_string()),
                body: Box::new(body),
            },
            source.clone(),
        ],
    )
}

/// The module list a body of pieces stands for: the modules written in one literal, the
/// pieces that are lists themselves spliced after it.
fn module_list(pieces: &[nxl_elab::core::HostPiece], lowering: &crate::lower::Lowering) -> NixExpr {
    let mut static_modules: Vec<NixExpr> = Vec::new();
    let mut splices: Vec<NixExpr> = Vec::new();
    for piece in pieces {
        let lowered = piece_module(piece, lowering);
        // Which piece is a list is a fact about the piece, not about the shape it lowered to:
        // a module may well be an application (`import(…)(…)`).
        if is_list_piece(piece) {
            splices.push(lowered)
        } else {
            static_modules.push(lowered)
        }
    }
    // An empty literal in front of a splice is noise, and the module list takes either form.
    let mut joined: Option<NixExpr> = if static_modules.is_empty() {
        None
    } else {
        Some(NixExpr::list(static_modules))
    };
    for splice in splices {
        joined = Some(match joined {
            None => splice,
            Some(joined) => NixExpr::op(Op::Concat, joined, splice),
        });
    }
    joined.unwrap_or_else(|| NixExpr::list(Vec::new()))
}

/// Whether a piece contributes a list of modules rather than one module.
fn is_list_piece(piece: &nxl_elab::core::HostPiece) -> bool {
    matches!(
        piece,
        nxl_elab::core::HostPiece::Mapped { .. } | nxl_elab::core::HostPiece::Optional { .. }
    )
}

/// One piece as a module, or as an `if` around one when the mount waits for evaluation.
fn piece_module(piece: &nxl_elab::core::HostPiece, lowering: &crate::lower::Lowering) -> NixExpr {
    match piece {
        // The piece keeps the spelling the source wrote: `.nxl` is the fact that says this
        // path is a module, which is what lets the bundle carry it. What is not a bundle
        // entry is compiled when the file, or this declaration, is written.
        nxl_elab::core::HostPiece::One(module) => if_exists(lowering.expression(module)),
        nxl_elab::core::HostPiece::EmittedOnce { path, value } => {
            let mut emitted = lowering.expression(value);
            for name in path.iter().rev() {
                emitted = NixExpr::attrs(vec![Bind::Named {
                    name: name.clone(),
                    value: emitted,
                    docs: Vec::new(),
                }]);
            }
            emitted
        }
        nxl_elab::core::HostPiece::Emitted {
            binding,
            source,
            prefix,
            dynamic,
            suffix,
            value,
        } => {
            let mut inner = lowering.expression(value);
            for name in suffix.iter().rev() {
                inner = NixExpr::attrs(vec![Bind::Named {
                    name: name.clone(),
                    value: inner,
                    docs: Vec::new(),
                }]);
            }
            let paired = NixExpr::apply(
                NixExpr::select(
                    NixExpr::ident("builtins"),
                    [Selector::Name("listToAttrs".into())],
                ),
                vec![NixExpr::apply(
                    NixExpr::select(NixExpr::ident("builtins"), [Selector::Name("map".into())]),
                    vec![
                        NixExpr::Lambda {
                            param: Param::Name(binding.clone()),
                            body: Box::new(NixExpr::attrs(vec![
                                Bind::Named {
                                    name: "name".into(),
                                    value: lowering.expression(dynamic),
                                    docs: Vec::new(),
                                },
                                Bind::Named {
                                    name: "value".into(),
                                    value: inner,
                                    docs: Vec::new(),
                                },
                            ])),
                        },
                        lowering.expression(source),
                    ],
                )],
            );
            let mut emitted = paired;
            for name in prefix.iter().rev() {
                emitted = NixExpr::attrs(vec![Bind::Named {
                    name: name.clone(),
                    value: emitted,
                    docs: Vec::new(),
                }]);
            }
            emitted
        }
        nxl_elab::core::HostPiece::Mapped {
            binding,
            source,
            body,
        } => {
            let mut hoisted: Vec<NixExpr> = Vec::new();
            let mut repeated: Vec<nxl_elab::core::HostPiece> = Vec::new();
            for piece in body {
                match piece {
                    nxl_elab::core::HostPiece::Emitted { .. } => {
                        hoisted.push(piece_module(piece, lowering))
                    }
                    other => repeated.push(other.clone()),
                }
            }
            // A loop whose body is only an `emit` contributes that attribute set and no
            // module of its own.
            if repeated.is_empty() {
                NixExpr::list(hoisted)
            } else {
                let mapped = concat_map(
                    binding,
                    &lowering.expression(source),
                    module_list(&repeated, lowering),
                );
                if hoisted.is_empty() {
                    mapped
                } else {
                    NixExpr::op(Op::Concat, NixExpr::list(hoisted), mapped)
                }
            }
        }
        // A condition around a mount is the language's `if`, not a library call: the module
        // list takes either branch, and naming no input keeps the product free of one.
        nxl_elab::core::HostPiece::Optional { condition, body } => NixExpr::if_then_else(
            lowering.expression(condition),
            module_list(body, lowering),
            NixExpr::list(Vec::new()),
        ),
    }
}

/// Whether a module piece is a plain list (a mount) or a `map` over a source.
pub(super) fn piece_is_list(piece: &NixExpr) -> bool {
    matches!(
        piece,
        NixExpr::List(_) | NixExpr::Path(_) | NixExpr::Attrs(_) | NixExpr::Select { .. }
    )
}

/// The framework's call for a constructor written as an expression.
///
/// `host("x86_64-linux") { env = MainEnv; mount … }` is `lib.nixosSystem { … }`, built here so
/// that a function can return it and an export can place it without the compiler knowing where
/// it will be placed.
pub fn host_value(
    value: &nxl_elab::core::HostValue,
    at: &nxl_elab::TypedExpr,
    lowering: &crate::lower::Lowering,
) -> NixExpr {
    let Some(row) = nxl_std::constructor(&value.constructor) else {
        return super::unknown_constructor(&value.constructor);
    };
    let home = row.package_set == "pkgs";
    // The system is a value: a written string, or whatever the declaration computed.
    let system = lowering.expression(&value.system);
    // `overlays += [ … ]`: the value may already be a list, and a single list is spliced
    // rather than wrapped in another.
    let overlays: Vec<NixExpr> = match value.overlays.as_slice() {
        [] => Vec::new(),
        [one] => match lowering.expression(one) {
            NixExpr::List(items) => items,
            other => vec![other],
        },
        many => many.iter().map(crate::lower::expression).collect(),
    };
    // Every piece lowers the same way here as inside a loop or a condition: the piece
    // itself says whether it is one module or a list of them. A splice is joined with `++`,
    // because the module system refuses a list inside a list.
    let mut static_pieces: Vec<NixExpr> = Vec::new();
    let mut splices: Vec<NixExpr> = Vec::new();
    for piece in &value.modules {
        if is_list_piece(piece) {
            splices.push(piece_module(piece, lowering));
        } else {
            static_pieces.push(piece_module(piece, lowering));
        }
    }
    if let Some(users) = &value.home_users
        && !home
    {
        let home_users_lib = nxl_std::constructors().1;
        let mut target = NixExpr::select(
            NixExpr::ident("inputs"),
            [Selector::Name(home_users_lib.input.clone())],
        );
        for name in &home_users_lib.module {
            target = NixExpr::select(target, [Selector::Name(name.clone())]);
        }
        static_pieces.push(target);
        static_pieces.push(home_manager_modules(users, "inputs", lowering));
    }
    let mut modules: Option<NixExpr> = if static_pieces.is_empty() {
        None
    } else {
        Some(NixExpr::list(static_pieces))
    };
    for splice in splices {
        modules = Some(match modules {
            None => splice,
            Some(joined) => NixExpr::op(Op::Concat, joined, splice),
        });
    }
    let modules = modules.unwrap_or_else(|| NixExpr::list(Vec::new()));
    let environment = value
        .environment
        .as_ref()
        .map(|environment| lowering.expression(environment));
    let special = value
        .args
        .as_ref()
        .map(|args| lowering.expression(args))
        .unwrap_or_else(|| NixExpr::attrs(Vec::new()));
    let _ = at;
    let call = flake_lib_call_from(
        library_base(lowering),
        "configuration",
        vec![
            ("row", row_expr(&row)),
            ("inputs", NixExpr::ident("inputs")),
            ("system", system.clone()),
            ("environment", environment.unwrap_or(NixExpr::Null)),
            ("special", special),
            ("overlays", NixExpr::list(overlays)),
            ("modules", modules),
        ],
    );
    // A host is a record rather than the call itself: the export reads `.configuration` and
    // the library merges `.checks` by `.system`, so a host reached through a call carries the
    // checks it states just as an inline one does. `self` inside a member is the
    // configuration, bound once here so a check and the machine share one evaluation.
    let checks: Vec<Bind> = value
        .checks
        .iter()
        .map(|(name, value)| Bind::Named {
            name: name.clone(),
            value: lowering
                .with_self(Some(HOST_VALUE.into()))
                .expression(value),
            docs: Vec::new(),
        })
        .collect();
    NixExpr::Let {
        bindings: vec![Bind::Named {
            name: HOST_VALUE.into(),
            value: call,
            docs: Vec::new(),
        }],
        body: Box::new(NixExpr::attrs(vec![
            Bind::Named {
                name: "system".into(),
                value: system,
                docs: Vec::new(),
            },
            Bind::Named {
                name: "configuration".into(),
                value: NixExpr::ident(HOST_VALUE),
                docs: Vec::new(),
            },
            Bind::Named {
                name: "checks".into(),
                value: NixExpr::attrs(checks),
                docs: Vec::new(),
            },
        ])),
    }
}

/// The name a host value binds its own configuration to, so a member of `checks` reads the
/// machine it describes without a second call.
pub const HOST_VALUE: &str = "__host";

/// The Home Manager settings a host's `homeUsers` block contributes.
///
/// The record itself — the shared package set, the declaration's options, and the users as a
/// record of their modules — is the library's. What is computed here is only what needs the
/// compiler's own lowering: the option record, the modules, and the list a `for` walks.
fn home_manager_modules(
    users: &nxl_elab::core::HostUsers,
    inputs: &str,
    lowering: &crate::lower::Lowering,
) -> NixExpr {
    let _ = inputs;
    let options = users
        .options
        .as_ref()
        .map(|options| lowering.expression(options))
        .unwrap_or_else(|| NixExpr::attrs(Vec::new()));
    let modules_of = |modules: &[nxl_elab::TypedExpr]| {
        NixExpr::attrs(vec![Bind::Named {
            name: "imports".into(),
            value: NixExpr::list(
                modules
                    .iter()
                    .map(|module| crate::rebase::compiled(lowering.expression(module)))
                    .collect(),
            ),
            docs: Vec::new(),
        }])
    };
    let named = users
        .users
        .iter()
        .filter_map(|(name, modules)| {
            Some(Bind::Named {
                name: name.clone()?,
                value: modules_of(modules),
                docs: Vec::new(),
            })
        })
        .collect();
    let looped = match (&users.loop_source, &users.loop_binding) {
        (Some(source), Some(binding)) => {
            let imports = users
                .users
                .iter()
                .find(|(name, _)| name.is_none())
                .map(|(_, modules)| modules_of(modules))
                .unwrap_or_else(|| NixExpr::attrs(Vec::new()));
            NixExpr::attrs(vec![
                Bind::Named {
                    name: "source".into(),
                    value: lowering.expression(source),
                    docs: Vec::new(),
                },
                Bind::Named {
                    name: "binding".into(),
                    value: NixExpr::string(binding.clone()),
                    docs: Vec::new(),
                },
                Bind::Named {
                    name: "imports".into(),
                    value: imports,
                    docs: Vec::new(),
                },
            ])
        }
        _ => NixExpr::Null,
    };
    let settings = flake_lib_call_from(
        library_base(lowering),
        "homeUsers",
        vec![
            ("options", options),
            ("users", NixExpr::attrs(named)),
            ("loop", looped),
        ],
    );
    NixExpr::attrs(vec![Bind::Named {
        name: nxl_std::constructors().1.settings,
        value: settings,
        docs: Vec::new(),
    }])
}

/// A mount the compiler cannot check: an interpolated path names something only evaluation
/// knows, so it is contributed only when it exists.
///
/// `(if builtins.pathExists <p> then [ <p> ] else [ ])`: the module list takes the splice, and
/// nothing about the path is decided while compiling.
pub fn if_exists(module: NixExpr) -> NixExpr {
    let path = match &module {
        NixExpr::Path(literal) => literal.clone(),
        // Anything else is a module the compiler already checked: it goes in as it is.
        _ => return module,
    };
    if !path.contains("${") {
        return module;
    }
    let exists = NixExpr::apply(
        NixExpr::select(
            NixExpr::ident("builtins"),
            [Selector::Name("pathExists".into())],
        ),
        vec![module.clone()],
    );
    NixExpr::If {
        condition: Box::new(exists),
        then_branch: Box::new(NixExpr::list(vec![module])),
        else_branch: Box::new(NixExpr::list(Vec::new())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_inside_a_loop_repeats_what_the_inner_one_produces() {
        // `for u in us { for m in mods.${u} { mount m } }`: the inner loop is a list of its
        // own, spliced by the outer `concatMap` — not a body that lowers to nothing.
        let inner = concat_map(
            "m",
            &NixExpr::select(
                NixExpr::ident("mods"),
                [Selector::Dynamic(Box::new(NixExpr::ident("u")))],
            ),
            NixExpr::list(vec![NixExpr::ident("m")]),
        );
        let outer = concat_map("u", &NixExpr::ident("us"), NixExpr::list(vec![inner]));
        let printed = nxl_nix::printer::print(&outer);
        assert_eq!(
            printed.trim_end(),
            "builtins.concatMap (u: [ (builtins.concatMap (m: [ m ]) mods.${u}) ]) us"
        );
    }

    #[test]
    fn an_emit_in_a_loop_is_built_once_beside_it() {
        // `for v in vs { emit specialisation.${v}.configuration = … }`: one attribute set for
        // the whole list, not one per element.
        let emitted = NixExpr::attrs(vec![Bind::Named {
            name: "specialisation".into(),
            value: NixExpr::ident("built"),
            docs: Vec::new(),
        }]);
        let printed = nxl_nix::printer::print(&NixExpr::op(
            Op::Concat,
            NixExpr::list(vec![emitted]),
            concat_map("v", &NixExpr::ident("vs"), NixExpr::list(Vec::new())),
        ));
        assert!(
            printed.starts_with("[ { specialisation = built; } ]"),
            "{printed}"
        );
    }
}
