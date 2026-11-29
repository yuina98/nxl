//! Pattern destructuring and the shape a `match` arm reduces to.
//!
//! A pattern binds names to reads out of the value it destructures; recording the path with
//! the binding is what lets the lowering read the field the pattern named without matching
//! on shapes again.

use super::string_path::render_string;
use super::*;

/// Where a pattern was written, whichever shape it has.
pub fn pattern_span(pattern: &ast::Pattern) -> Span {
    match pattern {
        ast::Pattern::Ident { span, .. }
        | ast::Pattern::Applied { span, .. }
        | ast::Pattern::Record { span, .. }
        | ast::Pattern::List { span, .. }
        | ast::Pattern::Error { span } => span.clone(),
    }
}

/// The names a pattern binds, each with where it was written.
pub fn pattern_names_at(pattern: &ast::Pattern) -> Vec<(String, Span)> {
    match pattern {
        ast::Pattern::Ident { name, span } => vec![(name.clone(), span.clone())],
        ast::Pattern::Record { fields, .. } | ast::Pattern::List { fields, .. } => fields
            .iter()
            .filter_map(|field| field.name.clone().map(|name| (name, field.span.clone())))
            .collect(),
        ast::Pattern::Applied { payload, .. } => pattern_names_at(payload),
        ast::Pattern::Error { .. } => Vec::new(),
    }
}

/// The names a pattern binds.
pub fn pattern_names(pattern: &ast::Pattern) -> Vec<String> {
    match pattern {
        ast::Pattern::Ident { name, .. } => vec![name.clone()],
        ast::Pattern::Record { fields, .. } | ast::Pattern::List { fields, .. } => fields
            .iter()
            .filter_map(|field| field.name.clone())
            .collect(),
        ast::Pattern::Applied { payload, .. } => pattern_names(payload),
        ast::Pattern::Error { .. } => Vec::new(),
    }
}

/// A value read through the path a destructuring bound a name to: fields and positions,
/// in the order the pattern wrote them.
pub fn projected(value: &TypedExpr, path: &[Step]) -> TypedExpr {
    let mut base = value.clone();
    for step in path {
        let span = base.span.clone();
        base = match step {
            Step::Field(name) => TypedExpr {
                ty: Type::Any,
                kind: ExprKind::Field {
                    base: Box::new(base),
                    name: name.clone(),
                    dynamic: None,
                },
                effects: EffectRow::empty(),
                span,
            },
            Step::Index(index) => {
                let at = TypedExpr {
                    ty: Type::Int,
                    kind: ExprKind::Int(*index),
                    effects: EffectRow::empty(),
                    span: span.clone(),
                };
                TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Index {
                        base: Box::new(base),
                        index: Box::new(at),
                    },
                    effects: EffectRow::empty(),
                    span,
                }
            }
        };
    }
    base
}

/// The read a binding makes, with the fallback its field wrote around it.
pub fn with_default(value: TypedExpr, default: Option<&TypedExpr>) -> TypedExpr {
    let Some(default) = default else {
        return value;
    };
    TypedExpr {
        ty: value.ty.clone(),
        kind: ExprKind::Binary {
            op: Binary::Coalesce,
            left: Box::new(value.clone()),
            right: Box::new(default.clone()),
        },
        effects: EffectRow::empty(),
        span: value.span,
    }
}

/// A name for a computed key: the expression written out in the few shapes a path segment
/// takes. An expression with no readable shape falls back to its position, which keeps two
/// such keys apart rather than merging them by accident.
pub(crate) fn label_of(expr: &TypedExpr) -> String {
    match &expr.kind {
        ExprKind::Local { name, .. } | ExprKind::Ambient(name) => name.clone(),
        ExprKind::Option(path) if path.is_empty() => "cfg".to_string(),
        ExprKind::Option(path) => format!("cfg.{path}"),
        ExprKind::Field {
            base,
            name,
            dynamic,
        } => {
            let base = label_of(base);
            match dynamic {
                Some(_) => format!("{base}.{name}[computed]"),
                None => format!("{base}.{name}"),
            }
        }
        ExprKind::Str(parts) => render_string(parts),
        ExprKind::FromScope { scope, name } => format!("{}.{name}", label_of(scope)),
        _ => format!("<{}>", expr.span.start),
    }
}

impl Elaborator<'_> {
    /// The names a pattern binds, each with the reads that reach it from the matched value.
    /// `ty` is the type of that value: a read the type cannot answer for stays `Any`, and one
    /// the type contradicts is reported.
    pub(crate) fn pattern_bindings(&mut self, pattern: &ast::Pattern, ty: &Type) -> Vec<Binding> {
        let mut bindings = Vec::new();
        self.bind_into(pattern, ty, &mut Vec::new(), &mut bindings);
        bindings
    }

    pub(crate) fn bind_into(
        &mut self,
        pattern: &ast::Pattern,
        ty: &Type,
        path: &mut Vec<Step>,
        out: &mut Vec<Binding>,
    ) {
        match pattern {
            ast::Pattern::Ident { name, span } => {
                if name != "_" {
                    out.push(Binding {
                        name: name.clone(),
                        path: path.clone(),
                        default: None,
                        ty: ty.clone(),
                        span: span.clone(),
                        kind: crate::core::BindingKind::Parameter,
                    });
                }
            }
            ast::Pattern::Record { fields, .. } => {
                for field in fields {
                    let Some(name) = &field.name else { continue };
                    let step = Step::Field(name.clone());
                    self.bind_field(field, step, ty, path, out);
                }
            }
            ast::Pattern::List { fields, .. } => {
                for (index, field) in fields.iter().enumerate() {
                    self.bind_field(field, Step::Index(index as i64), ty, path, out);
                }
            }
            // Only a `match` arm matches a member: there the payload is the value the arm
            // was chosen for, and elsewhere a pattern has no member to test.
            ast::Pattern::Applied { name, span, .. } => self.error_rule(
                Code::Structure,
                "E0436",
                span.clone(),
                format!(
                    "`{name}(…)` names a variant member, which only a `match` arm matches: a \
                     value cannot be destructured by constructor here"
                ),
            ),
            ast::Pattern::Error { .. } => {}
        }
    }

    /// One field of a record or list pattern: the name it binds at `step`, or the deeper
    /// pattern it hands that read to.
    pub(crate) fn bind_field(
        &mut self,
        field: &ast::PatternField,
        step: Step,
        container: &Type,
        path: &mut Vec<Step>,
        out: &mut Vec<Binding>,
    ) {
        let Some(name) = &field.name else { return };
        // A position has nothing to fall back to: a list shorter than the pattern is a
        // mistake in the value, not a missing field a default could stand in for.
        let positional = matches!(step, Step::Index(_));
        if field.default.is_some() && positional {
            self.error(
                Code::Type,
                field.span.clone(),
                "a default belongs to a field: a list pattern binds by position, where the \
                 value is either there or the list is too short"
                    .to_string(),
            );
        }
        let read = self.read_type(container, &step, &field.span);
        path.push(step);
        match &field.sub {
            None if name == "_" => {}
            None => out.push(Binding {
                name: name.clone(),
                path: path.clone(),
                default: field
                    .default
                    .as_ref()
                    .filter(|_| !positional)
                    .map(|default| Box::new(self.infer(default))),
                ty: read,
                span: field.span.clone(),
                kind: crate::core::BindingKind::Field,
            }),
            // The grammar writes either a default or a deeper pattern, never both: a field
            // that binds deeper has no place to fall back to.
            Some(sub) => self.bind_into(sub, &read, path, out),
        }
        path.pop();
    }

    /// The type a read out of `base` has. A pattern and a value that disagree are reported,
    /// because the alternative is a selection the target language runs and fails.
    pub(crate) fn read_type(&mut self, base: &Type, step: &Step, span: &Span) -> Type {
        let base = base.unstage_ref();
        match (base, step) {
            (Type::Any, _) | (Type::Variable(_), _) => {
                self.gradual();
                Type::Any
            }
            (Type::Error, _) => Type::Error,
            (Type::Record(row), Step::Field(name)) => match row.get(&Label::new(name.clone())) {
                Some(ty) => ty.clone(),
                None => match self.tail_field(base, &Label::new(name.clone())) {
                    Some(ty) => ty,
                    None if row.rest.is_some() => {
                        self.gradual();
                        Type::Any
                    }
                    None => {
                        let members = row
                            .fields
                            .keys()
                            .map(|label| format!("`{label}`"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        self.error(
                            Code::Type,
                            span.clone(),
                            format!(
                                "the record has no field `{name}`: it has {}: a pattern cannot \
                                     bind a field the type does not carry",
                                if members.is_empty() {
                                    "nothing".to_string()
                                } else {
                                    members
                                }
                            ),
                        );
                        Type::Error
                    }
                },
            },
            (Type::List(element), Step::Index(_)) => (**element).clone(),
            (other, Step::Field(name)) => {
                self.error(
                    Code::Type,
                    span.clone(),
                    format!(
                        "a record pattern reads `{name}` as a field, but the value is {other}: \
                         a field is read from a record"
                    ),
                );
                Type::Error
            }
            (other, Step::Index(_)) => {
                self.error(
                    Code::Type,
                    span.clone(),
                    format!(
                        "a list pattern binds by position, but the value is {other}: a position \
                         is read from a list"
                    ),
                );
                Type::Error
            }
        }
    }

    /// A match arm's pattern, reduced to the member it names and the names it binds. The
    /// payload's fields are read through the member's payload type, so a nested or renamed
    /// field keeps its own type.
    pub(crate) fn arm_shape(
        &mut self,
        pattern: &ast::Pattern,
        variants: &[nxl_core::VariantMember],
        scrutinee: &Type,
    ) -> PatternShape {
        match pattern {
            ast::Pattern::Ident { name, span } => {
                // `sqlite => …` names a member when the scrutinee has one by that name;
                // otherwise it binds the whole value.
                if name != "_" && variants.iter().any(|member| member.name.0 == *name) {
                    PatternShape::Variant {
                        name: name.clone(),
                        bindings: Vec::new(),
                    }
                } else if name == "_" {
                    PatternShape::Wildcard {
                        bindings: Vec::new(),
                    }
                } else {
                    PatternShape::Wildcard {
                        bindings: vec![Binding {
                            name: name.clone(),
                            path: Vec::new(),
                            default: None,
                            ty: scrutinee.clone(),
                            span: span.clone(),
                            kind: crate::core::BindingKind::Field,
                        }],
                    }
                }
            }
            ast::Pattern::Applied { name, payload, .. } => {
                let payload_ty = variants
                    .iter()
                    .find(|member| member.name.0 == *name)
                    .and_then(|member| member.payload.clone())
                    .unwrap_or(Type::Any);
                // A record payload puts its fields beside the tag; every other payload is
                // written at `payload`, so its pattern reads from there.
                let mut bindings = self.pattern_bindings(payload, &payload_ty);
                if !matches!(payload_ty.unstage_ref(), Type::Record(_)) {
                    for binding in &mut bindings {
                        binding.path.insert(0, Step::Field("payload".into()));
                    }
                }
                PatternShape::Variant {
                    name: name.clone(),
                    bindings,
                }
            }
            ast::Pattern::Record { .. } | ast::Pattern::List { .. } => PatternShape::Wildcard {
                bindings: self.pattern_bindings(pattern, scrutinee),
            },
            ast::Pattern::Error { .. } => PatternShape::Error,
        }
    }
}
