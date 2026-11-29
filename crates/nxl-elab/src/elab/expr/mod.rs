//! Bidirectional checking of expressions.
//!
//! `infer` states the type of an expression and `check` reads one against the shape its
//! position expects; `coerce` is where the two meet. This file dispatches over the syntax and
//! keeps the control forms; `bind` holds the shapes where a written value binds against an
//! expected type, `ops` the operator overloads and `nix_host` the reads into the domains Nix
//! itself answers for.

mod bind;
mod nix_host;
mod ops;

use super::types::{contractible, literal_of};
use super::*;

impl Elaborator<'_> {
    pub(crate) fn infer(&mut self, expr: &ast::Expr) -> TypedExpr {
        self.check(expr, None)
    }

    pub(crate) fn check(&mut self, expr: &ast::Expr, expected: Option<&Type>) -> TypedExpr {
        // A variant's member names a tag, so a bare name standing where the variant is
        // expected introduces that member rather than reading a variable.
        if let Some(Type::Variant(members)) = expected
            && let ast::ExprKind::Name(tag) = &expr.kind
            && members
                .iter()
                .any(|member| member.name.0 == *tag && member.payload.is_none())
        {
            return TypedExpr {
                ty: Type::Variant(members.clone()),
                kind: ExprKind::Str(vec![Part {
                    text: Some(tag.clone()),
                    value: None,
                }]),
                effects: EffectRow::empty(),
                span: expr.span.clone(),
            };
        }
        // A member that carries a payload is introduced by applying its name to the
        // payload. A record payload is written as a record and its fields sit beside the
        // tag; any other payload has no field of its own, so it is written at `payload`.
        if let Some(Type::Variant(members)) = expected
            && let ast::ExprKind::Call { callee, arguments } = &expr.kind
            && let ast::ExprKind::Name(tag) = &callee.kind
            && arguments.len() == 1
            && let Some(member) = members
                .iter()
                .find(|member| member.name.0 == *tag && member.payload.is_some())
        {
            let payload = self.check(&arguments[0], member.payload.as_ref());
            let record = matches!(
                member.payload.as_ref().map(Type::unstage_ref),
                Some(Type::Record(_))
            );
            let mut fields = if record {
                match payload.kind {
                    ExprKind::Record(fields) => fields,
                    _ => {
                        self.error(
                            Code::Type,
                            arguments[0].span.clone(),
                            format!("the payload of `{tag}` has to be written as a record"),
                        );
                        Vec::new()
                    }
                }
            } else {
                vec![Field {
                    name: "payload".into(),
                    dynamic_name: None,
                    value: TypedExpr {
                        ty: payload.ty.clone(),
                        kind: payload.kind.clone(),
                        effects: payload.effects.clone(),
                        span: payload.span.clone(),
                    },
                    punned: false,
                }]
            };
            fields.push(Field {
                name: "tag".into(),
                dynamic_name: None,
                value: TypedExpr {
                    ty: Type::Str,
                    kind: ExprKind::Str(vec![Part {
                        text: Some(tag.clone()),
                        value: None,
                    }]),
                    effects: EffectRow::empty(),
                    span: expr.span.clone(),
                },
                punned: false,
            });
            return TypedExpr {
                ty: Type::Variant(members.clone()),
                kind: ExprKind::Record(fields),
                effects: payload.effects,
                span: expr.span.clone(),
            };
        }
        // Checking is not inference followed by a comparison: the expected type is pushed into
        // the syntax where the syntax can take it, so a lambda's parameters and a literal's
        // elements are checked against what the context asks for.
        if let Some(expected) = expected
            && let Some(checked) = self.check_kind(expr, expected)
        {
            return checked;
        }
        let mut typed = self.infer_kind(expr);
        if let Some(expected) = expected {
            typed = self.coerce(typed, expected, expr);
        }
        typed
    }

    /// The shapes whose checking reads the expected type: a lambda, a list, a record, an `if`
    /// and a `match`. Anything else is inferred and then compared.
    pub(crate) fn check_kind(&mut self, expr: &ast::Expr, expected: &Type) -> Option<TypedExpr> {
        let span = expr.span.clone();
        match (&expr.kind, expected) {
            // `(x: Int) => …` standing where `Int -> …` is wanted: the parameter is the
            // expected type, and the body is checked against the result.
            (
                ast::ExprKind::Lambda(lambda),
                Type::Function {
                    params: expected_params,
                    result,
                    effects,
                },
            ) => {
                let expected_param = expected_params.first().map(|(_, ty)| ty.clone());
                let typed = self.lambda_with(
                    lambda,
                    &span,
                    expected_param.as_ref(),
                    Some(result),
                    Some(effects),
                );
                Some(typed)
            }
            // `[ … ]` where `[Int]` is wanted: each element is checked against `Int`.
            (ast::ExprKind::List(items), Type::List(inner)) => {
                let items: Vec<TypedExpr> = items
                    .iter()
                    .map(|item| self.check(item, Some(inner)))
                    .collect();
                Some(TypedExpr {
                    ty: Type::List(inner.clone()),
                    kind: ExprKind::List(items),
                    effects: EffectRow::empty(),
                    span,
                })
            }
            // `{ … }` where a record is wanted: each value is checked against its field, and
            // the literal's own shape against the row it is written for.
            (ast::ExprKind::Record(record), Type::Record(row)) => {
                Some(self.record_with(record, Some(row)))
            }
            // An `if` whose branches are what the context asks for: both are checked.
            (ast::ExprKind::If(branch), _) => {
                let condition = self.check(&branch.condition, Some(&Type::Bool));
                let then_branch = self.check(&branch.then_branch, Some(expected));
                let else_branch = branch
                    .else_branch
                    .as_ref()
                    .map(|other| Box::new(self.check(other, Some(expected))));
                Some(TypedExpr {
                    ty: expected.clone(),
                    kind: ExprKind::If {
                        condition: Box::new(condition),
                        then_branch: Box::new(then_branch),
                        else_branch,
                    },
                    effects: EffectRow::empty(),
                    span,
                })
            }
            _ => None,
        }
    }

    /// Checks a value against a requirement, reporting a mismatch once. `Any` and `Error`
    /// pass, because the first needs a contract and the second was already reported.
    pub(crate) fn coerce(
        &mut self,
        value: TypedExpr,
        expected: &Type,
        expr: &ast::Expr,
    ) -> TypedExpr {
        // A value the checker could not shape meets a concrete requirement: the target
        // language is asked to check it where it runs, which is what the gradual boundary
        // means. A shape no contract can express passes as it did.
        // `lib.mkForce(v)` carries a priority the write has to read off the value itself; a
        // contract around it would hide the call, and the option system checks the type
        // anyway.
        let carries_priority = crate::core::priority_call(&value).is_some();
        if value.ty.is_any() && contractible(expected) && !carries_priority {
            self.contracts += 1;
            return TypedExpr {
                ty: expected.clone(),
                kind: ExprKind::Coerce {
                    value: Box::new(value),
                    contract: expected.clone(),
                },
                effects: EffectRow::empty(),
                span: expr.span.clone(),
            };
        }
        if expected.is_any() || value.ty.is_any() || value.ty.is_error() || expected.is_error() {
            self.gradual();
            return value;
        }
        // A union accepts the members it names, and nothing else: the base type is what makes
        // the value well-typed, the members are what the union adds.
        if let Type::Union { base, members } = expected {
            let checked = self.coerce(value.clone(), base, expr);
            if !members.is_empty()
                && let Some(literal) = literal_of(&checked)
                && !members.contains(&literal)
            {
                let allowed = members
                    .iter()
                    .map(nxl_core::Literal::written)
                    .collect::<Vec<_>>()
                    .join(", ");
                self.error_rule(
                    Code::Refinement,
                    "E32",
                    expr.span.clone(),
                    format!("{} is not one of {allowed}", literal.written()),
                );
            }
            return checked;
        }
        // A refinement (`where φ`) is checked by the option it declares, so the value is
        // compared with the base and nothing else happens here.
        if let Type::Refined { base, .. } = expected {
            return self.coerce(value, base, expr);
        }
        match self.unify_types(expected, &value.ty) {
            Ok(outcome) => {
                self.contracts += outcome.contracts.len();
                let ty = self.zonk(&value.ty);
                TypedExpr { ty, ..value }
            }
            Err(reason) => {
                self.error(
                    class_of(&reason),
                    expr.span.clone(),
                    format!(
                        "expected {}, found {}: {}",
                        expected,
                        value.ty,
                        describe(&reason)
                    ),
                );
                TypedExpr {
                    ty: expected.clone(),
                    ..value
                }
            }
        }
    }

    pub(crate) fn infer_kind(&mut self, expr: &ast::Expr) -> TypedExpr {
        let span = expr.span.clone();
        let empty = EffectRow::empty();
        let typed = |ty: Type, kind: ExprKind| TypedExpr {
            ty,
            kind,
            effects: empty.clone(),
            span: span.clone(),
        };
        match &expr.kind {
            ast::ExprKind::Env(env) => self.env_value(env, &span),
            ast::ExprKind::Package(package) => self.package_value(package, &span, None),
            ast::ExprKind::Host(host) => self.host_value(host, &span),
            ast::ExprKind::Int(_) => self.infer_int(expr),
            ast::ExprKind::Float(value) => typed(Type::Float, ExprKind::Float(*value)),
            ast::ExprKind::Bool(value) => typed(Type::Bool, ExprKind::Bool(*value)),
            ast::ExprKind::Null => typed(Type::Optional(Box::new(self.fresh())), ExprKind::Null),
            ast::ExprKind::Str(literal) => {
                let (parts, dynamic) = self.string(&literal.raw, &span, Some(span.start));
                let ty = if dynamic {
                    Type::Dynamic(Box::new(Type::Str))
                } else {
                    Type::Str
                };
                typed(ty, ExprKind::Str(parts))
            }
            ast::ExprKind::Path(literal) => {
                let path = CorePath {
                    source: span.file.clone(),
                    literal: literal.raw.clone(),
                };
                // A path that runs at evaluation time names no file the compiler can see.
                if literal.raw.contains("${") {
                    return typed(Type::Dynamic(Box::new(Type::Path)), ExprKind::Path(path));
                }
                match self
                    .world
                    .classify(span.file.as_path(), &literal.raw, self.module_list)
                {
                    crate::resolve::ResolvedTarget::Module { file, id } => typed(
                        Type::Path,
                        ExprKind::ImportModule {
                            target: id,
                            target_file: std::sync::Arc::new(file),
                        },
                    ),
                    crate::resolve::ResolvedTarget::NixFile(_) => {
                        typed(Type::Path, ExprKind::ImportNix { path })
                    }
                    crate::resolve::ResolvedTarget::Asset(_) => {
                        typed(Type::Path, ExprKind::Path(path))
                    }
                }
            }
            ast::ExprKind::Name(name) => self.name(name, &span),
            ast::ExprKind::Record(record) => self.record(record),
            ast::ExprKind::List(items) => self.list(items, &span),
            ast::ExprKind::Lambda(lambda) => self.lambda(lambda, &expr.span),
            ast::ExprKind::Match(matched) => self.match_expr(matched),
            ast::ExprKind::If(branch) => self.if_expr(branch),
            ast::ExprKind::For(loop_expr) => self.for_expr(loop_expr, &expr.span),
            ast::ExprKind::Block(block) => self.block_expr(block),
            // `quote { e }` says `e` is produced when the configuration is evaluated rather
            // than when the module is compiled, which is the second stage: the value is the
            // expression, and its type is that expression's under `Dynamic`.
            ast::ExprKind::Quote(inner) => {
                let inner = self.infer(inner);
                let ty = match &inner.ty {
                    Type::Dynamic(_) => inner.ty.clone(),
                    other => Type::Dynamic(Box::new(other.clone())),
                };
                typed(ty, inner.kind)
            }
            ast::ExprKind::Using { scope, body } => self.using(scope, body),
            ast::ExprKind::Pipe { head, steps } => {
                let init = self.infer(head);
                self.pipe(init, steps, &span)
            }
            ast::ExprKind::Field { base, segment } => self.field(base, segment, &span),
            ast::ExprKind::Batch { base, fields } => self.batch(base, fields, &span),
            ast::ExprKind::Index { base, index } => self.index(base, index, &span),
            ast::ExprKind::Call { callee, arguments } => self.call(callee, arguments, &span),
            ast::ExprKind::Binary { op, left, right } => self.binary(*op, left, right, &span),
            ast::ExprKind::Unary { op, operand } => self.unary(*op, operand),
            ast::ExprKind::Ascribe { value, ty } => self.ascribe(value, ty, &span),
            ast::ExprKind::Attributed { value, .. } => self.infer(value),
            ast::ExprKind::HasAttr { base, path } => self.has_attr(base, path, &span),
            ast::ExprKind::Error => typed(Type::Error, ExprKind::Error),
        }
    }

    pub(crate) fn infer_int(&mut self, expr: &ast::Expr) -> TypedExpr {
        let ast::ExprKind::Int(value) = &expr.kind else {
            unreachable!("infer_int is only called for an integer");
        };
        TypedExpr {
            ty: Type::Int,
            kind: ExprKind::Int(*value),
            effects: EffectRow::empty(),
            span: expr.span.clone(),
        }
    }

    pub(crate) fn name(&mut self, name: &str, span: &Span) -> TypedExpr {
        // `self.dataDir` inside a module reads the module's own option: `self` is the module's
        // place in the configuration tree, which the lowering binds as `cfg`. An empty path is
        // that place itself; an option read appends its name to it. A module written without a
        // place is the root of the tree, which is the empty path too.
        if name == nxl_core::reserved::SELF && self.in_module_body {
            if let Some(value) = &self.self_override {
                return value.clone();
            }
            let place = self.self_path.clone().unwrap_or_default();
            let ty = self
                .env
                .option_type(&place.split('.').map(str::to_string).collect::<Vec<_>>());
            return TypedExpr {
                ty,
                kind: ExprKind::Option(String::new()),
                effects: EffectRow::empty(),
                span: span.clone(),
            };
        }

        let typed = |ty: Type, kind: ExprKind| TypedExpr {
            ty,
            kind,
            effects: EffectRow::empty(),
            span: span.clone(),
        };
        // A parameter is the innermost binding, so it wins over the value a `use` site
        // supplied for a template option of the same name: `lib.all (name => …)` names the
        // lambda's own argument, not the option.
        // A `let`'s value is what the name stands for, so it wins over the placeholder the
        // binding put in scope: `let flag = true` above `if flag { … }` is a condition the
        // compiler decides. A lambda's own parameter is the innermost binding and wins over
        // the value a `use` site supplied.
        let shadowed = self.env.is_parameter(name) && !self.env.binds_a_let(name);
        if !shadowed && let Some(value) = self.env.substitution(name) {
            return value.clone();
        }
        // A function that writes configuration has no value the product could name: every
        // write of it lands where a call of it stands, and the binding is not written. A read
        // that is not a call would name a binding nothing wrote.
        if !shadowed && self.is_writer(name) {
            let message = format!(
                "`{name}` writes configuration: its writes land where a call of it stands, so \
                 the function itself is not a value. Call it as a statement of the body that \
                 handles the write."
            );
            self.error(Code::Name, span.clone(), message);
            return typed(Type::Any, ExprKind::Error);
        }
        if !self.env.is_parameter(name)
            && let Some(option) = self.own_option(name)
        {
            // An option of this module is read from the configuration tree, not from the
            // local that holds its declaration. The table is keyed by the full path, so the
            // module's own place prefixes the lookup.
            let mut path: Vec<String> = self.self_path.iter().cloned().collect();
            path.extend(option.split('.').map(str::to_string));
            let ty = self.env.option_type(&path);
            return typed(ty, ExprKind::Option(option));
        }
        // A generalized binding is instantiated per read: its quantified variables become
        // fresh ones, so this read can mean a different type from the next.
        if let Some(scheme) = self.env.scheme(name).cloned() {
            let ty = self.instantiate(&scheme);
            if let Some((origin, kind)) = self.env.origin(name).cloned() {
                self.resolutions.push((span.clone(), origin, kind));
            }
            let written = self
                .env
                .symbol(name)
                .cloned()
                .unwrap_or_else(|| name.to_string());
            let id = self.env.id(name).unwrap_or(nxl_core::SymbolId(0));
            return typed(ty, ExprKind::Local { id, name: written });
        }
        // A module body's adapter is a compile-time record: its operations are inlined
        // where they are called and no binding is written for it, so a read of the record
        // itself would name a value the product does not have.
        if self.compile_only_adapters.contains(name)
            && !(self.env.is_parameter(name) && !self.env.binds_a_let(name))
        {
            let message = format!(
                "`{name}` is an adapter: its operations are inlined where they are called, \
                 so the record itself is not a value; call one of its operations instead"
            );
            self.error(Code::Name, span.clone(), message);
            return typed(Type::Any, ExprKind::Error);
        }
        if let Some(ty) = self.env.lookup(name) {
            let ty = self.zonk(&ty);
            if self.env.is_injected(name) {
                // `config` is the whole option tree, so its type is the root record of what
                // the tree declares; a read of `config.services.x.port` then keeps the type
                // the declaring file wrote.
                let ty = if name == nxl_core::reserved::CONFIG {
                    self.env.option_type(&[])
                } else {
                    ty
                };
                let global = typed(ty, ExprKind::Ambient(name.to_string()));
                return self.project_expected_field(global, name);
            }
            // Where the binding was written, which is what a definition request answers with.
            if let Some((origin, kind)) = self.env.origin(name).cloned() {
                self.resolutions.push((span.clone(), origin, kind));
            }
            let written = self
                .env
                .symbol(name)
                .cloned()
                .unwrap_or_else(|| name.to_string());
            let id = self.env.id(name).unwrap_or(nxl_core::SymbolId(0));
            return typed(ty, ExprKind::Local { id, name: written });
        }
        // `old` is the derivation underneath, and a package that has none cannot read it:
        // left free, the name would become a caller's argument and the generated file would
        // ask for something nobody supplies.
        if name == "old" && self.package_base == Some(false) {
            self.error_rule(
                Code::Name,
                "E0449",
                span.clone(),
                "`old` names the derivation being patched, and this package has no `from`: write `from prev.<name>` or drop the read",
            );
        }
        if let Some(scope) = self.env.using_scope.clone() {
            // `using pkgs [ sshfs ]`: a free name is read out of the scope.
            return typed(
                Type::Any,
                ExprKind::FromScope {
                    scope,
                    name: name.to_string(),
                },
            );
        }
        if !self.strict_names {
            // A package body reads names the builder provides; they stay free and become
            // callPackage arguments.
            self.gradual();
            return typed(
                self.env.free_name_type.clone(),
                ExprKind::Ambient(name.to_string()),
            );
        }
        // A name that resolved to nothing is a mistake: emitting it would leave a free
        // variable in the generated file, which the target language rejects by name. The
        // nearest bound name is offered as a replacement, which `nxl fix` applies.
        let suggestion = self.nearest_name(name);
        let message = match &suggestion {
            Some(close) => format!("`{name}` is not bound here; did you mean `{close}`?"),
            None => format!("`{name}` is not bound here"),
        };
        let mut diagnostic = Diagnostic::error(Code::Name, span.clone(), message).with_rule("E110");
        if let Some(close) = suggestion {
            diagnostic = diagnostic.with_fix(span.clone(), close);
        }
        self.diagnostics.push(diagnostic);
        typed(Type::Error, ExprKind::Error)
    }

    pub(crate) fn list(&mut self, items: &[ast::Expr], span: &Span) -> TypedExpr {
        let mut element: Option<Type> = None;
        let mut typed = Vec::new();
        for item in items {
            let value = self.infer(item);
            self.reject_writes(&value, "a list element");
            element = Some(match element {
                None => value.ty.clone(),
                Some(existing) => self.join_element(&existing, &value, span),
            });
            typed.push(value);
        }
        TypedExpr {
            ty: Type::List(Box::new(element.unwrap_or_else(|| self.fresh()))),
            kind: ExprKind::List(typed),
            effects: EffectRow::empty(),
            span: span.clone(),
        }
    }

    pub(crate) fn if_expr(&mut self, branch: &ast::IfExpr) -> TypedExpr {
        self.if_expr_joining(branch, false).0
    }

    /// An `if` whose branches are statement lists of the body holding it: the two exits are
    /// joined into one version per local either branch replaced.
    ///
    /// `joining` is what tells the walk that the branches act on the enclosing frame — a
    /// block read there keeps the frame instead of opening one — and the statements that join
    /// it are returned beside the value, because they belong in the enclosing statement list.
    pub(crate) fn if_expr_joining(
        &mut self,
        branch: &ast::IfExpr,
        joining: bool,
    ) -> (TypedExpr, Vec<Statement>) {
        let condition = self.infer(&branch.condition);
        let dynamic = condition.ty.is_any()
            || matches!(condition.ty, Type::Dynamic(_))
            || condition.ty.is_error();
        if !dynamic {
            self.require(&condition, &Type::Bool);
        } else {
            self.gradual();
        }
        // Both branches are checked in the same environment; a binding inside one branch is
        // not visible in the other, which a push/pop pair would enforce. The branches of a
        // module body carry statements, not bindings, so the environment is shared here.
        let pre = joining.then(|| self.frames.last().cloned()).flatten();
        self.shares_frame = joining;
        let then_branch = self.infer(&branch.then_branch);
        let then_frame = if pre.is_some() {
            self.frames.last().cloned()
        } else {
            None
        };
        if let Some(pre) = &pre
            && let Some(frame) = self.frames.last_mut()
        {
            // The `else` side starts where the `if` did, so the versions the `then` side left
            // do not reach it.
            *frame = pre.clone();
        }
        self.shares_frame = joining;
        // `else if` is a branch of its own, so it joins the versions it leaves before this one
        // does; what this `if` reads on that side is where the chain ended.
        let mut inner_joins = Vec::new();
        let else_branch = branch.else_branch.as_ref().map(|other| match &other.kind {
            ast::ExprKind::If(inner) if joining => {
                let (value, joins) = self.if_expr_joining(inner, true);
                inner_joins = joins;
                value
            }
            _ => self.infer(other),
        });
        // A branch that is not a block never consumes the flag; leaving it set would make the
        // next block of the body share the frame instead of opening one.
        self.shares_frame = false;
        let exits = match (pre.as_ref(), then_frame.as_ref()) {
            (Some(pre), Some(then_frame)) => {
                let else_frame = self.frames.last().cloned().unwrap_or_else(|| pre.clone());
                self.join_versions(
                    &condition,
                    pre,
                    then_frame,
                    &else_frame,
                    &then_branch,
                    else_branch.as_ref(),
                )
            }
            _ => Vec::new(),
        };
        // A chain joins from its end inwards, so the binds of the `else if` come first.
        let mut joins = inner_joins;
        joins.extend(exits);
        let ty = match &else_branch {
            None => Type::Unit,
            Some(other) => {
                let joined = nxl_core::join_types(&then_branch.ty, &other.ty);
                if joined.is_any() && !then_branch.ty.is_any() && !other.ty.is_any() {
                    self.gradual();
                }
                joined
            }
        };
        let ty = if dynamic && !ty.is_error() {
            match ty {
                Type::Unit => Type::Unit,
                other => Type::Dynamic(Box::new(other.unstage())),
            }
        } else {
            ty
        };
        let value = TypedExpr {
            ty,
            kind: ExprKind::If {
                condition: Box::new(condition),
                then_branch: Box::new(then_branch),
                else_branch: else_branch.map(Box::new),
            },
            effects: EffectRow::empty(),
            span: Span::builtin(),
        };
        (value, joins)
    }

    pub(crate) fn for_expr(&mut self, loop_expr: &ast::ForExpr, span: &Span) -> TypedExpr {
        let iterable = self.infer(&loop_expr.iterable);
        let element = match iterable.ty.clone() {
            Type::List(element) => *element,
            Type::Any => {
                self.gradual();
                Type::Any
            }
            other => {
                self.error(
                    Code::Type,
                    loop_expr.iterable.span.clone(),
                    format!("`for` walks a list, not {other}"),
                );
                Type::Error
            }
        };
        // Every name the pattern binds reads its own path out of the element, so a loop
        // over records or pairs binds what the pattern wrote rather than only the first
        // name.
        let bindings = self.pattern_bindings(&loop_expr.pattern, &element);
        self.env.push_at(Some(span));
        for binding in &bindings {
            self.env.bind_parameter_at(
                binding.name.clone(),
                binding.ty.clone(),
                &binding.span,
                crate::core::BindingKind::For,
            );
        }
        let body = self.infer(&loop_expr.body);
        self.env.pop();
        let ty = match body.ty.clone() {
            Type::Unit => Type::Unit,
            other => Type::List(Box::new(other)),
        };
        TypedExpr {
            ty,
            kind: ExprKind::For {
                bindings,
                iterable: Box::new(iterable),
                body: Box::new(body),
            },
            effects: EffectRow::empty(),
            span: Span::builtin(),
        }
    }

    pub(crate) fn block_expr(&mut self, block: &ast::BlockExpr) -> TypedExpr {
        self.env.push_at(Some(&block.span));
        // A `let` of the block is a binding of the block, so the block is a frame of its own —
        // unless it is the branch of an `if` in statement position, where the items act on the
        // body holding the `if`. The flag is consumed here, so a block nested inside the
        // branch opens a frame again.
        let shared = std::mem::take(&mut self.shares_frame);
        let mut statements = Vec::new();
        if shared {
            self.body_in_frame(&block.items, &mut statements);
        } else {
            self.body(&block.items, &mut statements);
        }
        let value = block.tail.as_ref().map(|tail| self.infer(tail));
        self.env.pop();
        let ty = match &value {
            Some(value) => value.ty.clone(),
            None => Type::Unit,
        };
        // What the block performs, statement by statement, so a lambda's row says what its
        // body does: a write acts on the configuration, an `assert` becomes a runtime check
        // (`Fail`), and an entry that `before`/`after` orders joins a poset (`Order`) beside
        // the write it makes. A block of bindings performs nothing, so a lambda whose body
        // declares locals stays a plain function of its arguments.
        let mut effects = EffectRow::empty();
        for statement in &statements {
            let performed = match statement {
                Statement::Emit { order, .. } if order.is_some() => {
                    EffectRow::of([Effect::Config, Effect::Order])
                }
                Statement::Emit { .. } | Statement::Opaque { .. } => {
                    EffectRow::of([Effect::Config])
                }
                Statement::Assert { .. } => EffectRow::of([Effect::Fail]),
                _ => continue,
            };
            effects = effects.union(&performed);
        }
        TypedExpr {
            ty,
            kind: ExprKind::Block {
                body: Box::new(TypedBlock {
                    statements,
                    value: value.map(Box::new),
                }),
            },
            effects,
            span: block.span.clone(),
        }
    }

    pub(crate) fn using(&mut self, scope: &ast::Expr, body: &ast::Expr) -> TypedExpr {
        let scope = self.infer(scope);
        let previous = self.env.using_scope.take();
        self.env.using_scope = Some(Box::new(scope));
        let body = self.infer(body);
        self.env.using_scope = previous;
        body
    }

    pub(crate) fn match_expr(&mut self, matched: &ast::MatchExpr) -> TypedExpr {
        let scrutinee = self.infer(&matched.scrutinee);
        let variants = match &scrutinee.ty {
            Type::Variant(members) => members.clone(),
            // `match` dispatches on the members a variant names. A value from the gradual
            // boundary has none the checker can see, so every arm would read as one that binds
            // the whole value and the first would win: the annotation is what says which
            // members to dispatch on, so it is asked for here.
            Type::Any | Type::Dynamic(_) => {
                self.error(
                    Code::Type,
                    matched.scrutinee.span.clone(),
                    format!(
                        "`match` needs a variant, found {}: a value from the dynamic boundary \
                         has no members to dispatch on, so write `:: <variant type>` where it \
                         is read",
                        scrutinee.ty
                    ),
                );
                Vec::new()
            }
            other => {
                self.error(
                    Code::Type,
                    matched.scrutinee.span.clone(),
                    format!("`match` needs a variant, found {other}"),
                );
                Vec::new()
            }
        };
        let mut arms = Vec::new();
        let mut result: Option<Type> = None;
        for arm in &matched.arms {
            let shape = self.arm_shape(&arm.pattern, &variants, &scrutinee.ty);
            let bindings = match &shape {
                PatternShape::Variant { bindings, .. } | PatternShape::Wildcard { bindings } => {
                    bindings.clone()
                }
                PatternShape::Error => Vec::new(),
            };
            self.env.push_at(Some(&arm.span));
            // A payload's fields are lexical bindings: `postgres({ port })` reads the
            // payload's `port`, not an option of the module that happens to share the name.
            for binding in &bindings {
                self.env.bind_parameter_at(
                    binding.name.clone(),
                    binding.ty.clone(),
                    &binding.span,
                    binding.kind,
                );
            }
            let body = self.infer(&arm.body);
            self.env.pop();
            result = Some(match result {
                None => body.ty.clone(),
                Some(existing) => match self.unify_types(&existing, &body.ty) {
                    Ok(_) => self.zonk(&existing),
                    Err(_) => Type::Any,
                },
            });
            arms.push(Arm {
                pattern: shape,
                body,
                span: arm.span.clone(),
            });
        }
        // A variant match must name every member; a missing one is a runtime failure in Nix,
        // so the checker reports it here instead.
        for member in &variants {
            let covered = arms.iter().any(|arm| match &arm.pattern {
                PatternShape::Variant { name, .. } => *name == member.name.0,
                PatternShape::Wildcard { .. } => true,
                PatternShape::Error => true,
            });
            if !covered {
                self.error(
                    // The rule is coverage, not a mismatch: a reader looks for it under the
                    // exhaustiveness sentence, which `nxl explain type` describes.
                    Code::Type,
                    matched.scrutinee.span.clone(),
                    format!("`match` does not cover `{}`", member.name),
                );
            }
        }
        TypedExpr {
            ty: match scrutinee.ty {
                Type::Dynamic(_) => Type::Dynamic(Box::new(result.unwrap_or(Type::Any))),
                _ => result.unwrap_or(Type::Error),
            },
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            effects: EffectRow::empty(),
            span: matched.scrutinee.span.clone(),
        }
    }
}
