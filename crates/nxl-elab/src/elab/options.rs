//! The `options` block: predeclaration, nested definitions, defaults and their types.
//!
//! Options are predeclared because a body reads an option declared further down, and each
//! entry then contributes a declaration, a type and a default to the module.

use super::types::{assert_literal_default, base_type, format_refinement};
use super::*;

/// What an option's annotations say about the value, beside what its type states.
struct OptionAnnotations {
    /// `@nixType "…"`: the target type the option has, which the derived type cannot name.
    nix_type: Option<TypedExpr>,
    /// `@internal`: the option is kept out of the documented interface.
    internal: bool,
    /// `@example …`: an example value for the documentation.
    example: Option<TypedExpr>,
    /// `@defaultText …`: how a default that cannot be rendered is described.
    default_text: Option<TypedExpr>,
}

pub(crate) fn option_key(prefix: &[String], name: &str) -> String {
    let mut parts = prefix.to_vec();
    parts.push(name.to_string());
    parts.join(".")
}

/// The sentence a refinement failure is reported with: the key, then what the value was
/// supposed to be. `matches` and `under(…)` read better than the refinement written out, so the
/// wording names them.
fn refinement_wording(key: &str, refinement: &ast::Expr) -> String {
    match &refinement.kind {
        ast::ExprKind::Call { callee, .. } if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "matches") =>
        {
            format!("{key} does not match {}", format_refinement(refinement))
        }
        ast::ExprKind::Call { callee, arguments } if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "under") =>
        {
            let directory = match arguments.as_slice() {
                [
                    ast::Expr {
                        kind: ast::ExprKind::Str(text),
                        ..
                    },
                ] => text
                    .raw
                    .trim_start_matches('"')
                    .trim_end_matches('"')
                    .trim_end_matches('/')
                    .to_string(),
                _ => format_refinement(refinement),
            };
            format!("{key} is not under {directory:?}")
        }
        ast::ExprKind::Binary {
            op: ast::BinaryOp::Le,
            left,
            right,
        } if matches!(&left.kind, ast::ExprKind::Name(name) if name == "length") => {
            let limit = match &right.kind {
                ast::ExprKind::Int(limit) => limit.to_string(),
                _ => format_refinement(refinement),
            };
            format!("{key} is longer than {limit}")
        }
        ast::ExprKind::Binary {
            op:
                ast::BinaryOp::Eq
                | ast::BinaryOp::Ne
                | ast::BinaryOp::Lt
                | ast::BinaryOp::Le
                | ast::BinaryOp::Gt
                | ast::BinaryOp::Ge
                | ast::BinaryOp::And
                | ast::BinaryOp::Or,
            ..
        }
        | ast::ExprKind::Unary {
            op: ast::UnaryOp::Not,
            ..
        } => format!("{key} does not satisfy {}", format_refinement(refinement)),
        ast::ExprKind::Name(name) if name == "sorted" => format!("{key} is not sorted"),
        ast::ExprKind::Call { callee, arguments } if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "startsWith") =>
        {
            let prefix = match arguments.as_slice() {
                [
                    ast::Expr {
                        kind: ast::ExprKind::Str(text),
                        ..
                    },
                ] => format_refinement(&ast::Expr {
                    kind: ast::ExprKind::Str(text.clone()),
                    span: refinement.span.clone(),
                }),
                _ => format_refinement(refinement),
            };
            format!("{key} does not start with {prefix}")
        }
        ast::ExprKind::Call { callee, arguments } if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "endsWith") =>
        {
            let suffix = match arguments.as_slice() {
                [
                    ast::Expr {
                        kind: ast::ExprKind::Str(text),
                        ..
                    },
                ] => format_refinement(&ast::Expr {
                    kind: ast::ExprKind::Str(text.clone()),
                    span: refinement.span.clone(),
                }),
                _ => format_refinement(refinement),
            };
            format!("{key} does not end with {suffix}")
        }
        ast::ExprKind::Call { callee, .. } if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "all") =>
        {
            format!("{key} does not satisfy {}", format_refinement(refinement))
        }
        _ => format!("{key} is not within {}", format_refinement(refinement)),
    }
}

impl Elaborator<'_> {
    /// Registers the options a body declares, so a reference resolves wherever it sits.
    pub(crate) fn predeclare_options(&mut self, items: &[ast::ModuleItem]) {
        for item in items {
            if let ast::ModuleItem::Options(block) = item {
                self.predeclare_entries(&block.entries, &mut Vec::new());
            }
        }
    }

    pub(crate) fn predeclare_entries(
        &mut self,
        entries: &[ast::OptionEntry],
        prefix: &mut Vec<String>,
    ) {
        for entry in entries {
            match entry {
                ast::OptionEntry::Field(field) => {
                    let ty = self.ty(&field.ty);
                    // The module's own path comes first, then the group prefixes: an option
                    // of `module() services.x { options { database { name } } }` is
                    // `services.x.database.name`.
                    let mut path = self.self_path.iter().cloned().collect::<Vec<_>>();
                    path.extend(prefix.clone());
                    let key = option_key(&path, &field.name);
                    // The compilation may already know this option from the file that
                    // declares it; the declaration read here is the one this body means, and
                    // the name it binds is how the body reads it.
                    self.env.declare_option(&key, ty.clone());
                    self.env.bind(field.name.clone(), ty);
                }
                ast::OptionEntry::Group { path, entries, .. } => {
                    let mut prefix = prefix.clone();
                    for segment in path {
                        if let ast::Segment::Name(name) = segment {
                            prefix.push(name.clone());
                        }
                    }
                    self.predeclare_entries(entries, &mut prefix);
                }
            }
        }
    }

    pub(crate) fn option_entry(&mut self, entry: &ast::OptionEntry, prefix: &mut Vec<String>) {
        match entry {
            ast::OptionEntry::Field(field) => self.option_field(field, prefix),
            ast::OptionEntry::Group {
                path,
                entries,
                private,
                ..
            } => self.option_group(path, entries, *private, prefix),
        }
    }

    /// A `{ … }` group: its own path extends the prefix every entry under it is keyed by. A
    /// nested `private options { … }` has no path and sets the flag for its entries alone, so
    /// the block around it keeps whatever it had.
    pub(crate) fn option_group(
        &mut self,
        path: &[ast::Segment],
        entries: &[ast::OptionEntry],
        private: bool,
        prefix: &mut Vec<String>,
    ) {
        let mut prefix = prefix.clone();
        for segment in path {
            if let ast::Segment::Name(name) = segment {
                prefix.push(name.clone());
            }
        }
        let enclosing = self.options_private;
        self.options_private |= private;
        for entry in entries {
            self.option_entry(entry, &mut prefix);
        }
        self.options_private = enclosing;
    }

    /// The key an option at this prefix is named by: the module's own path comes first, then
    /// the group prefixes.
    fn option_key_at(&self, prefix: &[String], name: &str) -> String {
        let mut path = self.self_path.iter().cloned().collect::<Vec<_>>();
        path.extend(prefix.iter().cloned());
        option_key(&path, name)
    }

    /// One `name: Type = default` line: the type is stated, the default read against it, and
    /// what the derived module carries for the option recorded in source order.
    pub(crate) fn option_field(&mut self, field: &ast::OptionField, prefix: &[String]) {
        let key = self.option_key_at(prefix, &field.name);
        let (ty, default) = self.option_declaration(field, &key);
        let field_defaults = self.record_field_defaults(&field.ty);
        let mut asserts = self.option_refinement(field, &key, &ty, &default);
        asserts.extend(self.option_assertions(field, &key, &ty));
        let annotations = self.option_annotations(field);
        self.declared_options.push(DeclaredOption {
            path: key.split('.').map(str::to_string).collect(),
            ty,
            field_defaults,
            default,
            docs: field.docs.lines.clone(),
            private: self.options_private,
            asserts,
            nix_type: annotations.nix_type,
            internal: annotations.internal,
            example: annotations.example,
            default_text: annotations.default_text,
            span: field.span.clone(),
        });
    }

    /// The option's type and the default read against it. The declaration is recorded before
    /// the default is walked, so a default that names the option it belongs to resolves.
    fn option_declaration(
        &mut self,
        field: &ast::OptionField,
        key: &str,
    ) -> (Type, Option<TypedExpr>) {
        let ty = self.ty(&field.ty);
        let key_path: Vec<String> = key.split('.').map(str::to_string).collect();
        // The environment predeclares every option, so the declarations this body has already
        // read are what tells a repeat from the first appearance.
        if self
            .declared_options
            .iter()
            .any(|existing| existing.path == key_path)
        {
            self.error_rule(
                Code::Name,
                "E117",
                field.span.clone(),
                format!("`{key}` is declared twice; one module has one declaration per option"),
            );
        }
        self.env.declare_option(key, ty.clone());
        self.env.bind(field.name.clone(), ty.clone());
        let default = match &field.default {
            // `vendorHash: ?Str = fromBuild`: the value is one a build settles, so the
            // product carries the lock's answer, or the target language's placeholder until
            // `nxl lock` records one. The check reads the declaration before the contract,
            // because the answer is what the option's type is stated against.
            // A template read on its own has no package to name a lock node by, so the
            // declaration is checked where it stands; the use site is what consults the lock.
            Some(default) if self.package_name.is_some() && default.settles_by_build() => {
                let witness = default.witness_id();
                Some(self.lock_answer_with(
                    key,
                    witness.as_deref(),
                    &ast::UseItem {
                        source: None,
                        target: Vec::new(),
                        generics: Vec::new(),
                        arguments: None,
                        span: field.span.clone(),
                    },
                    // `lib.fakeHash` rather than `null`: a placeholder the build rejects
                    // names the value to settle, while `null` would quietly mean "none".
                    false,
                ))
            }
            // `check` reports a mismatch against the declared type, so the second comparison
            // the earlier version did was a duplicate diagnostic.
            Some(default) => Some(self.check(default, Some(&ty))),
            None => None,
        };
        (ty, default)
    }

    /// `where <cond>` is a condition the value must satisfy; it is rendered as the option's
    /// `apply`, so a wrong value fails where the option is read.
    fn option_refinement(
        &mut self,
        field: &ast::OptionField,
        key: &str,
        ty: &Type,
        default: &Option<TypedExpr>,
    ) -> Vec<(TypedExpr, Failure)> {
        let ast::TypeKind::Refined { refinement, .. } = &field.ty.kind else {
            return Vec::new();
        };
        let own = TypedExpr {
            ty: ty.clone(),
            kind: ExprKind::Option(key.to_string()),
            effects: EffectRow::empty(),
            span: field.span.clone(),
        };
        let condition = self.refinement_condition(field, ty, refinement, &own);
        let wording = refinement_wording(key, refinement);
        assert_literal_default(self, key, ty, default, refinement, field);
        vec![(condition, Failure::Composed(wording))]
    }

    /// The condition a refinement states.
    fn refinement_condition(
        &mut self,
        field: &ast::OptionField,
        ty: &Type,
        refinement: &ast::Expr,
        own: &TypedExpr,
    ) -> TypedExpr {
        match &refinement.kind {
            // `startsWith("x") && matches /…/`: `&&`, `||` and `!` join refinement terms, so
            // each side is read as a condition of its own and the two are combined. Reading
            // the whole expression would leave `startsWith` a name the body cannot bind.
            ast::ExprKind::Binary {
                op: op @ (ast::BinaryOp::And | ast::BinaryOp::Or),
                left,
                right,
            } => {
                let left = self.refinement_condition(field, ty, left, own);
                let right = self.refinement_condition(field, ty, right, own);
                let op = if *op == ast::BinaryOp::And {
                    Binary::And
                } else {
                    Binary::Or
                };
                self.join_conditions(op, left, right, &refinement.span)
            }
            ast::ExprKind::Unary {
                op: ast::UnaryOp::Not,
                operand,
            } => {
                let operand = self.refinement_condition(field, ty, operand, own);
                self.require(&operand, &Type::Bool);
                TypedExpr {
                    ty: Type::Bool,
                    kind: ExprKind::Unary {
                        op: Unary::Not,
                        operand: Box::new(operand),
                    },
                    effects: EffectRow::empty(),
                    span: refinement.span.clone(),
                }
            }
            ast::ExprKind::Call { callee, arguments } if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "matches") => {
                self.matches_condition(field, refinement, arguments, own)
            }
            ast::ExprKind::Binary {
                op: ast::BinaryOp::Le,
                left,
                right,
            } if matches!(&left.kind, ast::ExprKind::Name(name) if name == "length") => {
                self.length_condition(field, ty, refinement, right, own)
            }
            ast::ExprKind::Call { callee, arguments } if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "under") => {
                self.under_condition(field, ty, refinement, arguments, own)
            }
            // `[Int] where sorted`: the list is its own sorted order.
            ast::ExprKind::Name(name) if name == "sorted" => self.sorted_condition(field, ty, own),
            // `Str where startsWith("x")`, `Path where endsWith(".nix")`.
            ast::ExprKind::Call { callee, arguments } if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "startsWith" || name == "endsWith") =>
            {
                let prefix =
                    matches!(&callee.kind, ast::ExprKind::Name(name) if name == "startsWith");
                self.affix_condition(field, ty, own, arguments, prefix)
            }
            // `[Int] where all(1..10)`: the inner refinement is asked of every element.
            ast::ExprKind::Call { callee, arguments }
                if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "all")
                    && arguments.len() == 1 =>
            {
                self.all_condition(field, ty, &arguments[0], own)
            }
            ast::ExprKind::Binary {
                op: ast::BinaryOp::Range,
                left,
                right,
            } => self.range_condition(field, left, right, own),
            _ => self.membership_condition(field, refinement, own),
        }
    }

    /// Two refinement conditions joined by `&&` or `||`: each is about the value, so the
    /// combination is the boolean the `apply` states.
    fn join_conditions(
        &mut self,
        op: Binary,
        left: TypedExpr,
        right: TypedExpr,
        span: &Span,
    ) -> TypedExpr {
        self.require(&left, &Type::Bool);
        self.require(&right, &Type::Bool);
        TypedExpr {
            ty: Type::Bool,
            kind: ExprKind::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        }
    }

    /// `where matches /^[a-z]+$/`: the target language's matcher answers with the captures
    /// or null, so the check is that it is not null.
    fn matches_condition(
        &mut self,
        field: &ast::OptionField,
        refinement: &ast::Expr,
        arguments: &[ast::Expr],
        own: &TypedExpr,
    ) -> TypedExpr {
        let pattern: String = match arguments {
            [
                ast::Expr {
                    kind: ast::ExprKind::Str(text),
                    ..
                },
            ] => text.raw.clone(),
            _ => {
                self.error_rule(
                    Code::Structure,
                    "E0438",
                    refinement.span.clone(),
                    "`matches` needs a pattern written as `/…/`",
                );
                // A pattern nothing matches, so the generated check is
                // still a check rather than a hole.
                "\"$^\"".to_string()
            }
        };
        let matched = TypedExpr {
            ty: Type::Any,
            kind: ExprKind::Call {
                callee: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Field {
                        base: Box::new(TypedExpr {
                            ty: Type::Any,
                            kind: ExprKind::Ambient("builtins".into()),
                            effects: EffectRow::empty(),
                            span: field.span.clone(),
                        }),
                        name: "match".into(),
                        dynamic: None,
                    },
                    effects: EffectRow::empty(),
                    span: field.span.clone(),
                }),
                arguments: vec![
                    TypedExpr {
                        ty: Type::Str,
                        kind: ExprKind::Str(vec![Part {
                            text: Some(
                                pattern
                                    .trim_start_matches('"')
                                    .trim_end_matches('"')
                                    .to_string(),
                            ),
                            value: None,
                        }]),
                        effects: EffectRow::empty(),
                        span: field.span.clone(),
                    },
                    own.clone(),
                ],
            },
            effects: EffectRow::empty(),
            span: field.span.clone(),
        };
        TypedExpr {
            ty: Type::Bool,
            kind: ExprKind::Binary {
                op: Binary::Ne,
                left: Box::new(matched),
                right: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Null,
                    effects: EffectRow::empty(),
                    span: field.span.clone(),
                }),
            },
            effects: EffectRow::empty(),
            span: field.span.clone(),
        }
    }

    /// `where length <= n`: the target language measures a string by its bytes and a list by
    /// its elements.
    fn length_condition(
        &mut self,
        field: &ast::OptionField,
        ty: &Type,
        refinement: &ast::Expr,
        right: &ast::Expr,
        own: &TypedExpr,
    ) -> TypedExpr {
        let limit = self.check(right, Some(&Type::Int));
        let measured = match base_type(ty) {
            Type::Str => Some("stringLength"),
            Type::List(_) => Some("length"),
            other => {
                let other = other.clone();
                self.error_rule(
                    Code::Structure,
                    "E0439",
                    refinement.span.clone(),
                    format!("`length` measures a string or a list, not {other}"),
                );
                None
            }
        };
        match measured {
            Some(measured) => {
                let call = TypedExpr {
                    ty: Type::Int,
                    kind: ExprKind::Call {
                        callee: Box::new(TypedExpr {
                            ty: Type::Any,
                            kind: ExprKind::Field {
                                base: Box::new(TypedExpr {
                                    ty: Type::Any,
                                    kind: ExprKind::Ambient("builtins".into()),
                                    effects: EffectRow::empty(),
                                    span: field.span.clone(),
                                }),
                                name: measured.into(),
                                dynamic: None,
                            },
                            effects: EffectRow::empty(),
                            span: field.span.clone(),
                        }),
                        arguments: vec![own.clone()],
                    },
                    effects: EffectRow::empty(),
                    span: refinement.span.clone(),
                };
                TypedExpr {
                    ty: Type::Bool,
                    kind: ExprKind::Binary {
                        op: Binary::Le,
                        left: Box::new(call),
                        right: Box::new(limit),
                    },
                    effects: EffectRow::empty(),
                    span: refinement.span.clone(),
                }
            }
            None => TypedExpr {
                ty: Type::Bool,
                kind: ExprKind::Bool(true),
                effects: EffectRow::empty(),
                span: refinement.span.clone(),
            },
        }
    }

    /// `where under("/var/lib")`: a path below that directory. The value is rendered as a
    /// string so the prefix test can read it.
    fn under_condition(
        &mut self,
        field: &ast::OptionField,
        ty: &Type,
        refinement: &ast::Expr,
        arguments: &[ast::Expr],
        own: &TypedExpr,
    ) -> TypedExpr {
        let directory = match arguments {
            [
                ast::Expr {
                    kind: ast::ExprKind::Str(text),
                    ..
                },
            ] => text
                .raw
                .trim_start_matches('"')
                .trim_end_matches('"')
                .trim_end_matches('/')
                .to_string(),
            _ => {
                self.error_rule(
                    Code::Structure,
                    "E0439",
                    refinement.span.clone(),
                    "`under(…)` needs the directory written as a string",
                );
                String::new()
            }
        };
        if !matches!(base_type(ty), Type::Path) {
            let other = base_type(ty).clone();
            self.error_rule(
                Code::Structure,
                "E0439",
                refinement.span.clone(),
                format!("`under(…)` refines a path, not {other}"),
            );
            TypedExpr {
                ty: Type::Bool,
                kind: ExprKind::Bool(true),
                effects: EffectRow::empty(),
                span: refinement.span.clone(),
            }
        } else {
            let as_text = TypedExpr {
                ty: Type::Str,
                kind: ExprKind::Call {
                    callee: Box::new(TypedExpr {
                        ty: Type::Any,
                        kind: ExprKind::Ambient("toString".into()),
                        effects: EffectRow::empty(),
                        span: field.span.clone(),
                    }),
                    arguments: vec![own.clone()],
                },
                effects: EffectRow::empty(),
                span: refinement.span.clone(),
            };
            let prefix = TypedExpr {
                ty: Type::Str,
                kind: ExprKind::Str(vec![Part {
                    text: Some(format!("{directory}/")),
                    value: None,
                }]),
                effects: EffectRow::empty(),
                span: field.span.clone(),
            };
            let starts = TypedExpr {
                ty: Type::Bool,
                kind: ExprKind::Call {
                    callee: Box::new(TypedExpr {
                        ty: Type::Any,
                        kind: ExprKind::Field {
                            base: Box::new(TypedExpr {
                                ty: Type::Any,
                                kind: ExprKind::Ambient("lib".into()),
                                effects: EffectRow::empty(),
                                span: field.span.clone(),
                            }),
                            name: "hasPrefix".into(),
                            dynamic: None,
                        },
                        effects: EffectRow::empty(),
                        span: field.span.clone(),
                    }),
                    arguments: vec![prefix, as_text.clone()],
                },
                effects: EffectRow::empty(),
                span: refinement.span.clone(),
            };
            let exact = TypedExpr {
                ty: Type::Bool,
                kind: ExprKind::Binary {
                    op: Binary::Eq,
                    left: Box::new(as_text),
                    right: Box::new(TypedExpr {
                        ty: Type::Str,
                        kind: ExprKind::Str(vec![Part {
                            text: Some(directory),
                            value: None,
                        }]),
                        effects: EffectRow::empty(),
                        span: field.span.clone(),
                    }),
                },
                effects: EffectRow::empty(),
                span: refinement.span.clone(),
            };
            TypedExpr {
                ty: Type::Bool,
                kind: ExprKind::Binary {
                    op: Binary::Or,
                    left: Box::new(starts),
                    right: Box::new(exact),
                },
                effects: EffectRow::empty(),
                span: refinement.span.clone(),
            }
        }
    }

    /// `port: Int where 1..65535`: both bounds, stated together.
    fn range_condition(
        &mut self,
        field: &ast::OptionField,
        left: &ast::Expr,
        right: &ast::Expr,
        own: &TypedExpr,
    ) -> TypedExpr {
        let lower = self.infer(left);
        let upper = self.infer(right);
        let at_least = TypedExpr {
            ty: Type::Bool,
            kind: ExprKind::Binary {
                op: Binary::Ge,
                left: Box::new(own.clone()),
                right: Box::new(lower),
            },
            effects: EffectRow::empty(),
            span: field.span.clone(),
        };
        let at_most = TypedExpr {
            ty: Type::Bool,
            kind: ExprKind::Binary {
                op: Binary::Le,
                left: Box::new(own.clone()),
                right: Box::new(upper),
            },
            effects: EffectRow::empty(),
            span: field.span.clone(),
        };
        TypedExpr {
            ty: Type::Bool,
            kind: ExprKind::Binary {
                op: Binary::And,
                left: Box::new(at_least),
                right: Box::new(at_most),
            },
            effects: EffectRow::empty(),
            span: field.span.clone(),
        }
    }

    /// A refinement that names its members, `where ["a" "b"]`: the value has to be one of
    /// them.
    /// `builtins.<name>` as a value: the target language's library is gradual here, so the
    /// field is `Any`.
    fn builtin(&self, name: &str, span: &Span) -> TypedExpr {
        TypedExpr {
            ty: Type::Any,
            kind: ExprKind::Field {
                base: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Ambient("builtins".into()),
                    effects: EffectRow::empty(),
                    span: span.clone(),
                }),
                name: name.to_string(),
                dynamic: None,
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        }
    }

    /// `[Int] where sorted`: the list equals its own sorted order, compared with the target
    /// language's `builtins.lessThan`.
    fn sorted_condition(
        &mut self,
        field: &ast::OptionField,
        ty: &Type,
        own: &TypedExpr,
    ) -> TypedExpr {
        let span = field.span.clone();
        if !matches!(base_type(ty), Type::List(_)) {
            self.error_rule(
                Code::Refinement,
                "E0439",
                span.clone(),
                format!("`sorted` needs a list, not {}", base_type(ty)),
            );
            return TypedExpr {
                ty: Type::Error,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span,
            };
        }
        let sorted = TypedExpr {
            ty: own.ty.clone(),
            kind: ExprKind::Call {
                callee: Box::new(self.builtin("sort", &span)),
                arguments: vec![self.builtin("lessThan", &span), own.clone()],
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        };
        TypedExpr {
            ty: Type::Bool,
            kind: ExprKind::Binary {
                op: Binary::Eq,
                left: Box::new(own.clone()),
                right: Box::new(sorted),
            },
            effects: EffectRow::empty(),
            span,
        }
    }

    /// `Str where startsWith("x")` / `endsWith("x")`: the target language's `lib.hasPrefix`
    /// and `lib.hasSuffix`.
    fn affix_condition(
        &mut self,
        field: &ast::OptionField,
        ty: &Type,
        own: &TypedExpr,
        arguments: &[ast::Expr],
        prefix: bool,
    ) -> TypedExpr {
        let span = field.span.clone();
        // A prefix is a fact about text; asking an `Int` for one has no answer in the target
        // language, so the refinement is rejected where it is written.
        if !matches!(base_type(ty), Type::Str | Type::Path) {
            self.error_rule(
                Code::Refinement,
                "E0439",
                span.clone(),
                format!(
                    "`{}` needs a string or a path, not {}",
                    if prefix { "startsWith" } else { "endsWith" },
                    base_type(ty)
                ),
            );
            return TypedExpr {
                ty: Type::Error,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span,
            };
        }
        let Ok([written]) = <&[ast::Expr; 1]>::try_from(arguments) else {
            self.error_rule(
                Code::Refinement,
                "E0439",
                span.clone(),
                "`startsWith` and `endsWith` take one written string",
            );
            return TypedExpr {
                ty: Type::Error,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span,
            };
        };
        if !matches!(&written.kind, ast::ExprKind::Str(_)) {
            self.error_rule(
                Code::Refinement,
                "E0439",
                span.clone(),
                "`startsWith` and `endsWith` take one written string",
            );
            return TypedExpr {
                ty: Type::Error,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span,
            };
        }
        let argument = self.infer(written);
        let callee = TypedExpr {
            ty: Type::Any,
            kind: ExprKind::Field {
                base: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Ambient("lib".into()),
                    effects: EffectRow::empty(),
                    span: span.clone(),
                }),
                name: if prefix { "hasPrefix" } else { "hasSuffix" }.into(),
                dynamic: None,
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        };
        TypedExpr {
            ty: Type::Bool,
            kind: ExprKind::Call {
                callee: Box::new(callee),
                arguments: vec![argument, own.clone()],
            },
            effects: EffectRow::empty(),
            span,
        }
    }

    /// `[Int] where all(1..10)`: every element satisfies the inner refinement, which is
    /// elaborated against a parameter instead of `self`.
    fn all_condition(
        &mut self,
        field: &ast::OptionField,
        ty: &Type,
        inner: &ast::Expr,
        own: &TypedExpr,
    ) -> TypedExpr {
        let span = field.span.clone();
        let element = match base_type(ty) {
            Type::List(element) => (**element).clone(),
            other => {
                self.error_rule(
                    Code::Refinement,
                    "E0439",
                    span.clone(),
                    format!("`all(…)` needs a list, not {other}"),
                );
                return TypedExpr {
                    ty: Type::Error,
                    kind: ExprKind::Error,
                    effects: EffectRow::empty(),
                    span,
                };
            }
        };
        let name = "element";
        let parameter = TypedExpr {
            ty: element.clone(),
            kind: ExprKind::Local {
                id: nxl_core::SymbolId(0),
                name: name.to_string(),
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        };
        self.env.push();
        self.env.bind(name.to_string(), element.clone());
        let condition = self.refinement_condition(field, &element, inner, &parameter);
        self.env.pop();
        let lambda = TypedExpr {
            ty: Type::Function {
                params: vec![(None, element.clone())],
                result: Box::new(Type::Bool),
                effects: EffectRow::empty(),
            },
            kind: ExprKind::Lambda {
                params: vec![ParamShape {
                    bindings: vec![Binding {
                        name: name.to_string(),
                        path: Vec::new(),
                        default: None,
                        ty: element.clone(),
                        span: span.clone(),
                        kind: crate::core::BindingKind::Parameter,
                    }],
                    ty: element,
                    record: false,
                    rest: false,
                    list: false,
                }],
                body: Box::new(condition),
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        };
        TypedExpr {
            ty: Type::Bool,
            kind: ExprKind::Call {
                callee: Box::new(self.builtin("all", &span)),
                arguments: vec![lambda, own.clone()],
            },
            effects: EffectRow::empty(),
            span,
        }
    }

    fn membership_condition(
        &mut self,
        field: &ast::OptionField,
        refinement: &ast::Expr,
        own: &TypedExpr,
    ) -> TypedExpr {
        // `where self > 0` names the option's own value, the same binding an option-level
        // assertion gets: the condition is about the value, not the subtree it sits in. The
        // shape is the value's, so `self > 0` compares two numbers.
        let previous = self.self_override.take();
        self.self_override = Some(TypedExpr {
            ty: own.ty.value_shape(),
            kind: own.kind.clone(),
            effects: EffectRow::empty(),
            span: own.span.clone(),
        });
        let members = self.infer(refinement);
        self.self_override = previous;
        // A comparison or a boolean combination is the condition itself: `where self > 0`
        // asks whether the value satisfies it, not whether it is an element of it.
        if matches!(members.ty.unstage_ref(), Type::Bool) {
            return members;
        }
        TypedExpr {
            ty: Type::Bool,
            kind: ExprKind::Call {
                callee: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Field {
                        base: Box::new(TypedExpr {
                            ty: Type::Any,
                            kind: ExprKind::Ambient("builtins".into()),
                            effects: EffectRow::empty(),
                            span: field.span.clone(),
                        }),
                        name: "elem".into(),
                        dynamic: None,
                    },
                    effects: EffectRow::empty(),
                    span: field.span.clone(),
                }),
                arguments: vec![own.clone(), members],
            },
            effects: EffectRow::empty(),
            span: field.span.clone(),
        }
    }

    /// The `assert { … }` clauses an option carries. In an assertion `self` is the value the
    /// option's apply receives, not the module's configuration subtree: the condition is
    /// checked once per value.
    fn option_assertions(
        &mut self,
        field: &ast::OptionField,
        key: &str,
        ty: &Type,
    ) -> Vec<(TypedExpr, Failure)> {
        let mut asserts = Vec::new();
        for clause in &field.asserts {
            // In an assertion `self` is the value the option's apply receives, not the
            // module's configuration subtree: the condition is checked once per value.
            let previous = self.self_override.take();
            self.self_override = Some(TypedExpr {
                ty: ty.clone(),
                kind: ExprKind::Option(key.to_string()),
                effects: EffectRow::empty(),
                span: clause.condition.span.clone(),
            });
            let condition = self.check(&clause.condition, Some(&Type::Bool));
            let message = clause
                .message
                .as_ref()
                .map(|message| self.check(message, Some(&Type::Str)));
            self.self_override = previous;
            asserts.push((
                condition,
                match message {
                    Some(text) => Failure::Written(text),
                    None => Failure::Bare,
                },
            ));
        }
        asserts
    }

    /// The annotations an option carries say what the derived type cannot: which target type
    /// it has, that it is internal, and what an example looks like.
    fn option_annotations(&mut self, field: &ast::OptionField) -> OptionAnnotations {
        // target type it has, that it is internal, and what an example looks like.
        let mut nix_type = None;
        let mut internal = false;
        let mut example = None;
        let mut default_text = None;
        for attribute in &field.attrs {
            match attribute.name.as_str() {
                "nixType" => {
                    if let Some(value) = attribute.args.first() {
                        nix_type = Some(self.infer(value));
                    }
                }
                "internal" => internal = true,
                "example" => {
                    if let Some(value) = attribute.args.first() {
                        example = Some(self.infer(value));
                    }
                }
                "defaultText" => {
                    if let Some(value) = attribute.args.first() {
                        default_text = Some(self.infer(value));
                    }
                }
                // `@inline`, `@frozen` and `@root` belong to other items; a name this
                // list does not hold is a mistake rather than a decoration.
                "inline" | "frozen" | "root" => {}
                other => self.error_rule(
                    Code::Structure,
                    "E0436",
                    attribute.span.clone(),
                    format!(
                        "`@{other}` is not an annotation an option reads: `@nixType`, `@internal`, `@example` and `@defaultText` are"
                    ),
                ),
            }
        }
        OptionAnnotations {
            nix_type,
            internal,
            example,
            default_text,
        }
    }

    /// The type an emit target should have, when the option row declares it.
    pub(crate) fn expected_for(&self, path: &[nxl_core::unit::Segment]) -> Option<Type> {
        let names: Vec<String> = path
            .iter()
            .filter_map(|segment| match segment {
                nxl_core::unit::Segment::Name(name) => Some(name.clone()),
                nxl_core::unit::Segment::Dynamic(_) => None,
            })
            .collect();
        if names.len() != path.len() {
            return None;
        }
        // The type is what the write is checked against, so an *open* record — `Attrs`,
        // `Map`, `Raw` — has none: a nested write into one names a field rather than fitting
        // a shape.
        let declared = self.env.option_written(&names);
        let open = match &declared {
            Type::Any => return None,
            Type::Named { name, .. } => {
                matches!(name.as_str(), "Attrs" | "Map" | "LazyMap" | "Raw" | "Any")
            }
            Type::Record(row) => row.rest.is_some(),
            _ => false,
        };
        (!open).then_some(declared)
    }

    /// Checks a value written at an emit target. A target that names an option meets its
    /// type; a target that names a group is checked one written field at a time, so a record
    /// under it meets the options declared below it (LANGUAGE §4.3).
    pub(crate) fn check_emit_at(
        &mut self,
        path: &[nxl_core::unit::Segment],
        value: &ast::Expr,
    ) -> TypedExpr {
        let Some(names) = static_segment_names(path) else {
            return self.infer(value);
        };
        if self.env.is_option(&names) {
            return self.check(value, self.expected_for(path).as_ref());
        }
        if !self.env.option_prefix(&names.join(".")) {
            return self.infer(value);
        }
        match &value.kind {
            ast::ExprKind::Record(record) => self.check_group(&names, record),
            // A value that is not a record written here exposes no fields to check, and
            // wrapping it in the group's shape would add a contract the product did not
            // have. An undeclared path is written through, and so is this one.
            _ => self.infer(value),
        }
    }

    /// Checks a record written at a group: each field it names is looked up once, and a field
    /// that names no option is written through, as an undeclared path is for a single write.
    fn check_group(&mut self, base: &[String], record: &ast::RecordExpr) -> TypedExpr {
        let mut fields = std::collections::BTreeMap::new();
        for entry in &record.entries {
            let ast::RecordKey::Path(path) = &entry.key else {
                continue;
            };
            let Some(name) = single_name(path) else {
                continue;
            };
            let mut full = base.to_vec();
            full.push(name.clone());
            // A field is typed by the option it names, or by the group it names; a name
            // nothing declares is left out so its value is inferred and written through. A
            // write fits the declaration, so a field with a default may be left out here.
            if self.env.is_option(&full) {
                fields.insert(Label::new(name), self.env.option_written(&full));
            } else if self.env.option_prefix(&full.join(".")) {
                fields.insert(Label::new(name), self.env.option_group_written(&full));
            }
        }
        let row = Row::open(fields, Type::Any);
        let typed = self.record_with(record, Some(&row));
        self.check_group_refinements(base, record, &typed);
        typed
    }

    /// Judges the literal fields a group write states against the refinement their option
    /// declares, at the span the value is written at. A refinement is not part of the type,
    /// so the row cannot carry it; the declaration's condition is looked up by path.
    fn check_group_refinements(
        &mut self,
        base: &[String],
        record: &ast::RecordExpr,
        typed: &TypedExpr,
    ) {
        let ExprKind::Record(fields) = &typed.kind else {
            return;
        };
        let field_at = |name: &str| fields.iter().find(|field| field.name == name);
        for entry in &record.entries {
            let ast::RecordKey::Path(path) = &entry.key else {
                continue;
            };
            let Some(value) = (match &entry.value {
                ast::RecordValue::Expr(value) => Some(value),
                ast::RecordValue::Punned(_) | ast::RecordValue::Type(_) => None,
            }) else {
                continue;
            };
            let Some(name) = single_name(path) else {
                continue;
            };
            let mut full = base.to_vec();
            full.push(name.clone());
            let Some(field) = field_at(&render_path(path)) else {
                continue;
            };
            if let ast::ExprKind::Record(inner) = &value.kind
                && !self.env.is_option(&full)
                && self.env.option_prefix(&full.join("."))
            {
                self.check_group_refinements(&full, inner, &field.value);
                continue;
            }
            if !self.env.is_option(&full) {
                continue;
            }
            let Some(refinement) = self.env.option_refinement(&full).cloned() else {
                continue;
            };
            let key = full.join(".");
            self.judge_refinement(&key, &field.value, &refinement);
        }
    }

    /// The compile-time verdict a literal default would get, applied to a written literal: a
    /// range says which bound it left, and any other fragment the checker can decide says
    /// whether it holds.
    fn judge_refinement(&mut self, key: &str, value: &TypedExpr, refinement: &ast::Expr) {
        let Some(literal) = super::types::literal_of(value) else {
            return;
        };
        if let ast::ExprKind::Binary {
            op: ast::BinaryOp::Range,
            left,
            right,
        } = &refinement.kind
            && let (ast::ExprKind::Int(low), ast::ExprKind::Int(high)) = (&left.kind, &right.kind)
            && let nxl_core::Literal::Int(written) = literal
            && (written < *low || written > *high)
        {
            self.error_rule(
                Code::Refinement,
                "E32",
                value.span.clone(),
                format!("{key}: {written} is not within {low}..{high}"),
            );
            return;
        }
        if let Some(false) = super::types::refinement_holds(refinement, &literal) {
            self.error_rule(
                Code::Refinement,
                "E32",
                value.span.clone(),
                format!("{key} does not satisfy {}", format_refinement(refinement)),
            );
        }
    }
}

/// The names a path is written with, when every segment is one.
fn static_segment_names(path: &[nxl_core::unit::Segment]) -> Option<Vec<String>> {
    path.iter()
        .map(|segment| match segment {
            nxl_core::unit::Segment::Name(name) => Some(name.clone()),
            nxl_core::unit::Segment::Dynamic(_) => None,
        })
        .collect()
}

/// The field name a record key writes, when it is one segment.
fn single_name(path: &ast::AttrPath) -> Option<String> {
    match path.as_slice() {
        [ast::Segment::Name(name)] | [ast::Segment::Quoted(name)] => Some(name.clone()),
        _ => None,
    }
}
