//! The configuration tree, and the expressions inside it, as Nix expressions.
//!
//! A tree becomes the attribute set a module writes, with `mkIf` for a guard and `mkMerge`
//! when guards cannot be flattened; an expression becomes the target language's own shape,
//! which is where `//`, `++` and `if … then … else` are chosen once.

use std::collections::BTreeMap;

use nxl_core::Type;
use nxl_core::unit::{Path, Priority, Segment};
use nxl_elab::core::{Binary, ExprKind, ParamShape, Part, Step, TypedExpr, Unary};
use nxl_nix::{Bind, NixExpr, Op, Param, Selector, StrPart};

use super::module::{
    SegmentKey, arm_bindings, is_simple, modulo, operator, pattern_param, read_path, record_param,
    selector_of,
};
use super::types::{contract, peel};
use super::{LinkMode, Lowering};
use crate::Tree;

impl Lowering<'_> {
    /// The configuration tree as an attribute set, with a guard written as `mkIf`.
    ///
    /// The module's own `let`s are written by the caller, around the whole module, so the tree
    /// it hands in does not carry any here.
    pub(super) fn configuration(&self, tree: &Tree) -> NixExpr {
        self.configuration_with(tree, false)
    }

    /// The same, with the tree's bindings written where they stand: the branch of a guard is
    /// lowered on its own, so its `let`s have no outer binding block to land in and reading
    /// one of them would name a variable the output never declares.
    fn configuration_with(&self, tree: &Tree, own_lets: bool) -> NixExpr {
        let merged = self.tree_body(tree);
        if !own_lets || tree.lets.is_empty() {
            return merged;
        }
        let bindings = tree
            .lets
            .iter()
            .filter_map(|(names, value)| {
                names.first().map(|name| Bind::Named {
                    name: name.clone(),
                    value: self.expression(value),
                    docs: Vec::new(),
                })
            })
            .collect();
        NixExpr::Let {
            bindings,
            body: Box::new(merged),
        }
    }

    fn tree_body(&self, tree: &Tree) -> NixExpr {
        let mut bindings = self.cells_of(&tree.cells, &tree.dynamic);
        // More than one guard, or a guard next to plain cells, needs `mkMerge`: `mkIf` alone
        // cannot say "these cells, and also those under a condition".
        if !tree.guards.is_empty() {
            let mut parts = Vec::new();
            if !bindings.is_empty() {
                parts.push(NixExpr::attrs(std::mem::take(&mut bindings)));
            }
            for guard in tree.guards.values() {
                let condition = self.expression(&guard.condition);
                parts.push(NixExpr::apply(
                    NixExpr::ident("lib.mkIf"),
                    vec![condition, self.configuration_with(&guard.tree, true)],
                ));
            }
            let merged = if parts.len() == 1 {
                parts.remove(0)
            } else {
                NixExpr::apply(NixExpr::ident("lib.mkMerge"), vec![NixExpr::list(parts)])
            };
            return merged;
        }
        NixExpr::attrs(bindings)
    }

    /// Turns the cells of one level into bindings, grouping the rest of each path under its first
    /// segment.
    fn cells_of(
        &self,
        cells: &BTreeMap<Path, crate::TreeCell>,
        dynamic: &BTreeMap<String, TypedExpr>,
    ) -> Vec<Bind> {
        let mut groups: BTreeMap<SegmentKey, Vec<(Vec<Segment>, &crate::TreeCell)>> =
            BTreeMap::new();
        for (path, cell) in cells {
            let mut segments = path.0.clone();
            if segments.is_empty() {
                continue;
            }
            let head = segments.remove(0);
            groups
                .entry(SegmentKey(head))
                .or_default()
                .push((segments, cell));
        }
        let mut bindings = Vec::new();
        for (key, entries) in groups {
            let value = match entries.as_slice() {
                [(rest, cell)] if rest.is_empty() => self.priority(cell.priority, &cell.value.expr),
                _ => {
                    let mut nested = BTreeMap::new();
                    for (rest, cell) in &entries {
                        // A record written at this level (`emit home = { … }`) and a path below
                        // it (`emit home.file.…`) name the same set, so the record's fields join
                        // the nested ones instead of replacing them.
                        if rest.is_empty() {
                            if let nxl_elab::core::ExprKind::Record(fields) = &cell.value.expr.kind
                            {
                                for field in fields {
                                    if field.dynamic_name.is_some() {
                                        continue;
                                    }
                                    nested.insert(
                                        Path::new(vec![nxl_core::unit::Segment::Name(
                                            field.name.clone(),
                                        )]),
                                        crate::TreeCell {
                                            priority: cell.priority,
                                            value: crate::Value {
                                                append: false,
                                                expr: field.value.clone(),
                                            },
                                            origin: cell.origin.clone(),
                                        },
                                    );
                                }
                                continue;
                            }
                        }
                        nested.insert(Path::new(rest.clone()), (*cell).clone());
                    }
                    NixExpr::attrs(self.cells_of(&nested, dynamic))
                }
            };
            bindings.push(match &key.0 {
                Segment::Name(name) => Bind::Named {
                    name: name.clone(),
                    value,
                    docs: Vec::new(),
                },
                Segment::Dynamic(label) => Bind::NamedDynamic {
                    // A computed key is the expression the path segment stands for: a string
                    // like `"credential.http://${host}"` is written as itself, because the
                    // target language accepts a string attribute name.
                    name: dynamic
                        .get(label)
                        .map(|value| self.expression(value))
                        .unwrap_or_else(|| NixExpr::ident(label.clone())),
                    value,
                },
            });
        }
        bindings
    }

    /// `mkDefault` and `mkForce` are written where the value lands, which is how a priority
    /// reaches the target language.
    fn priority(&self, priority: Priority, value: &TypedExpr) -> NixExpr {
        let lowered = self.expression(value);
        match priority {
            Priority::Normal => lowered,
            Priority::Default => NixExpr::apply(NixExpr::ident("lib.mkDefault"), vec![lowered]),
            Priority::Force => NixExpr::apply(NixExpr::ident("lib.mkForce"), vec![lowered]),
        }
    }

    /// A typed expression as a Nix expression.
    pub fn expression(&self, expr: &TypedExpr) -> NixExpr {
        if let Some(rules) = self.rules
            && let Some(lowered) = rules.node(expr, self)
        {
            return lowered;
        }
        match &expr.kind {
            ExprKind::Int(value) => NixExpr::Int(*value),
            ExprKind::Float(value) => NixExpr::Float(*value),
            ExprKind::Bool(value) => NixExpr::Bool(*value),
            ExprKind::Null => NixExpr::Null,
            ExprKind::Str(parts) => {
                NixExpr::Str(parts.iter().map(|part| self.str_part(part)).collect())
            }
            ExprKind::Path(raw) => {
                // A path may interpolate, and the target language keeps it a path: `./a/${x}` is
                // a path expression, so it is written as one rather than becoming a string. The
                // literal is resolved here, against the file this lowering writes into.
                NixExpr::Path(crate::rebase::resolve(raw, &self.target))
            }
            // A module the tree holds: a file of its own reads the `.nix` beside it, and a
            // bundle keeps it under its id.
            ExprKind::ImportModule {
                target,
                target_file,
            } => self.module_reference(target, target_file),
            ExprKind::ImportNix { path } => {
                NixExpr::Path(crate::rebase::resolve(path, &self.target))
            }
            // `self` may name a value bound by the caller: a host's `checks` read `self` as
            // the configuration that host builds.
            ExprKind::Ambient(name) | ExprKind::Local { name, .. }
                if self.self_as.is_some() && name == nxl_core::reserved::SELF =>
            {
                NixExpr::ident(self.self_as.clone().expect("checked"))
            }
            ExprKind::Local { id, name } => NixExpr::ident(self.local_name(*id, name)),
            // An option's `apply` receives the value it checks as `self`, so a read of that
            // option inside the condition is `self` wherever it stands: a call argument, a
            // string part or a branch does not change what the name means.
            ExprKind::Option(path) if self.reads_the_option_under_check(path) => {
                NixExpr::ident("self")
            }
            ExprKind::Option(path) => {
                // `cfg` is bound to this module's place in the configuration tree, so the option
                // is read from it by its path inside the module. An empty path is that place.
                if path.is_empty() {
                    NixExpr::ident("cfg")
                } else {
                    NixExpr::select(NixExpr::ident("cfg"), path.split('.').map(selector_of))
                }
            }
            ExprKind::Ambient(name) => NixExpr::ident(name.clone()),
            // A package written as a value where no package body encloses it — a `let` in a
            // module — reads the names its own body states, and the arguments it collected
            // are the globals the enclosing file already asks for.
            ExprKind::Package(package) => {
                crate::package::Package {
                    package,
                    source: self.source.display().to_string(),
                    target: self.target.clone(),
                    link: self.link.clone(),
                    version: None,
                    answers: None,
                    generics: Vec::new(),
                    form: crate::package::Form::Value,
                }
                .lower_value()
                .0
            }
            // A configuration constructor is the framework's call: the value of `host(…) { … }`
            // is the call itself, so a function may return it and an export may place it.
            ExprKind::Host(host) => crate::flake::host_value(host, expr, self),
            // `env { … }` is a function of the system: a host applies it to its own.
            ExprKind::Env(env) => {
                let mut fields = Vec::new();
                if let Some(config) = &env.config {
                    fields.push(nxl_nix::Bind::Named {
                        name: "config".into(),
                        value: self.expression(config),
                        docs: Vec::new(),
                    });
                }
                // `overlays = [ … ]` holds the chain; a nested list is spliced rather than passed
                // as one entry. A chain written as a single name — `overlays = overlays` — is the
                // list itself, so it is not wrapped in another.
                let mut chain = Vec::new();
                let mut named_chain = None;
                for overlay in &env.overlays {
                    match self.expression(overlay) {
                        NixExpr::List(items) => chain.extend(items),
                        other => match named_chain {
                            None => named_chain = Some(other),
                            Some(first) => {
                                chain.push(first);
                                named_chain = Some(other);
                            }
                        },
                    }
                }
                let value = match named_chain {
                    Some(chain_value) if chain.is_empty() => chain_value,
                    Some(chain_value) => {
                        chain.push(chain_value);
                        NixExpr::list(chain)
                    }
                    None => NixExpr::list(chain),
                };
                fields.push(nxl_nix::Bind::Named {
                    name: "overlays".into(),
                    value,
                    docs: Vec::new(),
                });
                NixExpr::Lambda {
                    param: nxl_nix::Param::Name("system".into()),
                    body: Box::new(NixExpr::apply(
                        NixExpr::apply(NixExpr::ident("import"), vec![self.expression(&env.base)]),
                        vec![NixExpr::attrs(
                            std::iter::once(nxl_nix::Bind::Named {
                                name: "system".into(),
                                value: NixExpr::ident("system"),
                                docs: Vec::new(),
                            })
                            .chain(fields)
                            .collect(),
                        )],
                    )),
                }
            }
            ExprKind::FromScope { scope, name } => NixExpr::Select {
                base: Box::new(self.expression(scope)),
                path: vec![Selector::Name(name.clone())],
                fallback: None,
            },
            ExprKind::Record(fields) => NixExpr::attrs(
                fields
                    .iter()
                    .map(|field| {
                        if let Some(dynamic) = &field.dynamic_name {
                            return Bind::NamedDynamic {
                                name: self.expression(dynamic),
                                value: self.expression(&field.value),
                            };
                        }
                        if field.punned && is_simple(&field.name) {
                            Bind::Inherit {
                                from: None,
                                names: vec![field.name.clone()],
                            }
                        } else if nxl_nix::is_identifier(&field.name) {
                            Bind::Named {
                                name: field.name.clone(),
                                value: self.expression(&field.value),
                                docs: Vec::new(),
                            }
                        } else {
                            Bind::NamedQuoted {
                                name: field.name.clone(),
                                value: self.expression(&field.value),
                            }
                        }
                    })
                    .collect(),
            ),
            ExprKind::List(items) => {
                NixExpr::list(items.iter().map(|value| self.expression(value)).collect())
            }
            ExprKind::Lambda { params, body } => {
                let mut body = self.expression(body);
                // Parameters are curried, so `(a, b) => …` is `a: b: …`. A pattern the target
                // language has a shape for — a record, or a list whose names bind by position —
                // is written as that pattern; a nested or renamed field has no shape there, so
                // the parameter is bound once and each name reads its own path out of it.
                for param in params.iter().rev() {
                    body = self.parameter_lambda(param, body);
                }
                body
            }
            ExprKind::Call { callee, arguments } => {
                // `import ./x.nxl` only takes a path, and a bundle holds the module itself, so
                // the call is the select its argument stands for.
                // `import` is a builtin name, so it reads as a local binding either way.
                if let LinkMode::Bundled { .. } = self.link
                    && matches!(&callee.kind, ExprKind::Ambient(name) | ExprKind::Local { name, .. } if name == "import")
                    && let [only] = arguments.as_slice()
                    && let ExprKind::ImportModule {
                        target,
                        target_file,
                    } = &only.kind
                {
                    return self.module_reference(target, target_file);
                }
                // A file written beside its source has no bundle entry to select, and
                // `@std/x` is not a path the target language reads, so the value the library
                // file writes stands where the import does.
                if let LinkMode::Standalone = self.link
                    && matches!(&callee.kind, ExprKind::Ambient(name) | ExprKind::Local { name, .. } if name == "import")
                    && let [only] = arguments.as_slice()
                    && let ExprKind::ImportModule { target, .. } = &only.kind
                    && let Some(value) = self
                        .library
                        .as_ref()
                        .and_then(|library| library.value(&target.0))
                {
                    return value;
                }
                NixExpr::apply(
                    self.expression(callee),
                    arguments
                        .iter()
                        .map(|value| self.expression(value))
                        .collect(),
                )
            }
            // `lib.pipe` applies each step to what the one before it produced. A pipe with no
            // step never reaches here — elaboration hands the value itself on — and the
            // target language's own call is written for the one that does.
            ExprKind::Pipe { init, steps } if steps.is_empty() => self.expression(init),
            ExprKind::Pipe { init, steps } => NixExpr::apply(
                NixExpr::ident("lib.pipe"),
                vec![
                    self.expression(init),
                    NixExpr::list(steps.iter().map(|step| self.expression(step)).collect()),
                ],
            ),
            ExprKind::Field {
                base,
                name,
                dynamic,
            } => NixExpr::Select {
                base: Box::new(self.expression(base)),
                path: vec![match dynamic {
                    Some(expr) => Selector::Dynamic(Box::new(self.expression(expr))),
                    None if nxl_nix::is_identifier(name) => Selector::Name(name.clone()),
                    None => Selector::Quoted(name.clone()),
                }],
                fallback: None,
            },
            // `xs[0]` is `builtins.elemAt xs 0`: a list indexed by a number, not a call.
            // A map is an attribute set in the target language, so an entry is selected by
            // its key instead.
            ExprKind::Index { base, index } => match base.ty.unstage_ref() {
                Type::Map { .. } => NixExpr::Select {
                    base: Box::new(self.expression(base)),
                    path: vec![Selector::Dynamic(Box::new(self.expression(index)))],
                    fallback: None,
                },
                _ => NixExpr::apply(
                    NixExpr::select(
                        NixExpr::ident("builtins"),
                        [Selector::Name("elemAt".into())],
                    ),
                    vec![self.expression(base), self.expression(index)],
                ),
            },
            ExprKind::Binary { op, left, right } => match op {
                // `|>` and `..` became calls during elaboration, so they never reach here.
                Binary::Pipe => NixExpr::ident("<pipe>"),
                Binary::Range => NixExpr::ident("<range>"),
                Binary::Mod => modulo(self.expression(left), self.expression(right)),
                Binary::HasAttr => NixExpr::HasAttr {
                    base: Box::new(self.expression(left)),
                    path: Vec::new(),
                },
                // `a.b ?? c` is the target language's `a.b or c`: a fallback for a field that may
                // be absent. For anything else the fallback becomes a null test.
                Binary::Coalesce => match &left.kind {
                    ExprKind::Field {
                        base,
                        name,
                        dynamic,
                    } => NixExpr::Select {
                        base: Box::new(self.expression(base)),
                        path: vec![match dynamic {
                            Some(expr) => Selector::Dynamic(Box::new(self.expression(expr))),
                            None if nxl_nix::is_identifier(name) => Selector::Name(name.clone()),
                            None => Selector::Quoted(name.clone()),
                        }],
                        fallback: Some(Box::new(self.expression(right))),
                    },
                    // The value is bound once, so a fallback tests it rather than computing it
                    // twice: `let __coalesce = <left>; in if __coalesce != null then …`.
                    _ => NixExpr::Let {
                        bindings: vec![Bind::Named {
                            name: "__coalesce".into(),
                            value: self.expression(left),
                            docs: Vec::new(),
                        }],
                        body: Box::new(NixExpr::if_then_else(
                            NixExpr::op(Op::Ne, NixExpr::ident("__coalesce"), NixExpr::Null),
                            NixExpr::ident("__coalesce"),
                            self.expression(right),
                        )),
                    },
                },
                _ => NixExpr::op(operator(*op), self.expression(left), self.expression(right)),
            },
            ExprKind::Unary { op, operand } => match op {
                Unary::Not => NixExpr::Not(Box::new(self.expression(operand))),
                Unary::Neg => NixExpr::Negate(Box::new(self.expression(operand))),
            },
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => NixExpr::if_then_else(
                self.expression(condition),
                self.expression(then_branch),
                else_branch
                    .as_ref()
                    .map(|other| self.expression(other))
                    .unwrap_or(NixExpr::Null),
            ),
            ExprKind::Match { scrutinee, arms } => {
                self.match_chain(&self.expression(scrutinee), arms)
            }
            ExprKind::For {
                bindings,
                iterable,
                body,
            } => NixExpr::apply(
                NixExpr::ident("builtins.map"),
                vec![
                    self.parameter_lambda(&pattern_param(bindings), self.expression(body)),
                    self.expression(iterable),
                ],
            ),
            ExprKind::Block { body } => {
                let mut bindings = Vec::new();
                for statement in &body.statements {
                    // A `let` of the block and the version a reassignment leaves are both a
                    // binding of the block; the statements that write into the tree are not,
                    // because a value has no tree to write into.
                    let bound: Option<(String, &TypedExpr)> = match statement {
                        nxl_elab::core::Statement::Let { names, value, .. } => {
                            names.first().map(|name| (name.clone(), value))
                        }
                        nxl_elab::core::Statement::Bind { target, value, .. } => {
                            Some((target.clone(), value))
                        }
                        _ => None,
                    };
                    if let Some((name, value)) = bound {
                        bindings.push(Bind::Named {
                            name,
                            value: self.expression(value),
                            docs: Vec::new(),
                        });
                    }
                }
                let tail = body
                    .value
                    .as_ref()
                    .map(|value| self.expression(value))
                    .unwrap_or(NixExpr::Null);
                if bindings.is_empty() {
                    tail
                } else {
                    NixExpr::Let {
                        bindings,
                        body: Box::new(tail),
                    }
                }
            }
            ExprKind::HasAttr { base, path } => NixExpr::HasAttr {
                base: Box::new(self.expression(base)),
                path: path
                    .iter()
                    .map(|(name, computed)| match computed {
                        Some(key) => Selector::Dynamic(Box::new(self.expression(key))),
                        None => selector_of(name),
                    })
                    .collect(),
            },
            // `v :: T` and a value the checker could not shape meeting a requirement: the target
            // language checks the shape where the value runs, and a mismatch is a torn contract
            // rather than a wrong value.
            ExprKind::Coerce {
                value,
                contract: shape,
            } => contract(&self.expression(value), shape),
            // Two writes at one priority that only evaluation tells apart. Each side is
            // passed once, so comparing them does not compute either twice, and a disagreement
            // is a throw naming both positions rather than a value kept by write order.
            //
            // The two sides are arguments of a lambda rather than bindings of a `let`: a `let`
            // sees its own bindings, so a write that names a local `__join0` would read the
            // binding instead of the local and recurse, while an argument is evaluated where
            // the call stands.
            ExprKind::Check {
                left,
                right,
                message,
            } => NixExpr::apply(
                NixExpr::Lambda {
                    param: Param::Name("__join0".into()),
                    body: Box::new(NixExpr::Lambda {
                        param: Param::Name("__join1".into()),
                        body: Box::new(NixExpr::if_then_else(
                            NixExpr::op(
                                Op::Eq,
                                NixExpr::ident("__join0"),
                                NixExpr::ident("__join1"),
                            ),
                            NixExpr::ident("__join0"),
                            NixExpr::apply(
                                NixExpr::ident("throw"),
                                vec![NixExpr::string(message.clone())],
                            ),
                        )),
                    }),
                },
                vec![self.expression(left), self.expression(right)],
            ),
            ExprKind::Error => NixExpr::ident("throw \"nxl: value could not be elaborated\""),
        }
    }

    fn str_part(&self, part: &Part) -> StrPart {
        match (&part.text, &part.value) {
            (Some(text), _) => StrPart::Text(text.clone()),
            (None, Some(value)) => StrPart::Interpolation(self.interpolated(value)),
            (None, None) => StrPart::Text(String::new()),
        }
    }

    /// What an interpolation writes.
    ///
    /// A number or a boolean cannot stand in a string, so it is converted; everything else — a
    /// string, a path, a value the checker could not resolve — is placed as it is. The
    /// distinction matters for a path: `toString` on one *drops* the context that makes it a
    /// build input, and a patch written that way is missing when the build runs.
    fn interpolated(&self, value: &TypedExpr) -> NixExpr {
        let converted = matches!(
            peel(&value.ty),
            nxl_core::Type::Int
                | nxl_core::Type::Float
                | nxl_core::Type::Bool
                | nxl_core::Type::Port
        );
        let lowered = self.expression(value);
        if converted {
            NixExpr::apply(NixExpr::ident("toString"), vec![lowered])
        } else {
            lowered
        }
    }

    /// One parameter of a lambda, and the body it guards.
    fn parameter_lambda(&self, param: &ParamShape, body: NixExpr) -> NixExpr {
        // `([a, b]) => …`: the argument is a list and the names bind by position, which the
        // target language has no pattern for — so the body is wrapped in the reads.
        if param.list
            && param
                .bindings
                .iter()
                .all(|binding| matches!(binding.path.as_slice(), [Step::Index(_)]))
        {
            let bindings = param
                .bindings
                .iter()
                .map(|binding| Bind::Named {
                    name: binding.name.clone(),
                    value: read_path(NixExpr::ident("__list"), &binding.path, None),
                    docs: Vec::new(),
                })
                .collect();
            return NixExpr::Lambda {
                param: Param::Name("__list".into()),
                body: Box::new(NixExpr::Let {
                    bindings,
                    body: Box::new(body),
                }),
            };
        }
        // A pattern the source wrote as a record stays one, however many names it binds: each
        // name is the field of the same name, so the parameter pattern says it directly.
        if param.record
        && param.bindings.iter().all(|binding| {
            matches!(binding.path.as_slice(), [Step::Field(field)] if *field == binding.name)
        })
    {
        return NixExpr::Lambda {
            param: record_param(param),
            body: Box::new(body),
        };
    }
        if let [binding] = param.bindings.as_slice()
            && binding.path.is_empty()
            && binding.default.is_none()
        {
            return NixExpr::Lambda {
                param: Param::Name(binding.name.clone()),
                body: Box::new(body),
            };
        }
        if param.bindings.is_empty() {
            return NixExpr::Lambda {
                param: Param::Name("item".into()),
                body: Box::new(body),
            };
        }
        // A nested or renamed field: the argument is bound once and every name reads its path.
        let bindings = param
            .bindings
            .iter()
            .map(|binding| Bind::Named {
                name: binding.name.clone(),
                value: read_path(
                    NixExpr::ident("__arg"),
                    &binding.path,
                    binding
                        .default
                        .as_deref()
                        .map(|value| self.expression(value)),
                ),
                docs: Vec::new(),
            })
            .collect();
        NixExpr::Lambda {
            param: Param::Name("__arg".into()),
            body: Box::new(NixExpr::Let {
                bindings,
                body: Box::new(body),
            }),
        }
    }

    /// A `match` becomes an `if` chain, because the target language has no variant. The chain
    /// tests the tag a variant value carries.
    fn match_chain(&self, scrutinee: &NixExpr, arms: &[nxl_elab::core::Arm]) -> NixExpr {
        // An arm that binds names needs the scrutinee twice and by name, so the chain is built
        // over a bound subject. A member with a payload is a record whose tag is a field; a
        // member without one is the tag itself.
        let subject = NixExpr::ident("__match");
        let binds = arms.iter().any(|arm| !arm_bindings(arm).is_empty());
        let tag = |subject: &NixExpr| {
            NixExpr::if_then_else(
                NixExpr::apply(
                    NixExpr::select(
                        NixExpr::ident("builtins"),
                        [Selector::Name("isAttrs".into())],
                    ),
                    vec![subject.clone()],
                ),
                NixExpr::select(subject.clone(), [Selector::Name("tag".into())]),
                subject.clone(),
            )
        };
        let mut chain: Option<NixExpr> = None;
        for arm in arms.iter().rev() {
            let bindings = arm_bindings(arm);
            let body = if bindings.is_empty() {
                self.expression(&arm.body)
            } else {
                NixExpr::Let {
                    bindings: bindings
                        .iter()
                        .map(|binding| Bind::Named {
                            name: binding.name.clone(),
                            value: read_path(
                                subject.clone(),
                                &binding.path,
                                binding
                                    .default
                                    .as_deref()
                                    .map(|value| self.expression(value)),
                            ),
                            docs: Vec::new(),
                        })
                        .collect(),
                    body: Box::new(self.expression(&arm.body)),
                }
            };
            let condition = match &arm.pattern {
                nxl_elab::core::PatternShape::Variant { name, .. } => {
                    let subject = if binds {
                        tag(&subject)
                    } else {
                        scrutinee.clone()
                    };
                    NixExpr::op(Op::Eq, subject, NixExpr::string(name.clone()))
                }
                nxl_elab::core::PatternShape::Wildcard { .. } => NixExpr::Bool(true),
                nxl_elab::core::PatternShape::Error => NixExpr::Bool(false),
            };
            chain = Some(match chain {
                None => body,
                Some(rest) => NixExpr::if_then_else(condition, body, rest),
            });
        }
        let chain = chain.unwrap_or(NixExpr::Null);
        if binds {
            NixExpr::Let {
                bindings: vec![Bind::Named {
                    name: "__match".into(),
                    value: scrutinee.clone(),
                    docs: Vec::new(),
                }],
                body: Box::new(chain),
            }
        } else {
            chain
        }
    }
}
