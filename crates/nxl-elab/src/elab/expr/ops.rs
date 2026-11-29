//! The operator overloads: what an operator requires of its operands and what it produces.

use nxl_core::{Stage, Type};
use nxl_diagnostics::Code;
use nxl_syntax::ast;

use crate::elab::*;

impl Elaborator<'_> {
    pub(crate) fn join_element(&mut self, existing: &Type, value: &TypedExpr, span: &Span) -> Type {
        let joined = nxl_core::join_types(existing, &value.ty);
        if joined.is_any() && !existing.is_any() && !value.ty.is_any() {
            // The two shapes have no type in common, so the list is gradual from here on.
            self.gradual();
        }
        let _ = span;
        joined
    }

    pub(crate) fn binary(
        &mut self,
        op: ast::BinaryOp,
        left: &ast::Expr,
        right: &ast::Expr,
        span: &Span,
    ) -> TypedExpr {
        use ast::BinaryOp as Source;
        // `|>` is application with the arguments swapped: `a |> f` is `f(a)`.
        if op == Source::Pipe {
            return self.piped(left, right, span);
        }
        let left = self.infer(left);
        let right = self.infer(right);
        let (ty, op) = match op {
            Source::Pipe => unreachable!("handled above"),
            Source::Range => return Self::range_list(left, right, span),
            Source::Or | Source::And | Source::Coalesce => self.binary_logical(op, &left, &right),
            Source::Eq
            | Source::Ne
            | Source::Lt
            | Source::Le
            | Source::Gt
            | Source::Ge
            | Source::HasAttr => self.binary_comparison(op, &left, &right, span),
            Source::Add | Source::Sub | Source::Mul | Source::Div | Source::Concat => {
                self.binary_arithmetic(op, &left, &right, span)
            }
            Source::Mod => self.binary_mod(&left, &right, span),
            Source::Merge => (self.binary_merge(&left, &right, span), Binary::Merge),
        };
        TypedExpr {
            ty,
            kind: ExprKind::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        }
    }

    /// `a |> f` is `f(a)`: the pipe hands its left side in as the step's argument.
    fn piped(&mut self, left: &ast::Expr, right: &ast::Expr, span: &Span) -> TypedExpr {
        let init = self.infer(left);
        self.pipe(init, std::slice::from_ref(right), span)
    }

    /// `pipe value { f; g }` and a `|>` chain: the value handed through each step in turn.
    ///
    /// A chain nests one pipe inside the next, so the steps join the list the lowering writes;
    /// the two spellings are one node.
    pub(crate) fn pipe(&mut self, init: TypedExpr, steps: &[ast::Expr], span: &Span) -> TypedExpr {
        // `pipe x { }` hands nothing on: the value is the whole of it, and no `lib.pipe` is
        // written for a list with nothing in it.
        if steps.is_empty() {
            return init;
        }
        let TypedExpr {
            ty,
            kind,
            effects,
            span: written,
        } = init;
        let (init, mut walked) = match kind {
            ExprKind::Pipe { init, steps } => (init, steps),
            other => (
                Box::new(TypedExpr {
                    ty: ty.clone(),
                    kind: other,
                    effects,
                    span: written,
                }),
                Vec::new(),
            ),
        };
        let mut current = ty;
        for step in steps {
            let (value, next) = self.pipe_step(&current, step);
            current = next;
            walked.push(value);
        }
        TypedExpr {
            ty: current,
            kind: ExprKind::Pipe {
                init,
                steps: walked,
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        }
    }

    /// One step, given the type flowing into it: the value is the step's argument, and the
    /// type it produces flows on.
    ///
    /// A step that reads `_` takes the value through the placeholder instead, which is how a
    /// function whose data argument is not its last one is written —
    /// `builtins.elem(_, allowed)`.
    fn pipe_step(&mut self, current: &Type, step: &ast::Expr) -> (TypedExpr, Type) {
        // `_` is a parameter of this step alone, so a `pipe` written inside a step opens a
        // scope of its own and neither hands the other its value. It is declared at the step
        // it belongs to, which is the region an editor offers it in.
        self.env.push_at(Some(&step.span));
        self.env.bind_parameter_at(
            "_",
            current.clone(),
            &step.span,
            crate::core::BindingKind::PipeStep,
        );
        let placeholder = self.env.id("_");
        let value = self.infer(step);
        self.env.pop();
        if let Some(id) = placeholder
            && reads_local(&value, id)
        {
            let result = value.ty.clone();
            let param = ParamShape {
                bindings: vec![Binding {
                    name: "_".into(),
                    path: Vec::new(),
                    default: None,
                    ty: current.clone(),
                    span: step.span.clone(),
                    kind: crate::core::BindingKind::Parameter,
                }],
                ty: current.clone(),
                record: false,
                rest: false,
                list: false,
            };
            let effects = value.effects.clone();
            return (
                TypedExpr {
                    ty: Type::Function {
                        params: vec![(None, current.clone())],
                        result: Box::new(result.clone()),
                        effects,
                    },
                    kind: ExprKind::Lambda {
                        params: vec![param],
                        body: Box::new(value),
                    },
                    effects: EffectRow::empty(),
                    span: step.span.clone(),
                },
                result,
            );
        }
        match value.ty.clone() {
            Type::Function {
                params,
                result,
                effects,
            } => {
                if let Some((_, expected)) = params.first()
                    && let Err(reason) = self.unify_types(expected, current)
                {
                    self.error(
                        class_of(&reason),
                        step.span.clone(),
                        format!(
                            "this step takes {expected}, but {current} flows into it: {}",
                            describe(&reason)
                        ),
                    );
                }
                // A step applies one value, so a function of more parameters keeps the rest:
                // the next step supplies them, as a short call leaves them for the caller.
                let ty = if params.len() > 1 {
                    Type::Function {
                        params: params[1..].to_vec(),
                        result: result.clone(),
                        effects: effects.clone(),
                    }
                } else {
                    (*result).clone()
                };
                (value, ty)
            }
            // The step is a value read from somewhere the checker cannot see into, so what it
            // produces is gradual as well.
            Type::Any | Type::Variable(_) => {
                self.gradual();
                (value, Type::Any)
            }
            other => {
                self.error(
                    Code::Type,
                    step.span.clone(),
                    format!("a pipe step is a function from {current}, found {other}"),
                );
                (value, Type::Error)
            }
        }
    }

    /// `a..b` is a list: the target language has no range operator, so the call that produces
    /// it is written here rather than as a binary node.
    fn range_list(left: TypedExpr, right: TypedExpr, span: &Span) -> TypedExpr {
        TypedExpr {
            ty: Type::List(Box::new(Type::Int)),
            kind: ExprKind::Call {
                callee: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Field {
                        base: Box::new(TypedExpr {
                            ty: Type::Any,
                            kind: ExprKind::Ambient("builtins".into()),
                            effects: EffectRow::empty(),
                            span: span.clone(),
                        }),
                        name: "genList".into(),
                        dynamic: None,
                    },
                    effects: EffectRow::empty(),
                    span: span.clone(),
                }),
                arguments: vec![
                    TypedExpr {
                        ty: Type::Any,
                        kind: ExprKind::Lambda {
                            params: vec![ParamShape {
                                bindings: vec![Binding::plain("i")],
                                ty: Type::Int,
                                record: false,
                                rest: false,
                                list: false,
                            }],
                            body: Box::new(TypedExpr {
                                ty: Type::Int,
                                kind: ExprKind::Binary {
                                    op: Binary::Add,
                                    left: Box::new(left.clone()),
                                    right: Box::new(TypedExpr {
                                        ty: Type::Int,
                                        kind: ExprKind::Local {
                                            id: nxl_core::SymbolId(0),
                                            name: "i".into(),
                                        },
                                        effects: EffectRow::empty(),
                                        span: span.clone(),
                                    }),
                                },
                                effects: EffectRow::empty(),
                                span: span.clone(),
                            }),
                        },
                        effects: EffectRow::empty(),
                        span: span.clone(),
                    },
                    TypedExpr {
                        ty: Type::Int,
                        kind: ExprKind::Binary {
                            op: Binary::Add,
                            left: Box::new(TypedExpr {
                                ty: Type::Int,
                                kind: ExprKind::Binary {
                                    op: Binary::Sub,
                                    left: Box::new(right.clone()),
                                    right: Box::new(left.clone()),
                                },
                                effects: EffectRow::empty(),
                                span: span.clone(),
                            }),
                            right: Box::new(TypedExpr {
                                ty: Type::Int,
                                kind: ExprKind::Int(1),
                                effects: EffectRow::empty(),
                                span: span.clone(),
                            }),
                        },
                        effects: EffectRow::empty(),
                        span: span.clone(),
                    },
                ],
            },
            effects: left.effects.union(&right.effects),
            span: span.clone(),
        }
    }

    /// `or`, `and` and `??`: the value they produce is decided by the operands alone.
    fn binary_logical(
        &mut self,
        op: ast::BinaryOp,
        left: &TypedExpr,
        right: &TypedExpr,
    ) -> (Type, Binary) {
        use ast::BinaryOp as Source;
        match op {
            Source::Or | Source::And => {
                self.require(&left, &Type::Bool);
                self.require(&right, &Type::Bool);
                (
                    Type::Bool,
                    if op == Source::Or {
                        Binary::Or
                    } else {
                        Binary::And
                    },
                )
            }
            _ => {
                // `a ?? b` is `a` unless `a` is null, so the type is what `a` holds once its
                // optionality is stripped. `null` states nothing and a variable has yet to be
                // bound, so the default answers for both; `Dynamic` stays gradual.
                let ty = match left.ty.clone() {
                    Type::Optional(inner) => {
                        let right = right.ty.clone();
                        match self.unify_types(&inner, &right) {
                            Ok(outcome) => {
                                let solved =
                                    nxl_core::unify::substitute(&inner, &outcome.substitutions);
                                if matches!(solved, Type::Variable(_)) {
                                    nxl_core::unify::substitute(&right, &outcome.substitutions)
                                } else {
                                    solved
                                }
                            }
                            // The default need not share the value's type: `x ?? null` is
                            // how a missing `?T` is written.
                            Err(_) => *inner,
                        }
                    }
                    Type::Null | Type::Variable(_) => right.ty.clone(),
                    Type::Any => {
                        self.gradual();
                        Type::Any
                    }
                    // The fallback of a map entry is the entry the map did not have, so it
                    // holds the entry's type; `null` is how an absent value is written and
                    // needs no second type.
                    other
                        if self.selects_map_entry(left)
                            && !right.ty.is_any()
                            && !right.ty.is_error()
                            && !matches!(right.ty, Type::Null) =>
                    {
                        if let Err(reason) = self.unify_types(&other, &right.ty) {
                            self.error(
                                class_of(&reason),
                                right.span.clone(),
                                format!(
                                    "expected {other}, found {} ({})",
                                    right.ty,
                                    describe(&reason)
                                ),
                            );
                        }
                        other
                    }
                    other => other,
                };
                (ty, Binary::Coalesce)
            }
        }
    }

    /// Whether the expression selects an entry out of a map. A `??` fallback on such a
    /// selection is an entry of the same map, so its type is the entry's.
    fn selects_map_entry(&self, expr: &TypedExpr) -> bool {
        let base = match &expr.kind {
            ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => base,
            _ => return false,
        };
        matches!(self.zonk(&base.ty), Type::Map { .. })
    }

    /// `==`, `!=`, the four orderings and `?`: each states what comparing the two operands
    /// requires and answers with a `Bool`.
    fn binary_comparison(
        &mut self,
        op: ast::BinaryOp,
        left: &TypedExpr,
        right: &TypedExpr,
        span: &Span,
    ) -> (Type, Binary) {
        use ast::BinaryOp as Source;
        match op {
            Source::Eq | Source::Ne => {
                if let Err(reason) = self.unify_types(&left.ty, &right.ty) {
                    self.error(
                        class_of(&reason),
                        span.clone(),
                        format!(
                            "comparing {} with {} is a mismatch ({})",
                            left.ty,
                            right.ty,
                            describe(&reason)
                        ),
                    );
                }
                (
                    Type::Bool,
                    if op == Source::Eq {
                        Binary::Eq
                    } else {
                        Binary::Ne
                    },
                )
            }
            Source::Lt | Source::Le | Source::Gt | Source::Ge => {
                self.orderable(&left, &right, span);
                (
                    Type::Bool,
                    match op {
                        Source::Lt => Binary::Lt,
                        Source::Le => Binary::Le,
                        Source::Gt => Binary::Gt,
                        _ => Binary::Ge,
                    },
                )
            }
            _ => (Type::Bool, Binary::HasAttr),
        }
    }

    /// `mod`: the remainder of an integer division. The target language has no such operator,
    /// so the printer writes `a - (a / b) * b`; the result is an integer, which is what keeps
    /// the two readings apart — `/` over two integers is already a whole number.
    fn binary_mod(&mut self, left: &TypedExpr, right: &TypedExpr, span: &Span) -> (Type, Binary) {
        let ty = self.numeric(left, right, span);
        let dynamic = ty.stage() == Stage::Dynamic;
        let base = match ty.unstage_ref() {
            // A remainder is a fact about whole numbers: over floats the written arithmetic
            // would not reproduce the operands it started from.
            Type::Float => {
                self.error(
                    Code::Type,
                    span.clone(),
                    "`mod` needs two integers, not floats",
                );
                Type::Error
            }
            // An operand the elaboration could not decide, or one that is gradual, is left
            // alone rather than narrowed to `Int` here.
            Type::Error | Type::Any => ty.unstage_ref().clone(),
            // A remainder is an integer even when both operands are ports.
            _ => Type::Int,
        };
        let ty = if dynamic {
            Type::Dynamic(Box::new(base))
        } else {
            base
        };
        (ty, Binary::Mod)
    }

    /// `+`, `-`, `*`, `/` and `++`: what the operands add up to.
    fn binary_arithmetic(
        &mut self,
        op: ast::BinaryOp,
        left: &TypedExpr,
        right: &TypedExpr,
        span: &Span,
    ) -> (Type, Binary) {
        use ast::BinaryOp as Source;
        match op {
            // `+` is the target language's operator for numbers *and* for strings and
            // paths: `name + "-" + release` concatenates, and a path plus a string is a
            // path. Only `-`, `*` and `/` are arithmetic alone.
            Source::Add if matches!((&left.ty, &right.ty), (Type::Str, Type::Str)) => {
                (Type::Str, Binary::Add)
            }
            Source::Add
                if matches!(
                    (&left.ty, &right.ty),
                    (Type::Path, Type::Str) | (Type::Str, Type::Path) | (Type::Path, Type::Path)
                ) =>
            {
                (Type::Path, Binary::Add)
            }
            // An operand nothing has constrained yet takes the other side's type, and `+`
            // may then turn out to be concatenation: `p => p + "/x"` adds a string to a
            // string, not to a number.
            Source::Add => (self.additive(&left, &right, span), Binary::Add),
            Source::Sub | Source::Mul | Source::Div => (
                self.numeric(&left, &right, span),
                match op {
                    Source::Sub => Binary::Sub,
                    Source::Mul => Binary::Mul,
                    _ => Binary::Div,
                },
            ),
            _ => {
                // A parameter nothing has constrained yet takes its type from the other side:
                // `"#" ++ name` concatenates two strings rather than being an error about an
                // unknown operand, and `[ a ] ++ more` does the same with a list. Two open
                // operands become one variable, which a later use still fixes.
                let left_ty = self.concatenable(&left.ty, &right.ty);
                let right_ty = self.concatenable(&right.ty, &left.ty);
                let ty = match (left_ty.unstage_ref(), right_ty.unstage_ref()) {
                    (Type::Str, Type::Str) => Type::Str,
                    (Type::Dynamic(_), _) | (_, Type::Dynamic(_)) => {
                        Type::Dynamic(Box::new(Type::Any))
                    }
                    (Type::List(a), Type::List(_)) => {
                        Type::List(Box::new(self.join_element(a, &right, span)))
                    }
                    (Type::Any, _) | (_, Type::Any) => {
                        self.gradual();
                        Type::Any
                    }
                    (left, right) => {
                        self.error(
                            Code::Type,
                            span.clone(),
                            format!("`++` joins lists or strings, not {} and {}", left, right),
                        );
                        Type::Error
                    }
                };
                // `++` is Nix's list join; two strings are written there with `+`, which is
                // why the answer decides the operator and not only the type.
                let op = match ty {
                    Type::Str => Binary::Add,
                    _ => Binary::Concat,
                };
                (ty, op)
            }
        }
    }

    /// `&` merges two records, or a record and a map, into one row; between two units it is
    /// the join of what they write.
    fn binary_merge(&mut self, left: &TypedExpr, right: &TypedExpr, span: &Span) -> Type {
        let ty = match (&left.ty, &right.ty) {
            // A map is an attribute set too: merging one into a record is what a
            // `let settings = { … } & config.something` does.
            (Type::Map { val, .. }, Type::Record(_)) | (Type::Record(_), Type::Map { val, .. }) => {
                Type::Map {
                    key: Box::new(Type::Str),
                    val: val.clone(),
                }
            }
            (Type::Map { val: a, .. }, Type::Map { val: b, .. }) => Type::Map {
                key: Box::new(Type::Str),
                val: Box::new(match self.unify_types(a, b) {
                    Ok(_) => self.zonk(a),
                    Err(_) => Type::Any,
                }),
            },
            (Type::Record(a), Type::Record(b)) => {
                // `&` is the target language's `//`: one row whose labels are both sides' and
                // whose field a label both sides write is the right one's.
                let mut row = b.clone();
                for (label, field) in &a.fields {
                    row.fields
                        .entry(label.clone())
                        .or_insert_with(|| field.clone());
                }
                // The result has one tail, so one side's is kept: the side whose rest states
                // fields — a row variable or a record — and the right side when both do,
                // since it is the side whose labels the result takes. A rest of `Any` states
                // nothing, so it gives way to the other side's.
                let right_states = matches!(b.rest.as_deref(), Some(rest) if !rest.is_any());
                let kept = if right_states { b } else { a };
                row.rest = kept.rest.clone();
                // The tail stands for the fields the row does not name, so it may not hold
                // one the other side wrote: the row names that field now, and a tail that
                // held it too would read one label twice.
                if let Some(Type::Variable(id)) = row.rest.as_deref() {
                    let gained: Vec<nxl_core::Label> = row
                        .fields
                        .keys()
                        .filter(|label| !kept.fields.contains_key(*label))
                        .cloned()
                        .collect();
                    self.row_lacks
                        .extend(gained.into_iter().map(|label| (*id, label)));
                }
                Type::Record(row)
            }
            // Two units join: the writes of one beside the writes of the other, which is
            // what placing both means.
            (Type::Unit, Type::Unit) => Type::Unit,
            (Type::Any, _) | (_, Type::Any) => {
                self.gradual();
                Type::Any
            }
            _ => {
                self.error(
                    Code::Type,
                    span.clone(),
                    format!("`&` merges records, not {} and {}", left.ty, right.ty),
                );
                Type::Error
            }
        };
        ty
    }

    /// A value written where the target language reads one. A body that writes configuration
    /// has no value to stand for it — the lowering would drop the writes and leave `null` — so
    /// it is reported here, where the source position is still known.
    pub(super) fn reject_writes(&mut self, value: &TypedExpr, what: &str) {
        // A block that ends in a value is a local scope, so its `let`s are not writes; what
        // makes it a body is a write among its statements, or no value at all.
        let writes = value.ty == Type::Unit
            || matches!(&value.kind, ExprKind::Block { body }
                if body.statements.iter().any(|statement| matches!(statement, Statement::Emit { .. })));
        if !writes {
            return;
        }
        self.error_rule(
            Code::Type,
            "E0430",
            value.span.clone(),
            format!(
                "a body that writes configuration cannot stand for {what}: its writes belong \
                 where statements go"
            ),
        );
    }

    pub(crate) fn require(&mut self, value: &TypedExpr, expected: &Type) {
        if value.ty.is_any() || value.ty.is_error() {
            self.gradual();
            return;
        }
        if let Err(reason) = self.unify_types(expected, &value.ty) {
            let message = format!(
                "expected {expected}, found {} ({})",
                value.ty,
                describe(&reason)
            );
            self.error(Code::Type, value.span.clone(), message);
        }
    }

    /// One operand of `++`, after taking its type from the other side.
    ///
    /// An operand nothing has constrained yet is a variable, and `++` says what it is: the
    /// other side of a `++` that is a string or a list fixes it. Two open operands are made
    /// one variable, so a later use still decides between the two. A side that is neither of
    /// those leaves the variable open, which the caller reports as a mismatch.
    fn concatenable(&mut self, own: &Type, other: &Type) -> Type {
        let mut own = self.zonk(own);
        if !matches!(own.unstage_ref(), Type::Variable(_)) {
            return own;
        }
        let other = self.zonk(other);
        let target = match other.unstage_ref() {
            Type::Variable(_) | Type::Str | Type::List(_) => other.unstage_ref().clone(),
            _ => return own,
        };
        let open = own.unstage_ref().clone();
        let _ = self.unify_types(&open, &target);
        own = self.zonk(&own);
        own
    }

    /// `+`: two numbers add, and two pieces of text — a string and a string, a path and a
    /// string — concatenate.
    pub(crate) fn additive(&mut self, left: &TypedExpr, right: &TypedExpr, span: &Span) -> Type {
        self.arithmetic(left, right, span, true)
    }

    /// `-`, `*`, `/`: numbers only.
    pub(crate) fn numeric(&mut self, left: &TypedExpr, right: &TypedExpr, span: &Span) -> Type {
        self.arithmetic(left, right, span, false)
    }

    fn arithmetic(
        &mut self,
        left: &TypedExpr,
        right: &TypedExpr,
        span: &Span,
        additive: bool,
    ) -> Type {
        let dynamic = left.ty.stage() == Stage::Dynamic || right.ty.stage() == Stage::Dynamic;
        // A parameter nothing has constrained yet is a variable: it is bound to the other side,
        // or to `Int` when both are open. `+` decides afterwards whether that made it a number
        // or text; `-`, `*` and `/` only ever read it as a number.
        let mut left_owned = self.zonk(&left.ty);
        let mut right_owned = self.zonk(&right.ty);
        if matches!(left_owned.unstage_ref(), Type::Variable(_))
            || matches!(right_owned.unstage_ref(), Type::Variable(_))
        {
            let (a, b) = (
                left_owned.unstage_ref().clone(),
                right_owned.unstage_ref().clone(),
            );
            let _ = self.unify_types(&a, &b);
            left_owned = self.zonk(&left_owned);
            right_owned = self.zonk(&right_owned);
            if matches!(left_owned.unstage_ref(), Type::Variable(_)) {
                let open = left_owned.unstage_ref().clone();
                let _ = self.unify_types(&open, &Type::Int);
                left_owned = self.zonk(&left_owned);
                right_owned = self.zonk(&right_owned);
            }
        }
        let left_ty = left_owned.unstage_ref();
        let right_ty = right_owned.unstage_ref();
        let base = match (left_ty, right_ty) {
            (Type::Error, _) | (_, Type::Error) => Type::Error,
            (Type::Any, _) | (_, Type::Any) => {
                self.gradual();
                Type::Any
            }
            // A number added to a float is a float; an integer and a port are both integers.
            (Type::Float, _) | (_, Type::Float) => Type::Float,
            (Type::Int, Type::Int) | (Type::Int, Type::Port) | (Type::Port, Type::Int) => Type::Int,
            (Type::Port, Type::Port) => Type::Port,
            // `+` on two pieces of text is concatenation; the other operators have no such
            // reading, so they fall through to the report below.
            (Type::Str, Type::Str) if additive => Type::Str,
            (Type::Path, Type::Str) | (Type::Str, Type::Path) | (Type::Path, Type::Path)
                if additive =>
            {
                Type::Path
            }
            (a, b) => {
                self.error(
                    Code::Type,
                    span.clone(),
                    format!("arithmetic needs numbers, not {a} and {b}"),
                );
                Type::Error
            }
        };
        if dynamic {
            Type::Dynamic(Box::new(base))
        } else {
            base
        }
    }

    /// An ordering comparison holds between two numbers, two strings or two paths; Nix
    /// rejects anything else, so the checker says it here rather than at evaluation.
    pub(crate) fn orderable(&mut self, left: &TypedExpr, right: &TypedExpr, span: &Span) {
        if left.ty.stage() == Stage::Dynamic || right.ty.stage() == Stage::Dynamic {
            self.gradual();
            return;
        }
        let mut left_owned = self.zonk(&left.ty);
        let mut right_owned = self.zonk(&right.ty);
        if matches!(left_owned.unstage_ref(), Type::Variable(_))
            || matches!(right_owned.unstage_ref(), Type::Variable(_))
        {
            let (a, b) = (
                left_owned.unstage_ref().clone(),
                right_owned.unstage_ref().clone(),
            );
            let _ = self.unify_types(&a, &b);
            left_owned = self.zonk(&left_owned);
            right_owned = self.zonk(&right_owned);
            if matches!(left_owned.unstage_ref(), Type::Variable(_)) {
                let open = left_owned.unstage_ref().clone();
                let _ = self.unify_types(&open, &Type::Int);
                left_owned = self.zonk(&left_owned);
                right_owned = self.zonk(&right_owned);
            }
        }
        let left_ty = left_owned.unstage_ref();
        let right_ty = right_owned.unstage_ref();
        if matches!(left_ty, Type::Any | Type::Error) || matches!(right_ty, Type::Any | Type::Error)
        {
            self.gradual();
            return;
        }
        let number = |ty: &Type| matches!(ty, Type::Int | Type::Float | Type::Port);
        let ordered = (number(left_ty) && number(right_ty))
            || matches!(
                (left_ty, right_ty),
                (Type::Str, Type::Str) | (Type::Path, Type::Path)
            );
        if !ordered {
            self.error(
                Code::Type,
                span.clone(),
                format!(
                    "comparison needs two numbers or two strings, not {left_ty} and {right_ty}"
                ),
            );
        }
    }

    pub(crate) fn unary(&mut self, op: ast::UnaryOp, operand: &ast::Expr) -> TypedExpr {
        let operand = self.infer(operand);
        let (ty, op) = match op {
            ast::UnaryOp::Not => {
                self.require(&operand, &Type::Bool);
                (Type::Bool, Unary::Not)
            }
            ast::UnaryOp::Neg => {
                let ty = operand.ty.clone().unstage();
                (ty, Unary::Neg)
            }
        };
        TypedExpr {
            ty,
            kind: ExprKind::Unary {
                op,
                operand: Box::new(operand),
            },
            effects: EffectRow::empty(),
            span: Span::builtin(),
        }
    }
}

/// Whether a value reads one binding, which is how a step says it took the value through `_`.
fn reads_local(value: &TypedExpr, id: nxl_core::SymbolId) -> bool {
    crate::core::visit(
        value,
        &mut |expr| matches!(&expr.kind, ExprKind::Local { id: found, .. } if *found == id),
    )
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use nxl_core::Type;
    use nxl_syntax::{lower, parse};

    use super::*;
    use crate::TopItem;

    /// The items of a file of code, and the diagnostics it produced, rendered.
    fn elaborate(source: &str) -> (Vec<TopItem>, Vec<String>) {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
        let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("test.nxl")));
        let tree = Arc::new(lowered.file);
        let world = crate::World::build(tree.clone(), Path::new("test.nxl"), &crate::NoFiles);
        let elaborated = crate::elaborate(
            &tree,
            Path::new("test.nxl"),
            &crate::Summary::default(),
            &world,
            &nxl_lock::Lockfile::default(),
        );
        let messages = elaborated
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.render(source))
            .collect();
        (elaborated.items, messages)
    }

    /// The one value a file of a single expression holds.
    fn value_of(source: &str) -> TypedExpr {
        let (items, messages) = elaborate(source);
        assert!(messages.is_empty(), "unexpected diagnostics: {messages:#?}");
        match items.into_iter().next() {
            Some(TopItem::Value(value)) => value,
            other => panic!("the file is a value: {other:?}"),
        }
    }

    #[test]
    fn mod_is_a_remainder_and_the_type_of_two_integers() {
        let value = value_of("5 mod 2\n");
        assert_eq!(value.ty, Type::Int);
        assert!(
            matches!(
                value.kind,
                ExprKind::Binary {
                    op: Binary::Mod,
                    ..
                }
            ),
            "{:?}",
            value.kind
        );
    }

    #[test]
    fn mod_over_a_float_is_reported() {
        let (_, messages) = elaborate("5.0 mod 2\n");
        assert!(
            messages
                .iter()
                .any(|message| message.contains("E3") && message.contains("`mod`")),
            "expected the floats to be named in {messages:#?}"
        );
    }
}
