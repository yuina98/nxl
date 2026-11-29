//! The `flake.nix` a bundle is read from.
//!
//! `flake.nxl` states the description, the inputs and one expression that turns the inputs
//! into outputs. The generated file keeps those three and points `modules` at the bundle
//! entry instead of a directory, so the repository is evaluated without a materialized tree.

use nxl_nix::{Bind, NixExpr, Op, Param, Selector};

mod hosts;
mod inputs;
mod rewrite;

use hosts::piece_is_list;
use inputs::field;
use rewrite::link_entry;

pub use hosts::{concat_map, default_outputs, host_value, if_exists, mapped_modules};
pub use inputs::{Input, inputs};

/// The name the generated flake reads its modules by. Not `self`: the declaration binds
/// that to its overlay anchor, and the module bodies keep their own `self`.
pub const MODULES: &str = "__modules";

/// One configuration a `export <slot>` block names.
pub struct Config {
    /// `nixosConfigurations`, `homeConfigurations` or `darwinConfigurations`.
    pub slot: String,
    pub name: String,
    /// `host1 = mkHost(cfg)`: the configuration already built by the declaration.
    pub value: Option<NixExpr>,
    pub system: String,
    /// `host`, `home` or `darwin`.
    pub constructor: String,
    /// `env = <package set>`: the set the configuration is built in.
    pub environment: Option<NixExpr>,
    /// `args { … }`, which becomes `specialArgs` or `extraSpecialArgs` by dialect.
    /// The modules it mounts, in source order, and the pieces that repeat over a list.
    pub modules: Vec<NixExpr>,
    /// `overlays += [ … ]`: extensions its package set takes.
    pub overlays: Vec<NixExpr>,
    pub special_args: Option<NixExpr>,
    /// `homeUsers(…) { … }`: the Home Manager block of a NixOS host.
    pub home_users: Option<HomeUsers>,
}

/// The key of a `homeUsers` entry: a written name, or the variable of the loop around it.
pub enum Key {
    Name(String),
    /// `[u] = { … }` with `u` bound by a `for`, so the attribute set is built with
    /// `listToAttrs` rather than written out.
    Variable(String),
}

/// A host's Home Manager block, lowered.
pub struct HomeUsers {
    pub options: Option<NixExpr>,
    /// The list a `for` around the users iterates, when the declaration has one.
    pub loop_source: Option<NixExpr>,
    pub loop_binding: Option<String>,
    /// User name to the modules it mounts.
    pub users: Vec<(Key, Vec<NixExpr>)>,
}

/// `export packages from … { env = …; bind environments { … }; derive … }`.
pub struct Export {
    /// The name the package set is read by; `environment_bound` says whether the declaration
    /// binds it or the export does.
    pub environment: String,
    pub environment_bound: bool,
    /// Package names the export leaves out.
    pub excluded: Vec<String>,
    /// Whether the export publishes `overlays.default`.
    pub overlay: bool,
    /// How a derived check is named; `{package}` and `{check}` are the two halves.
    pub check_name: String,
    /// Slot to package set: the other sets a package may name.
    pub bindings: Vec<(String, NixExpr)>,
    pub dev_shells: bool,
    pub checks: bool,
}

/// The parts a flake declaration provides, already lowered.
pub struct Parts {
    pub description: Option<String>,
    pub inputs: Option<NixExpr>,
    pub outputs: NixExpr,
    /// The module set the outputs start from, named by its id in the bundle.
    pub entry: Option<String>,
    /// The module that hands the package table to the module set, by its id in the bundle.
    pub table: Option<String>,
    /// `env` declarations, in source order.
    pub environments: Vec<crate::environment::Environment>,
    /// `systems = [ … ]` as written, when the declaration states it.
    pub systems: Option<NixExpr>,
    /// The `export packages` declaration, when the file has one.
    pub export: Option<Export>,
    /// `export <slot> = …`: outputs the declaration adds, by slot.
    /// The slot, the entry a dotted target names (if any), and the value.
    pub slots: Vec<(String, Option<String>, NixExpr)>,
    /// The declaration's top-level `let` bindings, which its expressions call.
    pub bindings: Vec<(String, NixExpr)>,
    /// `export nixosConfigurations { … }`: one entry per configuration.
    pub configs: Vec<Config>,
    /// The host values themselves, by name: `{ system, configuration, checks }`, so the
    /// library can merge each host's checks into its own system without the export unwrapping
    /// them name by name.
    pub hosts: Vec<(String, NixExpr)>,
}

impl Parts {
    pub fn lower(&self) -> NixExpr {
        let mut bindings = Vec::new();
        if let Some(description) = &self.description {
            bindings.push(Bind::Named {
                name: "description".into(),
                value: NixExpr::string(description.clone()),
                docs: Vec::new(),
            });
        }
        // `inputs { … }` is the flake's input record, written where flake.nix holds one.
        if let Some(inputs) = &self.inputs {
            bindings.push(Bind::Named {
                name: "inputs".into(),
                value: inputs.clone(),
                docs: Vec::new(),
            });
        }
        // The package module is built first, because it is inserted into the module list the
        // outputs evaluate: only there is `repoOverlay` and `table` in scope for it.
        let package_module = self.export.as_ref().and_then(|export| {
            // The module is emitted for an export whose package set the compiler could read;
            // one it could not is a diagnostic, not a flake without a package table.
            let known = self
                .environments
                .iter()
                .any(|environment| environment.name == export.environment);
            known.then(|| {
                let mut parts = vec![
                    (
                        crate::environment::PACKAGES_ENV,
                        NixExpr::ident(crate::environment::PACKAGES_ENV),
                    ),
                    ("packages", NixExpr::ident("packages")),
                    (
                        nxl_core::reserved::REPO_OVERLAY,
                        NixExpr::ident(nxl_core::reserved::REPO_OVERLAY),
                    ),
                ];
                parts.extend(layer_parts(export));
                flake_lib_call("packageModule", parts)
            })
        });
        let linked = link_entry(
            &self.outputs,
            self.entry.as_deref(),
            self.table.as_deref(),
            package_module.as_ref(),
        );
        // `with_export` goes last because it opens the outermost `let`: the overlay, the
        // environments and `self` live there, and the declaration's own bindings — the
        // assembler in `lib/values.nxl` — read `self.repoOverlay` from it.
        let exported = self.with_slots(linked);
        let exported = match &self.export {
            Some(export) => self.with_export(exported, export),
            None => {
                // A declaration that exports only configurations has no export block to
                // carry its own `let`, and a host's `env = MainEnv` reads one of them. The
                // bindings go inside the `inputs` lambda: a set may read the inputs.
                let bindings = self.environment_bindings();
                if bindings.is_empty() {
                    exported
                } else {
                    wrap_in_outputs(exported, |body| NixExpr::Let {
                        bindings,
                        body: Box::new(body),
                    })
                }
            }
        };
        bindings.push(Bind::Named {
            name: "outputs".into(),
            value: exported,
            docs: Vec::new(),
        });
        // A module reference in the declaration was already lowered to the select the bundle
        // answers to, so only a `.nxl` a caller reads by path is left to compile.
        crate::rebase::compiled_paths(NixExpr::attrs(bindings))
    }
}

impl Parts {
    /// Adds the configurations the declaration names to the flake's outputs.
    ///
    /// A `host(…)` entry is `lib.nixosSystem` and a `home(…)` entry is
    /// `homeManagerConfiguration`; what differs between them is which arguments the framework
    /// binds (the dialect), where the package set comes from, and whether the extra arguments
    /// travel as `specialArgs` or `extraSpecialArgs`. All three are stated in the declaration.
    fn config_call(&self, config: &Config, inputs: &str) -> Option<NixExpr> {
        if let Some(value) = &config.value {
            return Some(value.clone());
        }
        // The framework's call and the arguments it takes are the library's: this only
        // says what the declaration named.
        let mut modules = config.modules.clone();
        if let Some(home_users) = &config.home_users {
            let home_users_lib = nxl_std::constructors().1;
            let mut target = NixExpr::select(
                NixExpr::ident(inputs),
                [Selector::Name(home_users_lib.input)],
            );
            for name in &home_users_lib.module {
                target = NixExpr::select(target, [Selector::Name(name.clone())]);
            }
            modules.push(target);
            let options = home_users
                .options
                .clone()
                .unwrap_or_else(|| NixExpr::attrs(Vec::new()));
            let imports_of = |modules: &[NixExpr]| {
                NixExpr::attrs(vec![Bind::Named {
                    name: "imports".into(),
                    value: NixExpr::list(modules.to_vec()),
                    docs: Vec::new(),
                }])
            };
            let named: Vec<Bind> = home_users
                .users
                .iter()
                .filter_map(|(key, modules)| {
                    let Key::Name(name) = key else {
                        return None;
                    };
                    Some(Bind::Named {
                        name: name.clone(),
                        value: imports_of(modules),
                        docs: Vec::new(),
                    })
                })
                .collect();
            let looped = match &home_users.loop_source {
                Some(source) => {
                    let imports = home_users
                        .users
                        .iter()
                        .find(|(key, _)| matches!(key, Key::Variable(_)))
                        .map(|(_, modules)| imports_of(modules))
                        .unwrap_or_else(|| NixExpr::attrs(Vec::new()));
                    NixExpr::attrs(vec![
                        Bind::Named {
                            name: "source".into(),
                            value: source.clone(),
                            docs: Vec::new(),
                        },
                        Bind::Named {
                            name: "binding".into(),
                            value: NixExpr::string(
                                home_users.loop_binding.clone().unwrap_or_default(),
                            ),
                            docs: Vec::new(),
                        },
                        Bind::Named {
                            name: "imports".into(),
                            value: imports,
                            docs: Vec::new(),
                        },
                    ])
                }
                None => NixExpr::Null,
            };
            modules.push(NixExpr::attrs(vec![Bind::Named {
                name: nxl_std::constructors().1.settings,
                value: flake_lib_call(
                    "homeUsers",
                    vec![
                        ("options", options),
                        ("users", NixExpr::attrs(named)),
                        ("loop", looped),
                    ],
                ),
                docs: Vec::new(),
            }]));
        }
        // A `for` contributes a list of its own, so the pieces are joined with `++` rather
        // than all written into one literal.
        let list = NixExpr::list(
            modules
                .iter()
                .filter(|piece| piece_is_list(piece))
                .cloned()
                .collect(),
        );
        let mapped: Vec<&NixExpr> = modules
            .iter()
            .filter(|piece| !piece_is_list(piece))
            .collect();
        let modules = mapped.into_iter().fold(list, |acc, piece| {
            NixExpr::op(Op::Concat, acc, piece.clone())
        });
        if let Some(row) = nxl_std::constructor(&config.constructor) {
            let environment = config.environment.clone();
            return Some(flake_lib_call(
                "configuration",
                vec![
                    ("row", row_expr(&row)),
                    ("inputs", NixExpr::ident(inputs)),
                    ("system", NixExpr::string(config.system.clone())),
                    ("environment", environment.unwrap_or(NixExpr::Null)),
                    (
                        "special",
                        match &config.special_args {
                            Some(args) => args.clone(),
                            None => NixExpr::attrs(Vec::new()),
                        },
                    ),
                    ("overlays", NixExpr::list(config.overlays.clone())),
                    ("modules", modules),
                ],
            ));
        }
        Some(unknown_constructor(&config.constructor))
    }

    /// The slots the declaration adds, by name: a configuration export's entries first, then
    /// the named exports, with a slot the two share joined rather than written twice.
    fn slot_entries(&self, inputs: &str) -> Vec<Bind> {
        let mut fields: Vec<Bind> = Vec::new();
        let add = |slot: String, entries: NixExpr, fields: &mut Vec<Bind>| match fields
            .iter_mut()
            .find(|field| matches!(field, Bind::Named { name, .. } if *name == slot))
        {
            Some(Bind::Named { value, .. }) => {
                *value = NixExpr::op(Op::Update, value.clone(), entries);
            }
            _ => fields.push(Bind::Named {
                name: slot,
                value: entries,
                docs: Vec::new(),
            }),
        };
        for config in &self.configs {
            let Some(call) = self.config_call(config, inputs) else {
                continue;
            };
            // A host value is a record: what the slot hands out is its configuration.
            let value = NixExpr::select(call, [Selector::Name("configuration".into())]);
            add(
                config.slot.clone(),
                NixExpr::attrs(vec![Bind::Named {
                    name: config.name.clone(),
                    value,
                    docs: Vec::new(),
                }]),
                &mut fields,
            );
        }
        for (slot, name, value) in &self.slots {
            // `export overlays.default = …` writes one entry of the slot, so the value
            // reaches it as a record of that one name.
            let entries = match name {
                Some(name) => NixExpr::attrs(vec![Bind::Named {
                    name: name.clone(),
                    value: value.clone(),
                    docs: Vec::new(),
                }]),
                None => crate::rebase::compiled(value.clone()),
            };
            add(slot.clone(), entries, &mut fields);
        }
        fields
    }

    /// Adds the slots to the outputs the module set hands out.
    ///
    /// The merge itself is the library's; what is built here are the entries.
    /// Adds the slots to the outputs the module set hands out.
    ///
    /// The merge itself is the library's; what is built here are the entries.
    fn with_slots(&self, outputs: NixExpr) -> NixExpr {
        if self.configs.is_empty() && self.slots.is_empty() {
            return outputs;
        }
        // The slots are attributes of the outputs *value*, so the merge happens inside the
        // `inputs` lambda the declaration wrote rather than on the lambda itself.
        let (param, body) = match outputs {
            NixExpr::Lambda { param, body } => (Some(param), *body),
            other => (None, other),
        };
        let inputs = match &param {
            Some(Param::Name(name)) => name.clone(),
            _ => "inputs".to_string(),
        };
        let merged = flake_lib_call_from(
            bundle_library(),
            "exported",
            vec![
                ("outputs", body),
                (
                    "systems",
                    self.systems
                        .clone()
                        .unwrap_or_else(|| NixExpr::list(Vec::new())),
                ),
                ("slots", NixExpr::attrs(self.slot_entries(&inputs))),
                (
                    "hosts",
                    NixExpr::attrs(
                        self.hosts
                            .iter()
                            .map(|(name, value)| Bind::Named {
                                name: name.clone(),
                                value: value.clone(),
                                docs: Vec::new(),
                            })
                            .collect(),
                    ),
                ),
            ],
        );
        match param {
            Some(param) => NixExpr::Lambda {
                param,
                body: Box::new(merged),
            },
            None => merged,
        }
    }

    /// The declaration's own top-level `let` bindings: the assemblers its exports call and
    /// the package sets it names.
    fn environment_bindings(&self) -> Vec<Bind> {
        self.bindings
            .iter()
            .map(|(name, value)| Bind::Named {
                name: name.clone(),
                value: value.clone(),
                docs: Vec::new(),
            })
            .collect()
    }

    /// Adds what the export produces to the outputs the module set hands out.
    ///
    /// Everything the overlay needs is a binding inside the `outputs` lambda: the environment
    /// for the system, the same environment with the chain cut at the anchor (`prev`), the
    /// bound environments, and the package table the compiler wrote. The outputs the module
    /// set produced are merged rather than replaced, so `export` adds slots and takes none
    /// away.
    fn with_export(&self, outputs: NixExpr, export: &Export) -> NixExpr {
        let Some(environment) = self
            .environments
            .iter()
            .find(|environment| environment.name == export.environment)
        else {
            return outputs;
        };
        let (param, body) = match &outputs {
            NixExpr::Lambda { param, body } => (param.clone(), (**body).clone()),
            other => {
                let _ = other;
                return outputs;
            }
        };
        // The body is only read when the outputs are the lambda this pass rewrites.
        if !matches!(param, Param::Name(_)) {
            return outputs;
        }
        let systems = self
            .systems
            .clone()
            .unwrap_or_else(|| NixExpr::list(Vec::new()));
        // The declaration's own `let`s first: the set the packages are built in is one of
        // them when it is named, and everything else here reads them.
        let mut bindings = self.environment_bindings();
        // The parts an export hands out are the library's, so the generated `let` binds it
        // before the set that reads it.
        bindings.push(Bind::Named {
            name: FLAKE_LIB.into(),
            value: bundle_library(),
            docs: Vec::new(),
        });
        // The set the packages are built in, under the one name the generated code reads.
        // A named set is the declaration's own binding, not a second copy of it.
        bindings.push(Bind::Named {
            name: crate::environment::PACKAGES_ENV.into(),
            value: if export.environment_bound {
                NixExpr::ident(&export.environment)
            } else {
                environment_call(environment, environment.chain())
            },
            docs: Vec::new(),
        });
        // `prev` is the same set with the chain cut at the anchor: the layer the repository's
        // own packages build on.
        bindings.push(Bind::Named {
            name: crate::environment::PACKAGES_PREV.into(),
            value: environment_call(environment, environment.below_anchor()),
            docs: Vec::new(),
        });
        bindings.push(Bind::Named {
            name: "systems".into(),
            value: systems.clone(),
            docs: Vec::new(),
        });
        bindings.push(Bind::Named {
            name: "table".into(),
            value: NixExpr::select(
                NixExpr::ident(MODULES),
                [Selector::Quoted(
                    nxl_core::protocol::BundleTableSpec::ATTR_KEY.into(),
                )],
            ),
            docs: Vec::new(),
        });
        // The layer is the library's, built from the parts it is handed: the table, the two
        // environments, and the slots the declaration binds. Nothing here reads a library
        // from the declaration, so `export packages` states no `lib`.
        bindings.push(Bind::Named {
            name: nxl_core::reserved::REPO_ALL.into(),
            value: flake_lib_call("all", {
                let mut parts = Vec::new();
                parts.extend(layer_parts(export));
                parts
            }),
            docs: Vec::new(),
        });
        bindings.push(Bind::Named {
            name: nxl_core::reserved::REPO_OVERLAY.into(),
            value: flake_lib_call("overlay", {
                let mut parts = vec![(
                    "excluded",
                    NixExpr::list(
                        export
                            .excluded
                            .iter()
                            .map(|name| NixExpr::string(name.clone()))
                            .collect(),
                    ),
                )];
                parts.extend(layer_parts(export));
                parts.push((
                    nxl_core::reserved::REPO_ALL,
                    NixExpr::ident(nxl_core::reserved::REPO_ALL),
                ));
                parts
            }),
            docs: Vec::new(),
        });
        // A declaration names the anchor `self.repoOverlay`; the target language has no
        // `self` here, so the one name a declaration may use is bound to what it means.
        bindings.push(Bind::Named {
            name: nxl_core::reserved::SELF.into(),
            value: NixExpr::attrs(vec![Bind::Named {
                name: nxl_core::reserved::REPO_OVERLAY.into(),
                value: NixExpr::ident(nxl_core::reserved::REPO_OVERLAY),
                docs: Vec::new(),
            }]),
            docs: Vec::new(),
        });
        let mut produced = Vec::new();
        // What the module set produced, under a name of its own: the exported checks sit
        // beside the ones it already contributes, because `quick` names both kinds.
        bindings.push(Bind::Named {
            name: nxl_std::export_slots().modules,
            value: body.clone(),
            docs: Vec::new(),
        });
        // Bound as well as exported: `checks` and the package module read it, and a field of
        // the merged record is not in scope for those.
        bindings.push(Bind::Named {
            name: "packages".into(),
            value: flake_lib_call("packages", {
                let mut parts = vec![
                    ("systems", NixExpr::ident("systems")),
                    ("moduleOutputs", NixExpr::ident("moduleOutputs")),
                    (
                        "excluded",
                        NixExpr::list(
                            export
                                .excluded
                                .iter()
                                .map(|name| NixExpr::string(name.clone()))
                                .collect(),
                        ),
                    ),
                ];
                parts.extend(layer_parts(export));
                parts.push((
                    nxl_core::reserved::REPO_ALL,
                    NixExpr::ident(nxl_core::reserved::REPO_ALL),
                ));
                parts
            }),
            docs: Vec::new(),
        });
        produced.push(Bind::Named {
            name: "packages".into(),
            value: NixExpr::ident("packages"),
            docs: Vec::new(),
        });
        if export.dev_shells {
            produced.push(Bind::Named {
                name: "devShells".into(),
                value: flake_lib_call(
                    "devShells",
                    vec![
                        ("systems", NixExpr::ident("systems")),
                        ("moduleOutputs", NixExpr::ident("moduleOutputs")),
                        (
                            crate::environment::PACKAGES_ENV,
                            NixExpr::ident(crate::environment::PACKAGES_ENV),
                        ),
                        ("packages", NixExpr::ident("packages")),
                    ],
                ),
                docs: Vec::new(),
            });
        }
        if export.checks {
            produced.push(Bind::Named {
                name: "checks".into(),
                value: flake_lib_call(
                    "checks",
                    vec![
                        ("systems", NixExpr::ident("systems")),
                        ("moduleOutputs", NixExpr::ident("moduleOutputs")),
                        ("packages", NixExpr::ident("packages")),
                        ("checkPattern", NixExpr::string(export.check_name.clone())),
                    ],
                ),
                docs: Vec::new(),
            });
        }
        // `overlay = false` keeps the repository's overlay out of the flake.
        if export.overlay {
            produced.push(Bind::Named {
                name: "overlays".into(),
                value: NixExpr::attrs(vec![Bind::Named {
                    name: "default".into(),
                    value: NixExpr::ident("repoOverlay"),
                    docs: Vec::new(),
                }]),
                docs: Vec::new(),
            });
        }
        let merged = NixExpr::op(Op::Update, body, NixExpr::attrs(produced));
        let body = NixExpr::Let {
            bindings,
            body: Box::new(merged),
        };
        NixExpr::Lambda {
            param,
            body: Box::new(body),
        }
    }
}

/// The mistake a constructor the library does not state would be, written where the value
/// goes: the elaborator reports the name (`E0506`), so a lowering only holds this for a
/// declaration the compiler never lowered.
fn unknown_constructor(name: &str) -> NixExpr {
    NixExpr::apply(
        NixExpr::ident("throw"),
        vec![NixExpr::string(format!(
            "nxl: `{name}` is not a constructor `@std/flake` states"
        ))],
    )
}

/// A wrapper for the outputs *body*: the declaration's own bindings sit inside the `inputs`
/// lambda, because a set it names may read the inputs.
fn wrap_in_outputs(outputs: NixExpr, wrap: impl FnOnce(NixExpr) -> NixExpr) -> NixExpr {
    match outputs {
        NixExpr::Lambda { param, body } => NixExpr::Lambda {
            param,
            body: Box::new(wrap(*body)),
        },
        other => wrap(other),
    }
}

/// The bundle entry the library is read through, and the name the generated `let` binds it to.
const STD_FLAKE: &str = "@std/flake";
const FLAKE_LIB: &str = "flakeLib";

/// One part of an export, taken from the library: `flakeLib.devShells { … }`.
fn flake_lib_call(member: &str, arguments: Vec<(&str, NixExpr)>) -> NixExpr {
    flake_lib_call_from(NixExpr::ident(FLAKE_LIB), member, arguments)
}

/// The library as a file at the repository root reads it: the bundle's own entry.
fn bundle_library() -> NixExpr {
    NixExpr::select(
        NixExpr::ident(MODULES),
        [Selector::Quoted(STD_FLAKE.into())],
    )
}

/// The constructor's row as the record the library reads: what the declaration wrote, as data.
fn row_expr(row: &nxl_std::Constructor) -> NixExpr {
    NixExpr::attrs(vec![
        field("input", NixExpr::string(row.input.clone())),
        field("system", NixExpr::string(row.system.clone())),
        field("package_set", NixExpr::string(row.package_set.clone())),
        field("args", NixExpr::string(row.args.clone())),
        field("overlays", NixExpr::string(row.overlays.clone())),
    ])
}

/// The same, with the expression the library is read from given by the caller: a file written
/// into a bundle reads it as its own entry, and the flake's `outputs` reads a name its `let`
/// binds.
fn flake_lib_call_from(base: NixExpr, member: &str, arguments: Vec<(&str, NixExpr)>) -> NixExpr {
    // The arguments are a record, and a name written twice is one attribute written twice,
    // which the target language refuses: the last one wins, so a caller may state a value and
    // let the shared parts restate it.
    let mut fields: Vec<(String, NixExpr)> = Vec::new();
    for (name, value) in arguments {
        match fields.iter_mut().find(|(written, _)| written == name) {
            Some((_, existing)) => *existing = value,
            None => fields.push((name.to_string(), value)),
        }
    }
    NixExpr::apply(
        NixExpr::select(base, [Selector::Name(member.into())]),
        vec![NixExpr::attrs(
            fields
                .into_iter()
                .map(|(name, value)| Bind::Named {
                    name,
                    value,
                    docs: Vec::new(),
                })
                .collect(),
        )],
    )
}

/// The library as the file being written reads it: the bundle's own entry when the file is
/// one module of a bundle, and the source a standalone file would need.
fn library_base(lowering: &crate::lower::Lowering) -> NixExpr {
    match lowering.link() {
        crate::lower::LinkMode::Bundled { base } => {
            NixExpr::select(base.clone(), [Selector::Quoted(STD_FLAKE.into())])
        }
        // A file written beside its source has no bundle entry to read: the library lives in
        // the bundle, which is not this file's to name. The placeholder parses and says so,
        // rather than writing `@std/flake` as a path the target language cannot read.
        crate::lower::LinkMode::Standalone => NixExpr::select(
            NixExpr::apply(
                NixExpr::ident("throw"),
                vec![NixExpr::string(
                    "nxl: `@std/flake` is the library the generated flake carries; a file written beside its source cannot name it",
                )],
            ),
            [Selector::Quoted(STD_FLAKE.into())],
        ),
    }
}

/// An `env` as the library builds it: its base, its options and the chain it named.
fn environment_call(
    environment: &crate::environment::Environment,
    overlays: Vec<NixExpr>,
) -> NixExpr {
    flake_lib_call(
        "environment",
        vec![
            ("base", environment.base.clone()),
            (
                "config",
                environment.config.clone().unwrap_or(NixExpr::Null),
            ),
            ("overlays", NixExpr::list(overlays)),
        ],
    )
}

/// The sets an export's layer reads: the table, the layer below, and the sets the
/// declaration bound.
fn layer_parts(export: &Export) -> Vec<(&'static str, NixExpr)> {
    vec![
        ("table", NixExpr::ident("table")),
        (
            crate::environment::PACKAGES_ENV,
            NixExpr::ident(crate::environment::PACKAGES_ENV),
        ),
        (
            crate::environment::PACKAGES_PREV,
            NixExpr::ident(crate::environment::PACKAGES_PREV),
        ),
        (
            "bindings",
            NixExpr::attrs(
                export
                    .bindings
                    .iter()
                    .map(|(slot, value)| Bind::Named {
                        name: slot.clone(),
                        value: value.clone(),
                        docs: Vec::new(),
                    })
                    .collect(),
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_set_the_lowering_wrote_is_left_as_it_is() {
        // The lowering turns `modules = [ ./modules ]` into the select the flake's modules
        // answer to, so the assembly writes it as it stands.
        let module_set = NixExpr::select(
            NixExpr::ident(MODULES),
            [Selector::Quoted("modules/default".into())],
        );
        let outputs = NixExpr::Lambda {
            param: Param::Name("inputs".into()),
            body: Box::new(NixExpr::attrs(vec![Bind::Named {
                name: "modules".into(),
                value: NixExpr::list(vec![module_set]),
                docs: Vec::new(),
            }])),
        };
        let parts = Parts {
            description: None,
            inputs: None,
            hosts: Vec::new(),
            outputs,
            entry: Some("modules/default".into()),
            slots: Vec::new(),
            bindings: Vec::new(),
            configs: Vec::new(),
            table: None,
            environments: vec![package_set(crate::environment::PACKAGES_ENV)],
            systems: None,
            export: Some(Export {
                environment: crate::environment::PACKAGES_ENV.into(),
                environment_bound: true,
                excluded: Vec::new(),
                overlay: false,
                check_name: nxl_std::check_name(),
                bindings: Vec::new(),
                dev_shells: false,
                checks: false,
            }),
        };
        let printed = nxl_nix::printer::print(&parts.lower());
        // The package module is put in front of the set, and the set itself is the select.
        assert!(printed.contains("\"modules/default\""), "{printed}");
        // The module itself is the library's, and it is inserted beside the select.
        assert!(printed.contains("flakeLib.packageModule"), "{printed}");
        assert!(!printed.contains("./modules"), "{printed}");
    }

    fn package_set(name: &str) -> crate::environment::Environment {
        crate::environment::Environment {
            name: name.into(),
            base: NixExpr::select(NixExpr::ident("inputs"), [Selector::Name("nixpkgs".into())]),
            config: None,
            overlays: vec![NixExpr::Raw("self.repoOverlay".into())],
        }
    }

    fn outputs_with_table() -> NixExpr {
        NixExpr::Lambda {
            param: Param::Name("inputs".into()),
            body: Box::new(NixExpr::attrs(Vec::new())),
        }
    }

    #[test]
    fn a_package_set_a_let_names_is_read_rather_than_built_again() {
        let parts = Parts {
            description: None,
            inputs: None,
            hosts: Vec::new(),
            outputs: outputs_with_table(),
            entry: None,
            slots: Vec::new(),
            bindings: vec![("MainEnv".to_string(), NixExpr::ident("MainEnvFunction"))],
            configs: Vec::new(),
            table: None,
            environments: vec![package_set("MainEnv")],
            systems: Some(NixExpr::list(vec![NixExpr::string("x86_64-linux")])),
            export: Some(Export {
                environment: "MainEnv".into(),
                environment_bound: true,
                excluded: Vec::new(),
                overlay: true,
                check_name: nxl_std::check_name(),
                bindings: vec![("Unstable".to_string(), NixExpr::ident("UnstableEnv"))],
                dev_shells: true,
                checks: true,
            }),
        };
        let printed = nxl_nix::printer::print(&parts.lower());
        // The declaration's binding is the set; the export only names it.
        assert!(printed.contains("packagesEnv = MainEnv;"), "{printed}");
        // `prev` is cut at the anchor, so it is the same set with a shorter chain.
        assert!(printed.contains("packagesEnvPrev ="), "{printed}");
        assert!(!printed.contains("packagesEnvPrev = MainEnv"), "{printed}");
        // What the layer and the packages do with those sets is the library's, so what the
        // fixture can see is that the sets travel to it.
        assert!(printed.contains("flakeLib.all"), "{printed}");
        assert!(printed.contains("Unstable = UnstableEnv;"), "{printed}");
        assert!(printed.contains("flakeLib.packages"), "{printed}");
        // The declaration's own `let` is in the same `let`, so it is not duplicated.
        assert_eq!(printed.matches("MainEnv = ").count(), 1, "{printed}");
    }

    #[test]
    fn a_package_set_written_in_the_export_is_bound_there() {
        let parts = Parts {
            description: None,
            inputs: None,
            hosts: Vec::new(),
            outputs: outputs_with_table(),
            entry: None,
            slots: Vec::new(),
            bindings: Vec::new(),
            configs: Vec::new(),
            table: None,
            environments: vec![package_set(crate::environment::PACKAGES_ENV)],
            systems: Some(NixExpr::list(vec![NixExpr::string("x86_64-linux")])),
            export: Some(Export {
                environment: crate::environment::PACKAGES_ENV.into(),
                environment_bound: false,
                excluded: Vec::new(),
                overlay: false,
                check_name: nxl_std::check_name(),
                bindings: Vec::new(),
                dev_shells: false,
                checks: false,
            }),
        };
        let printed = nxl_nix::printer::print(&parts.lower());
        // Nothing else holds the set, so the export asks the library for the function.
        assert!(printed.contains("packagesEnv ="), "{printed}");
        assert!(printed.contains("flakeLib.environment"), "{printed}");
    }
}
