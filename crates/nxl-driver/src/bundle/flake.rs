//! Generating the `flake.nix` text a declaration lowers to, and reading the lock for the
//! inputs it declares.

use std::path::{Path, PathBuf};

use super::compiled_module;

/// The inputs each locked flake declares, read from `flake.lock`.
///
/// `shared` alignment needs to know which dependants have an input of a given name, and the
/// lock is the only static record of it: `nodes.<node>.inputs` names a flake's own inputs,
/// and `/root` names the node the flake itself is.
pub fn lock_children(declaration: &Path) -> std::collections::BTreeMap<String, Vec<String>> {
    use serde_json::Value;

    let mut children = std::collections::BTreeMap::new();
    let Some(text) = std::fs::read_to_string(declaration.with_file_name("flake.lock")).ok() else {
        return children;
    };
    let Some(root) = serde_json::from_str::<Value>(&text).ok() else {
        return children;
    };
    let (Some(Value::String(entry)), Some(Value::Object(nodes))) =
        (root.pointer("/root"), root.pointer("/nodes"))
    else {
        return children;
    };
    let declared = nodes.get(entry).and_then(|node| node.pointer("/inputs"));
    let Some(Value::Object(declared)) = declared else {
        return children;
    };
    for (name, target) in declared {
        // A `follows` entry declares nothing of its own; a node name does.
        let Value::String(node) = target else {
            continue;
        };
        let Some(Value::Object(fields)) = nodes.get(node.as_str()) else {
            continue;
        };
        let Some(Value::Object(own)) = fields.get("inputs") else {
            continue;
        };
        children.insert(name.clone(), own.keys().cloned().collect());
    }
    children
}

/// The `flake.nix` text the declaration lowers to.
/// The `flake.nix` text the declaration lowers to, with the modules inlined: the module set
/// is a `let` inside `outputs`, and the file is the only product a tree needs.
pub fn write_inline_flake(
    declaration: &Path,
    files: &[PathBuf],
    attributes: nxl_nix::NixExpr,
) -> Result<String, String> {
    let flake = flake_expression(declaration, files)?;
    let flake = wrap_outputs(flake, attributes);
    Ok(nxl_nix::printer::print(&flake))
}

/// Binds the modules inside the `outputs` lambda, where the flake reads them.
fn wrap_outputs(flake: nxl_nix::NixExpr, attributes: nxl_nix::NixExpr) -> nxl_nix::NixExpr {
    let nxl_nix::NixExpr::Attrs(bindings) = flake else {
        return flake;
    };
    nxl_nix::NixExpr::Attrs(
        bindings
            .into_iter()
            .map(|binding| match binding {
                nxl_nix::Bind::Named { name, value, docs } if name == "outputs" => {
                    let value = match value {
                        nxl_nix::NixExpr::Lambda { param, body } => nxl_nix::NixExpr::Lambda {
                            param,
                            body: Box::new(nxl_nix::NixExpr::Let {
                                bindings: vec![
                                    nxl_nix::Bind::Named {
                                        name: "self".into(),
                                        value: attributes.clone(),
                                        docs: Vec::new(),
                                    },
                                    nxl_nix::Bind::Named {
                                        name: nxl_normal::flake::MODULES.into(),
                                        value: nxl_nix::NixExpr::ident("self"),
                                        docs: Vec::new(),
                                    },
                                ],
                                body,
                            }),
                        },
                        other => nxl_nix::NixExpr::Let {
                            bindings: vec![
                                nxl_nix::Bind::Named {
                                    name: "self".into(),
                                    value: attributes.clone(),
                                    docs: Vec::new(),
                                },
                                nxl_nix::Bind::Named {
                                    name: nxl_normal::flake::MODULES.into(),
                                    value: nxl_nix::NixExpr::ident("self"),
                                    docs: Vec::new(),
                                },
                            ],
                            body: Box::new(other),
                        },
                    };
                    nxl_nix::Bind::Named { name, value, docs }
                }
                other => other,
            })
            .collect(),
    )
}

fn flake_expression(declaration: &Path, files: &[PathBuf]) -> Result<nxl_nix::NixExpr, String> {
    let text = std::fs::read_to_string(declaration).map_err(|error| error.to_string())?;
    let parsed = nxl_syntax::parse(&text);
    if !parsed.errors.is_empty() {
        return Err(parsed
            .errors
            .first()
            .map(|error| error.message.clone())
            .unwrap_or_else(|| "the flake declaration does not parse".into()));
    }
    let lowered = nxl_syntax::lower(
        parsed.syntax(),
        std::sync::Arc::new(declaration.to_path_buf()),
    );
    let lock = nxl_lock::Lockfile::beside(declaration);
    let mut table = nxl_elab::resolve::ModuleTable::new();
    table.register_all(files.iter().cloned());
    let world = nxl_elab::World::build_in(
        std::sync::Arc::new(lowered.file.clone()),
        declaration,
        &crate::DiskFiles,
        table,
    );
    let flake =
        nxl_elab::elaborate_flake(&lowered.file, &nxl_elab::Summary::default(), &world, &lock)
            .ok_or_else(|| "no `flake { … }` declaration".to_string())?;
    // A diagnostic means the generated flake would carry a free name or a lost module. Keep
    // the source and say what is wrong instead of writing a file that reads as right.
    if let Some(error) = flake.diagnostics.iter().find(|error| error.is_error()) {
        let (line, column) = error.span.line_col(&text);
        let rule = error
            .rule
            .map(|rule| format!("error[{rule}]: "))
            .unwrap_or_default();
        return Err(format!("{line}:{column}: {rule}{}", error.message));
    }
    // The declaration reads the modules this file carries: every module reference it holds
    // is a select into `__modules`.
    let lowering = nxl_normal::lower::Lowering::bundled(
        nxl_normal::rebase::OutputTarget::At(declaration.with_extension("nix")),
        declaration,
        nxl_nix::NixExpr::ident(nxl_normal::flake::MODULES),
    );
    let parts = nxl_normal::flake::Parts {
        description: flake
            .description
            .as_ref()
            .and_then(|value| match &value.kind {
                nxl_elab::core::ExprKind::Str(parts) => Some(
                    parts
                        .iter()
                        .filter_map(|part| part.text.clone())
                        .collect::<Vec<_>>()
                        .join(""),
                ),
                _ => None,
            }),
        // `inputs { … }` is the one declaration the inputs come from.
        inputs: match &flake.input_declarations {
            Some(entries) => {
                let lowered: Vec<nxl_normal::flake::Input> = entries
                    .iter()
                    .map(|entry| nxl_normal::flake::Input {
                        name: entry.name.clone(),
                        shared: entry.qualifier == Some(nxl_syntax::ast::InputQualifier::Shared),
                        isolated: entry.qualifier
                            == Some(nxl_syntax::ast::InputQualifier::Isolated),
                        source_only: entry.kind == Some(nxl_syntax::ast::InputKind::Source),
                        value: lowering.expression(&entry.source),
                        extra: entry.extra.as_ref().map(|value| lowering.expression(value)),
                        docs: entry.docs.clone(),
                    })
                    .collect();
                Some(nxl_normal::flake::inputs(
                    &lowered,
                    &lock_children(declaration),
                ))
            }
            None => None,
        },
        outputs: flake
            .outputs
            .as_ref()
            .map(|value| lowering.expression(value))
            .unwrap_or_else(nxl_normal::flake::default_outputs),
        entry: Some("modules/default".to_string()),
        table: Some(nxl_core::protocol::BundleTableSpec::ATTR_KEY.to_string()),
        environments: flake
            .environments
            .iter()
            .map(|environment| nxl_normal::environment::Environment {
                name: environment.name.clone(),
                base: lowering.expression(&environment.base),
                config: environment
                    .config
                    .as_ref()
                    .map(|value| lowering.expression(value)),
                // `overlays = [ … ]` is one list per value written, and a value may be the
                // list itself; a nested list is spliced so the chain stays flat.
                overlays: environment
                    .overlays
                    .iter()
                    .flat_map(|value| match lowering.expression(value) {
                        nxl_nix::NixExpr::List(items) => items,
                        other => vec![other],
                    })
                    .collect(),
            })
            .collect(),
        systems: flake
            .systems
            .as_ref()
            .map(|value| lowering.expression(value)),
        bindings: flake
            .bindings
            .iter()
            .map(|(name, value)| {
                let expr = lowering.expression(value);
                // `import(@/lib/values.nxl)`: the root holds the compiled file.
                (name.clone(), nxl_normal::rebase::compiled(expr))
            })
            .collect(),
        // A host value is a record whatever wrote it: the call's own result and an inline
        // spec lower to the same shape, so the library merges `checks` without the export
        // unwrapping anything by name.
        hosts: flake
            .configs
            .iter()
            .filter_map(|config| {
                let value = config.value.as_ref()?;
                Some((config.name.clone(), lowering.expression(value)))
            })
            .collect(),
        configs: flake
            .configs
            .iter()
            .map(|config| nxl_normal::flake::Config {
                value: config
                    .value
                    .as_ref()
                    .map(|value| lowering.expression(value)),
                slot: config.slot.clone(),
                name: config.name.clone(),
                system: config.system.clone(),

                constructor: config.constructor.clone(),
                environment: config
                    .environment
                    .as_ref()
                    .map(|value| lowering.expression(value)),
                // A path in a configuration is written from the file that holds it, so it is
                // rebased to the bundle the way a module's paths are.
                modules: config
                    .modules
                    .iter()
                    .map(|piece| match piece {
                        nxl_elab::ModulePiece::One(module) => {
                            compiled_module(lowering.expression(module))
                        }
                        // `for u in xs { mount … }`: one module list per element, so the
                        // output maps over the source.
                        nxl_elab::ModulePiece::Mapped {
                            binding,
                            source,
                            mounts,
                        } => {
                            let source = lowering.expression(source);
                            let inner: Vec<nxl_nix::NixExpr> = mounts
                                .iter()
                                .map(|mount| {
                                    let expr = lowering.expression(mount);
                                    compiled_module(expr)
                                })
                                .collect();
                            nxl_normal::flake::mapped_modules(binding, &source, inner)
                        }
                    })
                    .collect(),
                overlays: config
                    .overlays
                    .iter()
                    .map(|overlay| lowering.expression(overlay))
                    .collect(),
                special_args: config.args.as_ref().map(|args| lowering.expression(args)),
                home_users: config
                    .home_users
                    .as_ref()
                    .map(|users| nxl_normal::flake::HomeUsers {
                        loop_binding: users.loop_binding.clone(),
                        loop_source: users
                            .loop_source
                            .as_ref()
                            .map(|source| lowering.expression(source)),
                        options: users
                            .options
                            .as_ref()
                            .map(|options| lowering.expression(options)),
                        users: users
                            .users
                            .iter()
                            .map(|(key, modules)| {
                                (
                                    match key {
                                        nxl_syntax::ast::Segment::Dynamic(expr) => {
                                            nxl_normal::flake::Key::Variable(match &expr.kind {
                                                nxl_syntax::ast::ExprKind::Name(name) => {
                                                    name.clone()
                                                }
                                                _ => String::new(),
                                            })
                                        }
                                        other => nxl_normal::flake::Key::Name(match other {
                                            nxl_syntax::ast::Segment::Name(name) => name.clone(),
                                            nxl_syntax::ast::Segment::Quoted(name) => name.clone(),
                                            _ => String::new(),
                                        }),
                                    },
                                    modules
                                        .iter()
                                        .map(|module| {
                                            let expr = lowering.expression(module);
                                            compiled_module(expr)
                                        })
                                        .collect(),
                                )
                            })
                            .collect(),
                    }),
            })
            .collect(),
        slots: flake
            .slots
            .iter()
            .map(|(slot, name, value)| (slot.clone(), name.clone(), lowering.expression(value)))
            .collect(),
        export: flake
            .packages
            .as_ref()
            .map(|packages| nxl_normal::flake::Export {
                environment: packages.environment.clone(),
                environment_bound: packages.environment_bound,
                check_name: packages.check_name.clone(),
                bindings: packages
                    .bindings
                    .iter()
                    .map(|(slot, value)| (slot.clone(), lowering.expression(value)))
                    .collect(),
                dev_shells: packages.dev_shells,
                checks: packages.checks,
                excluded: packages.excluded.clone(),
                overlay: packages.overlay,
            }),
    };
    Ok(parts.lower())
}
