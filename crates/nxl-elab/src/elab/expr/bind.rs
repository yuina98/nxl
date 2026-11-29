//! Binding a written value to the shape its position expects.
//!
//! A record literal against a row, a lambda against an arrow, an application against its
//! callee's parameters: these are where the expected type reaches into the syntax and names
//! the values it expects, rather than being compared with an inferred type afterwards.

use nxl_core::{EffectRow, Label, Row, Type};
use nxl_diagnostics::{Code, Diagnostic, Span};
use nxl_syntax::ast;

use crate::elab::module::{is_module_list_name, render_path};
use crate::elab::package::{settled_attribute, settles_by_build};
use crate::elab::pattern::pattern_span;
use crate::elab::*;

/// Writes a value at a dotted key: `{ a.b = 1 }` is `{ a = { b = 1; }; }`, and two entries
/// under one prefix merge.
fn insert_nested(
    fields: &mut Vec<Field>,
    row: &mut Row,
    segments: &[String],
    value: TypedExpr,
    dynamic: &[(usize, Box<TypedExpr>)],
    depth: usize,
) {
    let computed = dynamic
        .iter()
        .find(|(position, _)| *position == depth)
        .map(|(_, key)| key.clone());
    let Some((head, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        match fields.iter_mut().find(|field| field.name == *head) {
            Some(existing) => {
                existing.value = join_records(&existing.value, &value);
            }
            None => fields.push(Field {
                // The computed key sits at the position it was written, even when more
                // segments follow it: the tail nests underneath.
                name: head.clone(),
                dynamic_name: computed.clone(),
                value: value.clone(),
                punned: false,
            }),
        }
        row.fields
            .insert(Label::new(head.clone()), value.ty.clone());
        return;
    }
    // The tail of the path lives inside a nested record, which the computed key names when
    // it is this segment.
    let mut inner_fields = Vec::new();
    let mut inner_row = Row::default();
    insert_nested(
        &mut inner_fields,
        &mut inner_row,
        rest,
        value,
        dynamic,
        depth + 1,
    );
    let nested = TypedExpr {
        ty: Type::Record(inner_row),
        kind: ExprKind::Record(inner_fields),
        effects: EffectRow::empty(),
        span: Span::builtin(),
    };
    match fields.iter_mut().find(|field| field.name == *head) {
        Some(existing) => existing.value = join_records(&existing.value, &nested),
        None => fields.push(Field {
            name: head.clone(),
            dynamic_name: computed,
            value: nested.clone(),
            punned: false,
        }),
    }
    row.fields
        .insert(Label::new(head.clone()), Type::Record(Row::default()));
}

fn join_records(left: &TypedExpr, right: &TypedExpr) -> TypedExpr {
    match (&left.kind, &right.kind) {
        (ExprKind::Record(a), ExprKind::Record(b)) => {
            let mut fields = a.clone();
            for field in b {
                match fields
                    .iter_mut()
                    .find(|existing| existing.name == field.name)
                {
                    Some(existing) => existing.value = join_records(&existing.value, &field.value),
                    None => fields.push(field.clone()),
                }
            }
            TypedExpr {
                ty: left.ty.clone(),
                kind: ExprKind::Record(fields),
                effects: left.effects.union(&right.effects),
                span: left.span.clone(),
            }
        }
        _ => left.clone(),
    }
}

impl Elaborator<'_> {
    /// `emit Host.unit(…)`: the target is a call whose value is the statement.
    pub(crate) fn call_target(&mut self, target: &ast::Expr) -> TypedExpr {
        let value = self.infer(target);
        match &value.ty {
            Type::Unit => value,
            Type::Any => value,
            other => {
                let message = format!(
                    "an emit without a value must be a call returning Unit, but this one returns {other}"
                );
                self.error(Code::Effect, target.span.clone(), message);
                TypedExpr {
                    ty: Type::Unit,
                    kind: ExprKind::Error,
                    effects: value.effects.clone(),
                    span: target.span.clone(),
                }
            }
        }
    }

    pub(super) fn record(&mut self, record: &ast::RecordExpr) -> TypedExpr {
        self.record_with(record, None)
    }

    /// The value of an entry written without `=`: `{ a }` is `a`, and `{ a.b }` is the field
    /// `b` read from `a`. The path is not a name of its own — no caller supplies one, and the
    /// generated function's parameter list is a record, which holds fields and not dots.
    fn punned(&mut self, path: &[ast::Segment], span: &Span) -> TypedExpr {
        let failure = |elaborator: &mut Self, message: String| {
            elaborator.error(Code::Name, span.clone(), message);
            TypedExpr {
                ty: Type::Any,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span: span.clone(),
            }
        };
        let Some((first, rest)) = path.split_first() else {
            return failure(self, "a record entry with no name".to_string());
        };
        let first = match first {
            ast::Segment::Name(name) | ast::Segment::Quoted(name) => name.clone(),
            ast::Segment::Dynamic(_) => {
                return failure(
                    self,
                    "an entry written without `=` reads the path it writes, and it starts with a key computed at evaluation time: write the value out".to_string(),
                );
            }
        };
        // The written path is kept, not just its type: a read of an option is written from the
        // option's path, so `{ demo.port }` in a module reads `cfg.port` where `cfg` is the
        // module's place.
        let mut written = ast::Expr {
            kind: ast::ExprKind::Name(first),
            span: span.clone(),
        };
        for segment in rest {
            written = ast::Expr {
                kind: ast::ExprKind::Field {
                    base: Box::new(written),
                    segment: segment.clone(),
                },
                span: span.clone(),
            };
        }
        self.infer(&written)
    }

    /// A record literal with the shape it is expected to have. Each value it writes is checked
    /// against the field's type, and a closed expected row is checked for the fields the
    /// literal leaves out and for the ones the row does not allow.
    pub(crate) fn record_with(
        &mut self,
        record: &ast::RecordExpr,
        expected: Option<&Row>,
    ) -> TypedExpr {
        let mut fields = Vec::new();
        let mut row = Row::default();
        let mut written: Vec<String> = Vec::new();
        for entry in &record.entries {
            match &entry.key {
                ast::RecordKey::Type(_) => {}
                ast::RecordKey::Path(path) => {
                    let name = render_path(&path);
                    // `patches = [ ./patches/x ]` names a stack wherever it is written, and
                    // `applyPatches` receives one the same way the builder does.
                    if name == nxl_std::stdenv().patches
                        && let Some(expanded) = match &entry.value {
                            ast::RecordValue::Expr(value) => self.expand_patch_list(value),
                            _ => None,
                        }
                    {
                        fields.push(Field {
                            name,
                            dynamic_name: None,
                            value: expanded,
                            punned: false,
                        });
                        continue;
                    }
                    // The field's own type shapes the value: `Port` is what `port = 1` is
                    // read against, not a fresh `Int` to be joined afterwards.
                    let expected_field = expected.and_then(|row| match path.as_slice() {
                        [ast::Segment::Name(field)] => {
                            row.fields.get(&Label::new(field.clone())).cloned()
                        }
                        _ => None,
                    });
                    let top = match path.first() {
                        Some(ast::Segment::Name(first)) | Some(ast::Segment::Quoted(first)) => {
                            Some(first.clone())
                        }
                        _ => None,
                    };
                    if let Some(top) = top.clone() {
                        written.push(top);
                    }
                    let modules = is_module_list_name(&name);
                    let value = match &entry.value {
                        ast::RecordValue::Expr(value) => {
                            let mut typed = if modules {
                                self.module_list_item(value)
                            } else {
                                match &expected_field {
                                    Some(ty) => self.check(value, Some(ty)),
                                    None => self.infer(value),
                                }
                            };
                            self.reject_writes(&typed, "a record field");
                            // A fetch written inside a record (`meta { src = fetchGitHub { … } }`)
                            // takes its hash from the lock under the field's name, the same
                            // way a `let` binding does.
                            let witness = value.witness_id();
                            self.fill_fetch_fields(
                                witness.as_deref(),
                                &name,
                                &mut typed,
                                value,
                                &entry.span,
                            );
                            typed
                        }
                        ast::RecordValue::Type(ty) => {
                            let ty = self.ty(ty);
                            TypedExpr {
                                ty: Type::Any,
                                kind: ExprKind::Coerce {
                                    value: Box::new(TypedExpr {
                                        ty,
                                        kind: ExprKind::Error,
                                        effects: EffectRow::empty(),
                                        span: entry.span.clone(),
                                    }),
                                    contract: Type::Any,
                                },
                                effects: EffectRow::empty(),
                                span: entry.span.clone(),
                            }
                        }
                        ast::RecordValue::Punned(_) => self.punned(&path, &entry.span),
                    };
                    let mut segments: Vec<String> = Vec::new();
                    // The position matters: only the segments that were computed are
                    // written as `${…}`, and the ones around them keep their names. A path
                    // may hold more than one (`${a}.${b}`), so the expressions are kept by
                    // position rather than as one value.
                    let mut dynamic: Vec<(usize, Box<TypedExpr>)> = Vec::new();
                    for (index, segment) in path.iter().enumerate() {
                        match segment {
                            // A quoted key with an interpolation is a computed key:
                            // `"credential.http://${host}:${port}"`.
                            ast::Segment::Quoted(part)
                                if index + 1 == path.len() && part.contains("${") =>
                            {
                                let raw = format!("\"{part}\"");
                                let (parts, _) = self.string(&raw, &entry.span, None);
                                let ty = if parts.iter().all(|part| part.value.is_none()) {
                                    Type::Str
                                } else {
                                    Type::Dynamic(Box::new(Type::Str))
                                };
                                let key = TypedExpr {
                                    ty,
                                    kind: ExprKind::Str(parts),
                                    effects: EffectRow::empty(),
                                    span: entry.span.clone(),
                                };
                                segments.push("${…}".to_string());
                                dynamic.push((segments.len() - 1, Box::new(key)));
                            }
                            ast::Segment::Name(part) | ast::Segment::Quoted(part) => {
                                segments.push(part.clone())
                            }
                            // A key only known at evaluation time is kept as an expression,
                            // wherever it sits in the path.
                            ast::Segment::Dynamic(expr) => {
                                let value = self.infer(expr);
                                segments.push("${…}".to_string());
                                dynamic.push((segments.len() - 1, Box::new(value)));
                            }
                        }
                    }
                    // A field that says `fromBuild` asks for the value a build settles; the
                    // lock holds it under the name the field states, or the field's own.
                    let value = if settles_by_build(&value) {
                        let requested = settled_attribute(&value).unwrap_or_else(|| name.clone());
                        let witness = match &entry.value {
                            ast::RecordValue::Expr(value) => value.witness_id(),
                            _ => None,
                        };
                        self.lock_answer_with(
                            &requested,
                            witness.as_deref(),
                            &ast::UseItem {
                                source: None,
                                target: Vec::new(),
                                generics: Vec::new(),
                                arguments: None,
                                span: entry.span.clone(),
                            },
                            false,
                        )
                    } else {
                        value
                    };
                    insert_nested(&mut fields, &mut row, &segments, value, &dynamic, 0);
                }
            }
        }
        if let Some(expected) = expected {
            self.check_written(&written, expected, &record.span);
            self.tail_takes(expected, &row, &record.span);
        }
        // A record literal is open: the target language lets one ask `r ? x` for a field the
        // literal does not write, and an adapter's option record is exactly that shape. A
        // literal written against a closed row is that row instead: it wrote every field the
        // type names and nothing else, so reading another field is a mistake rather than an
        // answer the target language would compute.
        let mut row = match expected.filter(|expected| expected.rest.is_none()) {
            Some(expected) => expected.clone(),
            None => {
                row.rest = Some(Box::new(Type::Any));
                row
            }
        };
        TypedExpr {
            ty: Type::Record(row),
            kind: ExprKind::Record(fields),
            effects: EffectRow::empty(),
            span: record.span.clone(),
        }
    }

    /// A field the row leaves to its tail is a field the value writes there: the tail keeps
    /// the type the literal gave it, so a second use of the row reads that type rather than
    /// staying gradual.
    ///
    /// The tail stands for the fields a record adds, so it is extended rather than met: two
    /// values of one type may each write different fields, and a field they both write is
    /// compared. Meeting the tail as a whole would refuse the second value for repeating what
    /// the first wrote, which is the ordinary case of a list of records.
    fn tail_takes(&mut self, expected: &Row, written: &Row, span: &Span) {
        let Some(rest) = expected.rest.as_deref() else {
            return;
        };
        if !matches!(rest, Type::Variable(_)) {
            return;
        }
        let extra: Vec<(Label, Type)> = written
            .fields
            .iter()
            .filter(|(label, _)| !expected.fields.contains_key(*label))
            .map(|(label, ty)| (label.clone(), ty.clone()))
            .collect();
        if extra.is_empty() {
            return;
        }
        // The tail may not hold a label the row it belongs to writes — the row names that
        // field already — and a row variable read from a scheme carries that constraint.
        if let Type::Variable(id) = rest {
            let gained: Vec<Label> = extra
                .iter()
                .map(|(label, _)| label)
                .filter(|label| {
                    self.row_lacks
                        .iter()
                        .any(|(var, lacking)| var == id && lacking == *label)
                })
                .cloned()
                .collect();
            if !gained.is_empty() {
                let reason = nxl_core::unify::UnifyError::DuplicateFields { duplicated: gained };
                self.error(Code::Row, span.clone(), describe(&reason));
                return;
            }
        }
        // What the tail holds so far: the fields an earlier value wrote there, or nothing.
        let mut tail = match self.zonk(rest) {
            Type::Record(row) => row,
            Type::Variable(_) => Row::closed(Vec::new()),
            // The tail met `Any`, a map, or a record of another stage: nothing is known
            // about it, and a read through it stays gradual.
            _ => return,
        };
        for (label, ty) in extra {
            match tail.fields.get(&label).cloned() {
                Some(existing) => {
                    if let Err(reason) = self.unify_types(&existing, &ty) {
                        self.error(Code::Row, span.clone(), describe(&reason));
                        return;
                    }
                }
                None => {
                    tail.fields.insert(label, ty);
                }
            }
        }
        if let Type::Variable(id) = rest {
            self.substitutions.push((*id, Type::Record(tail)));
        }
    }

    /// Whether a literal fits a row: a name the row does not allow, and a field the row needs
    /// and the literal leaves out, are both reported where the literal is written. An open
    /// row says which entries exist only at run time, so nothing is decided here.
    pub(super) fn check_written(&mut self, written: &[String], expected: &Row, span: &Span) {
        if expected.rest.is_some() {
            return;
        }
        let extra: Vec<Label> = written
            .iter()
            .filter(|name| !expected.fields.contains_key(&Label::new((*name).clone())))
            .map(|name| Label::new(name.clone()))
            .collect();
        if !extra.is_empty() {
            let message = describe(&nxl_core::unify::UnifyError::ExtraFields { extra });
            self.error(Code::Row, span.clone(), message);
        }
        let missing: Vec<Label> = expected
            .fields
            .iter()
            .filter(|(label, ty)| !matches!(ty, Type::Optional(_)) && !written.contains(&label.0))
            .map(|(label, _)| label.clone())
            .collect();
        if !missing.is_empty() {
            let message = describe(&nxl_core::unify::UnifyError::MissingFields { missing });
            self.error(Code::Row, span.clone(), message);
        }
    }

    pub(super) fn lambda(&mut self, lambda: &ast::LambdaExpr, span: &Span) -> TypedExpr {
        self.lambda_with(lambda, span, None, None, None)
    }

    /// A lambda, checked against what the context asks for: the first parameter's type and the
    /// body's result when the expected type states them.
    pub(super) fn lambda_with(
        &mut self,
        lambda: &ast::LambdaExpr,
        span: &Span,
        expected_param: Option<&Type>,
        expected_result: Option<&Type>,
        expected_effects: Option<&EffectRow>,
    ) -> TypedExpr {
        // The expression's span begins at the body when its first child is a pattern, so the
        // region a name is visible in is widened to where the parameters are written.
        let region = match lambda.params.first() {
            Some(param) => {
                let first = pattern_span(&param.pattern);
                Span::new(span.file.clone(), first.start.min(span.start), span.end)
            }
            None => span.clone(),
        };
        self.env.push_at(Some(&region));
        let mut params = Vec::new();
        let mut interface_parameters = std::collections::BTreeMap::new();
        for (index, param) in lambda.params.iter().enumerate() {
            if let (
                Some(ast::Type {
                    kind: ast::TypeKind::Named { name, .. },
                    ..
                }),
                ast::Pattern::Ident { name: binding, .. },
            ) = (param.ty.as_ref(), &param.pattern)
                && self.world.interface(name).is_some()
            {
                interface_parameters.insert(binding.clone(), name.clone());
            }
            let declared = param.ty.as_ref().map(|ty| self.ty(ty));
            let ty = declared
                .or_else(|| {
                    // The context says what the first parameter is; a later one has nothing
                    // to be checked against, because the expected type names one result.
                    if index == 0 {
                        expected_param.cloned()
                    } else {
                        None
                    }
                })
                // In a `let`'s value an unannotated parameter is a type variable: what the
                // body does with it constrains it, and what the call sites pass constrains
                // it per read. Elsewhere it stays `Any`, which is the gradual boundary the
                // module bodies rely on.
                .unwrap_or_else(|| {
                    if self.in_let_value {
                        self.fresh()
                    } else {
                        Type::Any
                    }
                });
            // A pattern binds one name per field or position, and a field may carry a
            // default (`{ system, variant = {} }`), so each name reads its own path out of
            // the argument.
            let mut bindings = self.pattern_bindings(&param.pattern, &ty);
            // A bare `_` binds no name the body can read, but the parameter it stands for
            // still needs one: the target language has no anonymous parameter.
            if bindings.is_empty()
                && let ast::Pattern::Ident { name, .. } = &param.pattern
            {
                bindings.push(Binding {
                    name: name.clone(),
                    path: Vec::new(),
                    default: None,
                    ty: ty.clone(),
                    span: pattern_span(&param.pattern),
                    kind: crate::core::BindingKind::Parameter,
                });
            }
            for binding in &bindings {
                self.env.bind_parameter_at(
                    binding.name.clone(),
                    binding.ty.clone(),
                    &binding.span,
                    binding.kind,
                );
            }
            let (record, list, rest) = match &param.pattern {
                ast::Pattern::Record { fields, .. } => {
                    (true, false, fields.iter().any(|field| field.rest))
                }
                ast::Pattern::List { fields, .. } => {
                    (false, true, fields.iter().any(|field| field.rest))
                }
                _ => (false, false, false),
            };
            params.push(ParamShape {
                bindings,
                ty,
                record,
                rest,
                list,
            });
        }
        self.interface_parameters.push(interface_parameters);
        let body = match expected_result {
            Some(expected) => self.check(&lambda.body, Some(expected)),
            None => self.infer(&lambda.body),
        };
        self.interface_parameters.pop();
        self.env.pop();
        // A written row is an upper bound of what the body may perform: an effect the row
        // does not name breaks it where the function is written, and a body that performs
        // less is the subtype the row allows — a stub that does nothing is what a test of a
        // `! Config` operation supplies. `! Empty` is the empty bound, so every effect is
        // beyond it.
        let effects = match expected_effects {
            Some(declared) if declared.states_bound() => {
                let beyond = body.effects.beyond(declared);
                if !beyond.is_empty() {
                    let performed = EffectRow::of(beyond).written();
                    let message = if declared.is_exact() {
                        format!(
                            "`! Empty` states that a call performs no effects, and this body performs {performed}"
                        )
                    } else {
                        format!(
                            "this body performs {performed}, which the row `! {}` does not name: a written row is an upper bound of what the body may perform",
                            declared.written()
                        )
                    };
                    self.error_rule(Code::Effect, "E0447", span.clone(), message);
                }
                declared.clone()
            }
            // Nothing was written, so the body is what a call of this function may do.
            Some(_) | None => body.effects.clone(),
        };
        TypedExpr {
            ty: Type::Function {
                params: params
                    .iter()
                    .map(|param| (None, param.ty.clone()))
                    .collect(),
                result: Box::new(body.ty.clone()),
                effects,
            },
            kind: ExprKind::Lambda {
                params,
                body: Box::new(body),
            },
            effects: EffectRow::empty(),
            span: lambda
                .params
                .first()
                .map(|param| param.span.clone())
                .unwrap_or_else(Span::builtin),
        }
    }

    /// A `let` that writes a function's type states the effects a call of it may perform, and
    /// a body that performs fewer of them compiles: the row is an upper bound, so the body is
    /// the subtype it allows. What is left is a declaration claiming an effect the function
    /// never runs, which a reader of the type takes as a fact about the function. Only the
    /// function's own definition is compared; a value standing where a declared type wants a
    /// function — an option's default, an argument — uses that type rather than claiming
    /// something with its own row, and a mock of a `! Config` operation is what a test writes.
    pub(crate) fn warn_unused_effects(
        &mut self,
        declared: Option<&Type>,
        value: &TypedExpr,
        span: &Span,
    ) {
        let Some(Type::Function {
            effects: declared, ..
        }) = declared
        else {
            return;
        };
        let ExprKind::Lambda { body, .. } = &value.kind else {
            return;
        };
        if !declared.states_bound() {
            return;
        }
        // An effect beyond the row is the error the body already reported; a row that does not
        // cover its body has not drifted, it is wrong.
        if !body.effects.beyond(declared).is_empty() {
            return;
        }
        let unused = declared.beyond(&body.effects);
        if unused.is_empty() {
            return;
        }
        let declared_row = declared.written();
        let performed = body.effects.written();
        let message = format!(
            "this function is declared `! {declared_row}` and performs {performed}: the row names `{}`, which the body never performs, so drop the name or make the body perform it",
            EffectRow::of(unused).written()
        );
        self.warn_rule(Code::Effect, "W103", span.clone(), message);
    }

    pub(super) fn call(
        &mut self,
        callee: &ast::Expr,
        arguments: &[ast::Expr],
        span: &Span,
    ) -> TypedExpr {
        // `h.run(…)` where `h` is a parameter of an interface type: an operation is inlined
        // only where its adapter is known, so this call would write nothing.
        if let ast::ExprKind::Field { base, segment } = &callee.kind
            && let (ast::ExprKind::Name(value), ast::Segment::Name(operation)) =
                (&base.kind, segment)
            && let Some(interface) = self
                .interface_parameters
                .iter()
                .rev()
                .find_map(|frame| frame.get(value).cloned())
            && !self.adapter_bindings.contains_key(value)
        {
            let message = format!(
                "`{operation}` is an operation of interface `{interface}`, and an operation is \
                 inlined only where its adapter is known; `{value}` is a parameter, so this call \
                 would write nothing. Call it on an adapter bound by `let <name>: {interface} = \
                 {{ … }}`."
            );
            self.error_rule(Code::Structure, "E0417", callee.span.clone(), message);
        }
        // A call on an adapter that reaches this path is not in a statement position: a
        // value has no statement list for the writes its body performs. An operation that
        // writes is reported, because dropping the writes is the one thing this compiler
        // must not do. One that only binds locals inlines into a value block, which is the
        // same shape a written block has.
        if let Some((generic, operation)) = self.adapter_operation(callee) {
            let mut spliced = Vec::new();
            if let Some(value) =
                self.inline_adapter_operation(callee, arguments, span, &mut spliced)
            {
                let local = spliced.iter().all(|statement| {
                    matches!(statement, Statement::Let { .. } | Statement::Bind { .. })
                });
                if local {
                    if spliced.is_empty() {
                        return value;
                    }
                    let ty = value.ty.clone();
                    return TypedExpr {
                        ty,
                        kind: ExprKind::Block {
                            body: Box::new(TypedBlock {
                                statements: spliced,
                                value: Some(Box::new(value)),
                            }),
                        },
                        effects: EffectRow::empty(),
                        span: span.clone(),
                    };
                }
            }
            let message = format!(
                "`{operation}` is an operation of adapter `{generic}`, and its body writes \
                 configuration: it is inlined only where a statement list takes the writes \
                 (a `let`, an `emit` target, a statement), not inside a value. Bind the call \
                 with `let` first."
            );
            self.error_rule(Code::Effect, "E0447", span.clone(), message);
            return TypedExpr {
                ty: Type::Any,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span: span.clone(),
            };
        }
        // A value-level function that writes configuration is the same shape one step down: a
        // call reaching this path is in a value position, and a value has no statement list
        // for the writes. A body that only binds locals inlines into a value block, which is
        // the same shape a written block has.
        if let Some(lambda) = self.writer_at(callee) {
            // A body that handles no `Config` has nowhere to put the writes at all, which is
            // the effect row's report rather than the position's.
            if !self.handled.contains(nxl_core::Effect::Config) {
                let name = match &callee.kind {
                    ast::ExprKind::Name(name) => name.clone(),
                    _ => String::new(),
                };
                let message = format!(
                    "`{name}` writes configuration, and this body does not handle it: a module \
                     handles Config, a package handles Build and Fail."
                );
                self.error_rule(Code::Effect, "E0447", span.clone(), message);
                return TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Error,
                    effects: EffectRow::empty(),
                    span: span.clone(),
                };
            }
            let mut spliced = Vec::new();
            if arguments.len() == lambda.params.len() {
                let expected = self.writer_parameter_types_of(callee);
                let value = self.inline_lambda(&lambda, arguments, &expected, span, &mut spliced);
                let local = spliced.iter().all(|statement| {
                    matches!(statement, Statement::Let { .. } | Statement::Bind { .. })
                });
                if local {
                    if spliced.is_empty() {
                        return value;
                    }
                    let ty = value.ty.clone();
                    return TypedExpr {
                        ty,
                        kind: ExprKind::Block {
                            body: Box::new(TypedBlock {
                                statements: spliced,
                                value: Some(Box::new(value)),
                            }),
                        },
                        effects: EffectRow::empty(),
                        span: span.clone(),
                    };
                }
            }
            let name = match &callee.kind {
                ast::ExprKind::Name(name) => name.clone(),
                _ => String::new(),
            };
            let message = format!(
                "`{name}` writes configuration, and its body is inlined only where a statement \
                 list takes the writes (a statement, a `let`, an `emit` target), not inside a \
                 value. Call it as a statement of the body that handles it."
            );
            self.error_rule(Code::Effect, "E0447", span.clone(), message);
            return TypedExpr {
                ty: Type::Any,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span: span.clone(),
            };
        }
        // `pathExists(@/users/x/nixos.nxl)`: a compile-time question, because the answer
        // decides what is mounted rather than what is computed.
        if let ast::ExprKind::Name(name) = &callee.kind
            && name == "pathExists"
            && let Some(argument) = arguments.first()
        {
            if let Some(path) = self.literal_path(argument) {
                let exists = std::path::Path::new(&path).exists();
                return TypedExpr {
                    ty: Type::Bool,
                    kind: ExprKind::Bool(exists),
                    effects: EffectRow::empty(),
                    span: span.clone(),
                };
            }
            self.error_rule(
                Code::Type,
                "E0418",
                span.clone(),
                "`pathExists` needs a path written out: its answer is decided while compiling",
            );
            return TypedExpr {
                ty: Type::Bool,
                kind: ExprKind::Bool(false),
                effects: EffectRow::empty(),
                span: span.clone(),
            };
        }
        // `toString(secret)`: the builtin turns a value into a public string, so a secret
        // handed to it leaves the modality behind.
        if let ast::ExprKind::Name(name) = &callee.kind
            && name == "toString"
            && let [only] = arguments
        {
            let value = self.infer(only);
            if matches!(value.ty.unstage_ref(), Type::Secret(_)) {
                self.error_rule(
                    Code::Secret,
                    "E0404",
                    value.span.clone(),
                    "a `Secret` value cannot be passed to `toString`: the string is public",
                );
            }
            let callee = self.infer(callee);
            return TypedExpr {
                ty: Type::Any,
                kind: ExprKind::Call {
                    callee: Box::new(callee),
                    arguments: vec![value],
                },
                effects: EffectRow::empty(),
                span: span.clone(),
            };
        }
        // `import <path>`: the argument is a file the compiler builds or one it reads, which
        // is the question a module-list entry asks. The node stays the ordinary call.
        if matches!(&callee.kind, ast::ExprKind::Name(name) if name == "import")
            && let [only] = arguments
        {
            // A file of literals has a value the compiler already holds, so the import is that
            // value: a `for` over it unrolls, and nothing is read when Nix evaluates. The text
            // is read as written — `@/x` is not `./x` — so the path resolves the way every
            // other written path does.
            let written = match &only.kind {
                ast::ExprKind::Path(path) => Some(path.raw.clone()),
                ast::ExprKind::Str(text) => Some(text.raw.trim_matches('"').to_string()),
                _ => None,
            };
            let mut ty = Type::Any;
            if let Some(written) = written {
                let target = crate::resolve::import_key(&crate::resolve::import_path(
                    span.file.as_path(),
                    &written,
                ));
                if let Some(value) = self.world.statics.get(&target).cloned() {
                    return value.to_expr(span);
                }
                match self.world.values.get(&target).cloned() {
                    // A file whose own value the compiler has typed: the import reads that
                    // type rather than `Any`, instantiated here so two reads of one exporter
                    // share no variables. The node stays the ordinary call, so the product is
                    // unchanged.
                    Some(scheme) => ty = self.instantiate_scheme(&scheme),
                    // Nothing has typed this file's value yet. A `.nxl` is one the driver can
                    // check for its scheme, so the read is reported and the file is checked
                    // again once that type is known; a `.nix` has no such source to read.
                    None => {
                        if target
                            .extension()
                            .is_some_and(|extension| extension == "nxl")
                        {
                            self.value_imports.push(target);
                        }
                    }
                }
            }
            let callee = self.infer(callee);
            let value = self.module_list_item(only);
            return TypedExpr {
                ty,
                kind: ExprKind::Call {
                    callee: Box::new(callee),
                    arguments: vec![value],
                },
                effects: EffectRow::empty(),
                span: span.clone(),
            };
        }
        let callee = self.infer(callee);
        // The callee may be a generalized binding: after instantiation its parameters are
        // variables, and what an argument binds them to is the result's type.
        let callee_ty = self.zonk(&callee.ty);
        let mut typed_arguments = Vec::new();
        match &callee_ty {
            Type::Function {
                params,
                result,
                effects,
            } => {
                // A function is curried: `f(a)(b)` is the ordinary way to pass several
                // arguments in the target language, so a short argument list leaves a
                // function of the rest rather than being an error.
                if arguments.len() > params.len() {
                    self.error(
                        Code::Type,
                        span.clone(),
                        format!(
                            "this call passes {} argument(s) but the function takes {}",
                            arguments.len(),
                            params.len()
                        ),
                    );
                }
                for (index, argument) in arguments.iter().enumerate() {
                    let value = match params.get(index) {
                        Some((_, expected)) => self.check(argument, Some(expected)),
                        None => self.infer(argument),
                    };
                    self.reject_writes(&value, "a call argument");
                    typed_arguments.push(value);
                }
                // What a call may do has to be something this body handles: a template only
                // a package may use declares `Build`, and a module does not handle it.
                let unhandled: Vec<&str> = effects
                    .effects()
                    .iter()
                    .filter(|effect| !self.handled.contains(**effect))
                    .map(|effect| effect.as_str())
                    .collect();
                if !unhandled.is_empty() {
                    self.error_rule(
                        Code::Effect,
                        "E0447",
                        span.clone(),
                        format!(
                            "this call needs {}, which this body does not handle",
                            unhandled.join(", ")
                        ),
                    );
                }
                let ty = if arguments.len() < params.len() {
                    let rest: Vec<(Option<String>, Type)> = params[arguments.len()..]
                        .iter()
                        .map(|(name, ty)| (name.clone(), self.zonk(ty)))
                        .collect();
                    Type::Function {
                        params: rest,
                        result: result.clone(),
                        effects: effects.clone(),
                    }
                } else {
                    self.zonk(result)
                };
                let mut call_effects = effects.clone();
                for argument in &typed_arguments {
                    call_effects = call_effects.union(&argument.effects);
                }
                TypedExpr {
                    ty,
                    kind: ExprKind::Call {
                        callee: Box::new(callee.clone()),
                        arguments: typed_arguments,
                    },
                    effects: call_effects,
                    span: span.clone(),
                }
            }
            // A name whose type is still a variable is a recursive call: the `let` bound it
            // before its own value was known. The call is gradual, like a call through `Any`.
            Type::Variable(_) | Type::Any => {
                self.gradual();
                for argument in arguments {
                    let value = self.infer(argument);
                    self.reject_writes(&value, "a call argument");
                    typed_arguments.push(value);
                }
                TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Call {
                        callee: Box::new(callee),
                        arguments: typed_arguments,
                    },
                    effects: EffectRow::empty(),
                    span: span.clone(),
                }
            }
            Type::Error => TypedExpr {
                ty: Type::Error,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span: span.clone(),
            },
            other => {
                let message = format!("{other} is not a function and cannot be called");
                self.diagnostics.push(
                    Diagnostic::error(Code::Type, span.clone(), message)
                        .with_label(callee.span.clone(), format!("this is {other}")),
                );
                TypedExpr {
                    ty: Type::Error,
                    kind: ExprKind::Error,
                    effects: EffectRow::empty(),
                    span: span.clone(),
                }
            }
        }
    }
}
