//! The Nix-domain reads: an `env` or `host` value, and a field or an option out of a record.

use nxl_core::{EffectRow, Label, Row, Type};
use nxl_diagnostics::{Code, Diagnostic, Span};
use nxl_syntax::ast;

use crate::elab::*;

impl Elaborator<'_> {
    /// A constructor applied to a body: the value is a spec, and the export that consumes it
    /// checks the fields. Its items are elaborated here for their own diagnostics — a path that
    /// does not exist is still a mistake.
    pub(super) fn env_value(&mut self, env: &ast::EnvExpr, span: &Span) -> TypedExpr {
        let typed = |ty: Type, kind: ExprKind| TypedExpr {
            ty,
            kind,
            effects: EffectRow::empty(),
            span: span.clone(),
        };

        // `env { base = …; config { … }; overlays = [ … ] }`: the same four dimensions
        // a named `env` declares, as a value a function can return.
        let mut base = None;
        let mut config = None;
        let mut overlays = Vec::new();
        for item in &env.items {
            match item.head.join(".").as_str() {
                "base" => {
                    base = item.value.as_ref().map(|value| self.infer(value));
                }
                // `config { … }` is a record written as a block; `config = …` is any
                // expression that evaluates to one, such as a merge of two records.
                "config" => {
                    config = match (&item.record, &item.value) {
                        (Some(record), _) => Some(self.infer(&ast::Expr {
                            kind: ast::ExprKind::Record(record.clone()),
                            span: record.span.clone(),
                        })),
                        (None, Some(value)) => Some(self.infer(value)),
                        (None, None) => None,
                    };
                }
                "overlays" => {
                    if let Some(value) = item.value.as_ref() {
                        overlays.push(self.infer(value));
                    }
                }
                _ => {}
            }
        }
        match base {
            Some(base) => typed(
                Type::Any,
                ExprKind::Env(Box::new(EnvValue {
                    base,
                    config,
                    overlays,
                })),
            ),
            None => {
                self.error_rule(
                    Code::Structure,
                    "E0423",
                    span.clone(),
                    "an `env` value needs `base = <the package set's source>`",
                );
                typed(Type::Error, ExprKind::Error)
            }
        }
    }

    /// `host("x") { … }` is the framework's call, built from the body the declaration wrote: a
    /// function may return it and an export may place it.
    pub(super) fn host_value(&mut self, host: &ast::HostExpr, span: &Span) -> TypedExpr {
        let typed = |ty: Type, kind: ExprKind| TypedExpr {
            ty,
            kind,
            effects: EffectRow::empty(),
            span: span.clone(),
        };

        // The constructor's row is the library's. A name it does not state is a mistake, and
        // is reported rather than read as whichever framework the compiler would pick.
        if nxl_std::constructor(&host.constructor).is_none() {
            let stated = nxl_std::constructor_names()
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ");
            self.error_rule(
                Code::Name,
                "E0506",
                span.clone(),
                format!(
                    "`{}` is not a constructor the library states; `@std/flake` states {stated}",
                    host.constructor
                ),
            );
        }

        // `host("x") { … }` is the framework's call, built from the body the
        // declaration wrote: a function may return it and an export may place it.
        let mut environment = None;
        let mut args = None;
        let mut overlays = Vec::new();
        let mut home_users = None;
        // The four statements that configure the call itself. Everything that
        // contributes a module goes through `host_pieces`, which is also what a loop
        // and a condition recurse into.
        for item in &host.items {
            if item.condition.is_some() || item.loop_binding.is_some() {
                continue;
            }
            let head = item.head.join(".");
            match head.as_str() {
                "env" => environment = item.value.as_ref().map(|value| self.infer(value)),
                "args" => {
                    args = item.record.as_ref().map(|record| {
                        self.infer(&ast::Expr {
                            kind: ast::ExprKind::Record(record.clone()),
                            span: record.span.clone(),
                        })
                    })
                }
                "overlays" => {
                    if let Some(value) = item.value.as_ref() {
                        overlays.push(self.infer(value));
                    }
                }
                "homeUsers" => {
                    home_users = Some(HostUsers {
                        options: item.options.as_ref().map(|options| {
                            self.infer(&ast::Expr {
                                kind: ast::ExprKind::Record(options.clone()),
                                span: options.span.clone(),
                            })
                        }),
                        users: item
                            .users
                            .iter()
                            .map(|(key, items)| {
                                let name = match key {
                                    ast::Segment::Name(name) => Some(name.clone()),
                                    ast::Segment::Quoted(name) => Some(name.clone()),
                                    ast::Segment::Dynamic(_) => None,
                                };
                                (
                                    name,
                                    items
                                        .iter()
                                        .filter(|item| item.head.join(".") == "mount")
                                        .filter_map(|item| item.value.as_ref())
                                        .map(|value| self.module_list_item(value))
                                        .collect(),
                                )
                            })
                            .collect(),
                        // A loop inside the block names the users by its variable;
                        // the item's own binding is for a loop around the block.
                        loop_binding: item.loop_binding.clone().or_else(|| {
                            item.users.iter().find_map(|(key, _)| match key {
                                ast::Segment::Dynamic(expr) => match &expr.kind {
                                    ast::ExprKind::Name(name) => Some(name.clone()),
                                    _ => None,
                                },
                                _ => None,
                            })
                        }),
                        loop_source: item.loop_source.as_ref().map(|source| self.infer(source)),
                    })
                }
                _ => {}
            }
        }
        let pieces = self.host_pieces(&host.items, None);
        // `checks { … }`: the host's own members of `flake.checks.<its system>`. A member may
        // read `self`, which is the configuration this spec builds, so the name is bound to
        // `Any` here and lowered to that binding.
        let mut checks = Vec::new();
        for item in host
            .items
            .iter()
            .filter(|item| item.head.join(".") == "checks")
        {
            let Some(record) = &item.record else {
                continue;
            };
            for entry in &record.entries {
                let ast::RecordKey::Path(path) = &entry.key else {
                    continue;
                };
                let Some(name) = path.iter().find_map(|segment| match segment {
                    ast::Segment::Name(name) | ast::Segment::Quoted(name) => Some(name.clone()),
                    ast::Segment::Dynamic(_) => None,
                }) else {
                    continue;
                };
                let ast::RecordValue::Expr(value) = &entry.value else {
                    continue;
                };
                // A parameter rather than a `let`: the lowering writes the name as the
                // configuration binding, so it keeps its spelling however many checks state
                // one.
                let typed = self.with_binding_at(
                    nxl_core::reserved::SELF.to_string(),
                    Type::Any,
                    &entry.span,
                    crate::core::BindingKind::Parameter,
                    |elaborator| elaborator.infer(value),
                );
                checks.push((name, typed));
            }
        }
        let system = match &host.system {
            Some(argument) => self.infer(argument),
            None => TypedExpr {
                ty: Type::Error,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span: span.clone(),
            },
        };
        typed(
            Type::Any,
            ExprKind::Host(Box::new(HostValue {
                constructor: host.constructor.clone(),
                system,
                environment,
                args,
                overlays,
                modules: pieces,
                home_users,
                checks,
            })),
        )
    }

    /// `xs[0]`: a list read by position, which is a type the operand has to state.
    pub(super) fn index(&mut self, base: &ast::Expr, index: &ast::Expr, span: &Span) -> TypedExpr {
        let typed = |ty: Type, kind: ExprKind| TypedExpr {
            ty,
            kind,
            effects: EffectRow::empty(),
            span: span.clone(),
        };

        let base = self.infer(base);
        let index = self.infer(index);
        let ty = match base.ty.clone() {
            Type::List(inner) => *inner,
            // A map's entries hold one type, and the key says which entry is read: it has
            // to be a key the map accepts, which is `Str` for the maps options carry.
            Type::Map { key, val } => {
                self.require(&index, key.as_ref());
                *val
            }
            Type::Any => {
                self.gradual();
                Type::Any
            }
            other => {
                self.error(
                    Code::Type,
                    span.clone(),
                    format!("{other} cannot be indexed"),
                );
                Type::Error
            }
        };
        typed(
            ty,
            ExprKind::Index {
                base: Box::new(base),
                index: Box::new(index),
            },
        )
    }

    /// `value: Type` is checked against the type it is ascribed, and the coercion records the
    /// contract the value had to meet.
    pub(super) fn ascribe(&mut self, value: &ast::Expr, ty: &ast::Type, span: &Span) -> TypedExpr {
        let typed = |ty: Type, kind: ExprKind| TypedExpr {
            ty,
            kind,
            effects: EffectRow::empty(),
            span: span.clone(),
        };

        // `x :: I` where `I` is an interface is a claim about the value's shape: the members
        // are the interface's operations, and a `type` member is whatever the implementation
        // chose. The record type is what the value is then checked against, so the lowering
        // that asks "is this a record" gets an answer.
        let written = self.ty(ty);
        let declared = self.interface_shape(&written).unwrap_or(written);
        let value = self.check(value, Some(&declared));
        typed(
            declared.clone(),
            ExprKind::Coerce {
                value: Box::new(value),
                contract: declared,
            },
        )
    }

    /// The record an interface name stands for, when the type is one and the name is an
    /// interface in scope.
    fn interface_shape(&self, ty: &Type) -> Option<Type> {
        let Type::Named { name, .. } = ty else {
            return None;
        };
        let shape = self.world.interface(name)?;
        let mut row = nxl_core::Row::default();
        for (operation, operation_ty) in &shape.operations {
            row.fields.insert(
                nxl_core::Label::new(operation.clone()),
                operation_ty.clone(),
            );
        }
        for member in &shape.abstract_members {
            row.fields
                .insert(nxl_core::Label::new(member.clone()), Type::Any);
        }
        Some(Type::Record(row))
    }

    /// `x ? a.b`: a question the target language answers, so the path is kept as the segments it
    /// was written with.
    pub(super) fn has_attr(
        &mut self,
        base: &ast::Expr,
        path: &[ast::Segment],
        span: &Span,
    ) -> TypedExpr {
        let typed = |ty: Type, kind: ExprKind| TypedExpr {
            ty,
            kind,
            effects: EffectRow::empty(),
            span: span.clone(),
        };

        let base = self.infer(base);
        let mut segments = Vec::new();
        for segment in path {
            match segment {
                ast::Segment::Name(name) | ast::Segment::Quoted(name) => {
                    segments.push((name.clone(), None))
                }
                // A computed segment is kept as the expression it is: `x ? ${name}` is
                // a question the target language can answer.
                ast::Segment::Dynamic(value) => {
                    let key = self.infer(value);
                    segments.push((String::new(), Some(Box::new(key))));
                }
            }
        }
        typed(
            Type::Bool,
            ExprKind::HasAttr {
                base: Box::new(base),
                path: segments,
            },
        )
    }

    /// The option path this module declares `name` under, if it does.
    pub(crate) fn own_option(&self, name: &str) -> Option<String> {
        // An option is read as the configuration's, so only a module body has any: a package
        // body and a file that is a value declare none.
        if !self.in_module_body {
            return None;
        }
        // A module written without a path is the root of the tree, so its options are keyed
        // by the name alone.
        let path = match &self.self_path {
            Some(place) => format!("{place}.{name}"),
            None => name.to_string(),
        };
        // A name is an option when it names one, and also when it names a group of them:
        // `database` is not a value, it is the prefix of `database.port`.
        if self.env.option_prefix(&path) {
            Some(name.to_string())
        } else {
            None
        }
    }

    /// `config.services.x` written as one name through a dotted path is handled by `field`;
    /// this hook exists for the injected names, whose shape is a row once options are known.
    pub(crate) fn project_expected_field(&mut self, value: TypedExpr, _name: &str) -> TypedExpr {
        value
    }

    pub(crate) fn field(
        &mut self,
        base: &ast::Expr,
        segment: &ast::Segment,
        span: &Span,
    ) -> TypedExpr {
        // `self` is a closed namespace: the members it has are the ones the lowering binds,
        // so a member it does not have is a mistake with a short list to choose from.
        let on_self =
            matches!(&base.kind, ast::ExprKind::Name(name) if name == nxl_core::reserved::SELF);
        // The chain as written, which is what names the option the read passes through.
        let chain = base;
        let base = self.infer(base);
        let name = match segment {
            ast::Segment::Name(name) | ast::Segment::Quoted(name) => name.clone(),
            ast::Segment::Dynamic(value) => {
                // A map's entries hold one type whatever the key is, so a computed key
                // still says what the read produces; it only has to be the key's type.
                let dynamic = self.infer(value);
                if let Type::Map { key, val } = self.zonk(&base.ty) {
                    self.require(&dynamic, key.as_ref());
                    return TypedExpr {
                        ty: *val,
                        kind: ExprKind::Field {
                            base: Box::new(base),
                            name: String::new(),
                            dynamic: Some(Box::new(dynamic)),
                        },
                        effects: EffectRow::empty(),
                        span: span.clone(),
                    };
                }
                // A field whose name runs at evaluation time: the shape it lands in is
                // unknown, so the read is gradual.
                self.gradual();
                return TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Field {
                        base: Box::new(base),
                        name: String::new(),
                        dynamic: Some(Box::new(dynamic)),
                    },
                    effects: EffectRow::empty(),
                    span: span.clone(),
                };
            }
        };
        let option_path = match &base.kind {
            ExprKind::Option(path) => Some(path.clone()),
            _ => None,
        };
        if let Some(path) = option_path {
            return self.option_read(base, &path, &name, span);
        }
        // A read through an option path asks the declaration for its row: that type still
        // carries the row's tail, while the expression's own type has it substituted away.
        let place: Vec<String> = self
            .self_path
            .clone()
            .unwrap_or_default()
            .split('.')
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect();
        let declared = written_option_path(chain, &place).map(|path| self.env.option_type(&path));
        let ty = self.field_type(&base.ty, declared.as_ref(), &name, on_self, span);
        TypedExpr {
            ty,
            kind: ExprKind::Field {
                base: Box::new(base),
                name,
                dynamic: None,
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        }
    }

    /// A read out of `self`, or out of a group of this module's options: it stays an option
    /// of the module, one level deeper, and its type is the one the declaration states. An
    /// exact option is a value, so a field read from it goes through its type.
    fn option_read(&mut self, base: TypedExpr, path: &str, name: &str, span: &Span) -> TypedExpr {
        // `database.port` where `database` is a group of options: the read is still an
        // option of this module, one level deeper. `self` itself is the empty path,
        // which names the module's place rather than an option under it.
        let kind = if path.is_empty() {
            name.to_string()
        } else {
            format!("{path}.{name}")
        };
        let place = self.self_path.clone().unwrap_or_default();
        let full = if place.is_empty() {
            kind.clone()
        } else {
            format!("{place}.{kind}")
        };
        let full_path: Vec<String> = full.split('.').map(str::to_string).collect();
        if self.env.is_option(&full_path) || self.env.option_prefix(&full) {
            let ty = self.env.option_type(&full_path);
            return TypedExpr {
                ty,
                kind: ExprKind::Option(kind),
                effects: EffectRow::empty(),
                span: span.clone(),
            };
        }
        if path.is_empty() {
            // `self` names the module's options, so a member it does not have is a name
            // that will not resolve: the option to choose from is the list below.
            let prefix = format!("{place}.");
            let mut members: Vec<String> = self
                .env
                .option_names()
                .filter_map(|key| key.strip_prefix(&prefix).map(str::to_string))
                .filter_map(|rest| rest.split('.').next().map(str::to_string))
                .collect();
            members.sort();
            members.dedup();
            let list = if members.is_empty() {
                "no options".to_string()
            } else {
                members
                    .iter()
                    .map(|member| format!("`{member}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let close = nearest(written_among(&members), &name);
            let mut message = format!("`self` has no option `{name}`; it has {list}");
            if let Some(close) = &close {
                message.push_str(&format!("; did you mean `{close}`?"));
            }
            let mut diagnostic =
                Diagnostic::error(Code::Name, span.clone(), message).with_rule("E0415");
            if let Some(close) = close {
                diagnostic = diagnostic.with_fix(span.clone(), close);
            }
            self.diagnostics.push(diagnostic);
            return TypedExpr {
                ty: Type::Error,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span: span.clone(),
            };
        }
        // A group's members are options, so a name that is neither is a typo. A record
        // option's members are fields, which are read from the value below.
        let base_full = if place.is_empty() || path.starts_with(&place) {
            path.to_string()
        } else {
            format!("{place}.{path}")
        };
        let base_path: Vec<String> = base_full.split('.').map(str::to_string).collect();
        // A group has only options under it. An exact option is a value, so its fields
        // are read from its type even when its own fields are also options.
        if !self.env.is_option(&base_path) && self.env.option_prefix(&base_full) {
            self.error_rule(
                Code::Name,
                "E116",
                span.clone(),
                format!("`{path}` has no option `{name}`"),
            );
            return TypedExpr {
                ty: Type::Error,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span: span.clone(),
            };
        }
        // The value's own type wins when it has one: a refinement's `self` is the option's
        // value, not the declaration's refined type, and its fields are read from that.
        let (written, base_ty) = if base.ty.is_any() {
            let declared = self.env.option_type(&base_path);
            (declared.clone(), declared)
        } else {
            (base.ty.clone(), self.zonk(&base.ty))
        };
        let ty = match base_ty.unstage_ref() {
            // A map's entries hold one type, and a field name selects an entry: the read is
            // that type whether or not this key was written.
            Type::Map { val, .. } => (**val).clone(),
            Type::Record(row) => match row.get(&Label::new(name)) {
                Some(ty) => ty.clone(),
                None => match self.tail_field(&written, &Label::new(name)) {
                    Some(ty) => ty,
                    None if row.rest.is_some() => {
                        self.gradual();
                        Type::Any
                    }
                    None => {
                        self.error_rule(
                            Code::Name,
                            "E116",
                            span.clone(),
                            format!("{base_ty} has no attribute `{name}`"),
                        );
                        Type::Error
                    }
                },
            },
            Type::Any => {
                self.gradual();
                Type::Any
            }
            Type::Optional(_) | Type::Dynamic(_) => {
                self.gradual();
                Type::Any
            }
            // An attribute set nothing constrains: what a field holds is written
            // nowhere, so the read is as gradual as one through `Dynamic`.
            Type::Attrs => {
                self.gradual();
                Type::Any
            }
            Type::Error => Type::Error,
            other => {
                let other = other.clone();
                self.error(
                    Code::Type,
                    span.clone(),
                    format!("{other} has no attributes, so `.{name}` cannot be read"),
                );
                Type::Error
            }
        };
        TypedExpr {
            ty,
            kind: ExprKind::Field {
                base: Box::new(base),
                name: name.to_string(),
                dynamic: None,
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        }
    }

    /// What a field named `name` holds, read from the type of the value it is read out of.
    /// `declared` is the row the declaration wrote, when the value is an option; `on_self`
    /// decides which list a missing member is reported against.
    fn field_type(
        &mut self,
        base_ty: &Type,
        declared: Option<&Type>,
        name: &str,
        on_self: bool,
        span: &Span,
    ) -> Type {
        // A field read out of a generalized value reads the type as it stands now, while the
        // row as it was written keeps the tail a check may have filled.
        let written = declared.unwrap_or(base_ty).clone();
        let base_ty = &self.zonk(base_ty);
        match base_ty {
            Type::Map { val, .. } => (**val).clone(),
            Type::Record(row) => {
                if let Some(ty) = row.get(&Label::new(name)) {
                    return ty.clone();
                }
                if let Some(ty) = self.tail_field(&written, &Label::new(name)) {
                    return ty;
                }
                if row.rest.is_some() {
                    self.gradual();
                    return Type::Any;
                }
                if on_self {
                    let members = row
                        .fields
                        .keys()
                        .map(|label| label.to_string())
                        .collect::<Vec<_>>();
                    let close = nearest(written_among(&members), &name);
                    let mut message = format!(
                        "`self` has no member `{name}`; it has {}",
                        members
                            .iter()
                            .map(|member| format!("`{member}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    if let Some(close) = &close {
                        message.push_str(&format!("; did you mean `{close}`?"));
                    }
                    let mut diagnostic =
                        Diagnostic::error(Code::Name, span.clone(), message).with_rule("E0415");
                    if let Some(close) = close {
                        diagnostic = diagnostic.with_fix(span.clone(), close);
                    }
                    self.diagnostics.push(diagnostic);
                    Type::Error
                } else {
                    self.error_rule(
                        Code::Name,
                        "E116",
                        span.clone(),
                        format!("{base_ty} has no attribute `{name}`"),
                    );
                    Type::Error
                }
            }
            // A record read through `config` narrows to the declared option type, so
            // `config.services.x.port` is `Port` rather than `Any`.
            Type::Any | Type::Variable(_) => {
                self.gradual();
                Type::Any
            }
            // A stage-1 value of unknown shape: Nix knows what it is, so the checker keeps
            // the read and stays gradual.
            Type::Optional(_) | Type::Dynamic(_) => {
                self.gradual();
                Type::Any
            }
            // An attribute set nothing constrains reads a field as `Any`; see above.
            Type::Attrs => {
                self.gradual();
                Type::Any
            }
            Type::Error => Type::Error,
            other => {
                let other = other.clone();
                self.error(
                    Code::Type,
                    span.clone(),
                    format!("{other} has no attributes, so `.{name}` cannot be read"),
                );
                Type::Error
            }
        }
    }

    /// `r.[a, b]`: a record of the fields the batch names, each read out of the base.
    pub(crate) fn batch(
        &mut self,
        base: &ast::Expr,
        fields: &[ast::Segment],
        span: &Span,
    ) -> TypedExpr {
        let base = self.infer(base);
        let mut row = Row::default();
        let mut selected = Vec::new();
        for segment in fields {
            let name = match segment {
                ast::Segment::Name(name) | ast::Segment::Quoted(name) => name.clone(),
                ast::Segment::Dynamic(_) => {
                    self.error_rule(
                        Code::Structure,
                        "E0428",
                        span.clone(),
                        "a batch selection names its fields: `r.[a, b]` cannot hold a computed name",
                    );
                    continue;
                }
            };
            row.fields.insert(Label::new(name.clone()), self.fresh());
            selected.push(Field {
                name: name.clone(),
                dynamic_name: None,
                value: TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Field {
                        base: Box::new(base.clone()),
                        name,
                        dynamic: None,
                    },
                    effects: EffectRow::empty(),
                    span: span.clone(),
                },
                // `r.[a, b]` selects the field, so the entry is `a = r.a`, never a pun: a
                // pun would read `a` from the enclosing scope.
                punned: false,
            });
        }
        TypedExpr {
            ty: Type::Record(row),
            kind: ExprKind::Record(selected),
            effects: EffectRow::empty(),
            span: span.clone(),
        }
    }
}

/// The option path a field chain reads, as the option row spells it: `config.demo.s` names
/// `demo.s`, and `self.s` names the module's own place followed by `s`.
///
/// The path is read off the source because the chain a typed expression holds has already
/// been through the option row, which substitutes the row's tail away.
fn written_option_path(expr: &ast::Expr, place: &[String]) -> Option<Vec<String>> {
    match &expr.kind {
        ast::ExprKind::Name(name) if name == "config" => Some(Vec::new()),
        ast::ExprKind::Name(name) if name == nxl_core::reserved::SELF => Some(place.to_vec()),
        ast::ExprKind::Field {
            base,
            segment: ast::Segment::Name(step),
        } => {
            let mut path = written_option_path(base, place)?;
            path.push(step.clone());
            Some(path)
        }
        _ => None,
    }
}
