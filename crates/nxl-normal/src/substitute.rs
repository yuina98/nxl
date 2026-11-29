//! Substituting a name into an expression, for a `for` unrolled at compile time.

use nxl_core::unit::{Path, Segment};
use nxl_elab::core::{
    Arm, Binary, Binding, ExprKind, Field, ParamShape, Part, Statement, TypedExpr,
};

use crate::merge::join_expressions;

/// Replaces one local name with a value, for a `for` unrolled at compile time.
///
/// The walk covers every shape a loop body can hold: a field read, an interpolation, a call,
/// a nested block. A binding the body itself shadows keeps its own meaning.
pub(crate) fn substitute_local(expr: &TypedExpr, name: &str, value: &TypedExpr) -> TypedExpr {
    let with = |kind: ExprKind| TypedExpr {
        ty: expr.ty.clone(),
        kind,
        effects: expr.effects.clone(),
        span: expr.span.clone(),
    };
    let under = |inner: &TypedExpr| substitute_local(inner, name, value);
    match &expr.kind {
        ExprKind::Local { name: bound, .. } if bound == name => value.clone(),
        ExprKind::Str(parts) => with(ExprKind::Str(
            parts
                .iter()
                .map(|part| Part {
                    text: part.text.clone(),
                    value: part.value.as_ref().map(under),
                })
                .collect(),
        )),
        ExprKind::FromScope { scope, name: read } => with(ExprKind::FromScope {
            scope: Box::new(under(scope)),
            name: read.clone(),
        }),
        ExprKind::Record(fields) => with(ExprKind::Record(
            fields
                .iter()
                .map(|field| Field {
                    name: field.name.clone(),
                    dynamic_name: field
                        .dynamic_name
                        .as_ref()
                        .map(|inner| Box::new(under(inner))),
                    value: under(&field.value),
                    punned: field.punned,
                })
                .collect(),
        )),
        ExprKind::List(items) => with(ExprKind::List(items.iter().map(under).collect())),
        ExprKind::Lambda { params, body } => with(ExprKind::Lambda {
            params: params
                .iter()
                .map(|param| ParamShape {
                    bindings: param
                        .bindings
                        .iter()
                        .map(|binding| Binding {
                            name: binding.name.clone(),
                            path: binding.path.clone(),
                            default: binding.default.as_ref().map(|inner| Box::new(under(inner))),
                            ty: binding.ty.clone(),
                            span: binding.span.clone(),
                            kind: binding.kind,
                        })
                        .collect(),
                    ty: param.ty.clone(),
                    record: param.record,
                    rest: param.rest,
                    list: param.list,
                })
                .collect(),
            body: Box::new(under(body)),
        }),
        ExprKind::Call { callee, arguments } => with(ExprKind::Call {
            callee: Box::new(under(callee)),
            arguments: arguments.iter().map(under).collect(),
        }),
        ExprKind::Field {
            base,
            name: read,
            dynamic,
        } => with(ExprKind::Field {
            base: Box::new(under(base)),
            name: read.clone(),
            dynamic: dynamic.as_ref().map(|inner| Box::new(under(inner))),
        }),
        ExprKind::Index { base, index } => with(ExprKind::Index {
            base: Box::new(under(base)),
            index: Box::new(under(index)),
        }),
        ExprKind::Binary { op, left, right } => with(ExprKind::Binary {
            op: *op,
            left: Box::new(under(left)),
            right: Box::new(under(right)),
        }),
        ExprKind::Unary { op, operand } => with(ExprKind::Unary {
            op: *op,
            operand: Box::new(under(operand)),
        }),
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => with(ExprKind::If {
            condition: Box::new(under(condition)),
            then_branch: Box::new(under(then_branch)),
            else_branch: else_branch.as_ref().map(|inner| Box::new(under(inner))),
        }),
        ExprKind::Match { scrutinee, arms } => with(ExprKind::Match {
            scrutinee: Box::new(under(scrutinee)),
            arms: arms
                .iter()
                .map(|arm| Arm {
                    pattern: arm.pattern.clone(),
                    body: under(&arm.body),
                    span: arm.span.clone(),
                })
                .collect(),
        }),
        ExprKind::For {
            bindings,
            iterable,
            body,
        } => with(ExprKind::For {
            bindings: bindings
                .iter()
                .map(|binding| Binding {
                    name: binding.name.clone(),
                    path: binding.path.clone(),
                    default: binding.default.as_ref().map(|inner| Box::new(under(inner))),
                    ty: binding.ty.clone(),
                    span: binding.span.clone(),
                    kind: binding.kind,
                })
                .collect(),
            iterable: Box::new(under(iterable)),
            // An inner loop that binds the same name keeps its own.
            body: if bindings.iter().any(|binding| binding.name == *name) {
                body.clone()
            } else {
                Box::new(under(body))
            },
        }),
        ExprKind::Block { body } => with(ExprKind::Block {
            body: Box::new(nxl_elab::core::TypedBlock {
                statements: body
                    .statements
                    .iter()
                    .map(|statement| substitute_statement(statement, name, value))
                    .collect(),
                value: body.value.as_ref().map(|inner| Box::new(under(inner))),
            }),
        }),
        ExprKind::HasAttr { base, path } => with(ExprKind::HasAttr {
            base: Box::new(under(base)),
            path: path
                .iter()
                .map(|(segment, computed)| {
                    (
                        segment.clone(),
                        computed.as_ref().map(|inner| Box::new(under(inner))),
                    )
                })
                .collect(),
        }),
        ExprKind::Pipe { init, steps } => with(ExprKind::Pipe {
            init: Box::new(under(init)),
            steps: steps.iter().map(under).collect(),
        }),
        ExprKind::Coerce {
            value: inner,
            contract,
        } => with(ExprKind::Coerce {
            value: Box::new(under(inner)),
            contract: contract.clone(),
        }),
        ExprKind::Check {
            left,
            right,
            message,
        } => with(ExprKind::Check {
            left: Box::new(under(left)),
            right: Box::new(under(right)),
            message: message.clone(),
        }),
        // A body a constructor states is lowered as its own unit, so a loop's name stops at
        // it, the same as it does at a package written as a value.
        ExprKind::Host(_) | ExprKind::Env(_) | ExprKind::Package(_) => expr.clone(),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Path(_)
        | ExprKind::ImportModule { .. }
        | ExprKind::ImportNix { .. }
        | ExprKind::Local { .. }
        | ExprKind::Ambient(_)
        | ExprKind::Option(_)
        | ExprKind::Error => expr.clone(),
    }
}

/// Renames every computed key in a tree by a suffix, so two elements of one loop write two
/// attributes: the tree keys a dynamic segment by its label, and the label is the written
/// text, which every element shares.
pub(crate) fn with_key_suffix(expr: TypedExpr, suffix: &str) -> TypedExpr {
    fn segments(path: &[Segment], suffix: &str) -> Vec<Segment> {
        path.iter()
            .map(|segment| match segment {
                Segment::Dynamic(label) => Segment::Dynamic(format!("{label}{suffix}")),
                other => other.clone(),
            })
            .collect()
    }
    fn statement(statement: &Statement, suffix: &str) -> Statement {
        match statement {
            Statement::Emit {
                path: written,
                dynamic,
                value,
                append,
                order,
                span,
            } => Statement::Emit {
                append: *append,
                order: order.clone(),
                path: segments(written, suffix),
                dynamic: dynamic
                    .iter()
                    .map(|(label, key)| {
                        (
                            format!("{label}{suffix}"),
                            with_key_suffix(key.clone(), suffix),
                        )
                    })
                    .collect(),
                value: with_key_suffix(value.clone(), suffix),
                span: span.clone(),
            },
            other => other.clone(),
        }
    }
    let kind = match &expr.kind {
        ExprKind::Block { body } => ExprKind::Block {
            body: Box::new(nxl_elab::core::TypedBlock {
                statements: body
                    .statements
                    .iter()
                    .map(|inner| statement(inner, suffix))
                    .collect(),
                value: body
                    .value
                    .as_ref()
                    .map(|inner| Box::new(with_key_suffix((**inner).clone(), suffix))),
            }),
        },
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => ExprKind::If {
            condition: Box::new(with_key_suffix((**condition).clone(), suffix)),
            then_branch: Box::new(with_key_suffix((**then_branch).clone(), suffix)),
            else_branch: else_branch
                .as_ref()
                .map(|inner| Box::new(with_key_suffix((**inner).clone(), suffix))),
        },
        other => other.clone(),
    };
    TypedExpr {
        ty: expr.ty,
        kind,
        effects: expr.effects,
        span: expr.span,
    }
}

/// One statement of a loop body, with the binding replaced.
fn substitute_statement(statement: &Statement, name: &str, value: &TypedExpr) -> Statement {
    match statement {
        Statement::Emit {
            path,
            dynamic,
            value: written,
            append,
            order,
            span,
        } => Statement::Emit {
            append: *append,
            order: order.clone(),
            path: path.clone(),
            // A computed key reads the loop's binding too: `"${entry.name}-proxy"` differs
            // per element.
            dynamic: dynamic
                .iter()
                .map(|(label, key)| (label.clone(), substitute_local(key, name, value)))
                .collect(),
            value: substitute_local(written, name, value),
            span: span.clone(),
        },
        Statement::Assert {
            condition,
            message,
            span,
        } => Statement::Assert {
            condition: substitute_local(condition, name, value),
            message: message
                .as_ref()
                .map(|message| substitute_local(message, name, value)),
            span: span.clone(),
        },
        Statement::Expr(inner) => Statement::Expr(substitute_local(inner, name, value)),
        Statement::Let {
            names,
            value: bound,
            ty,
            span,
        } => Statement::Let {
            names: names.clone(),
            ty: ty.clone(),
            value: substitute_local(bound, name, value),
            span: span.clone(),
        },
        Statement::Bind {
            target,
            value: bound,
            ty,
            span,
        } => Statement::Bind {
            target: target.clone(),
            ty: ty.clone(),
            value: substitute_local(bound, name, value),
            span: span.clone(),
        },
        other => other.clone(),
    }
}

/// Joins two writes at one path, where the second was written with `+=`.
///
/// A list concatenates and a record merges, as `+=` means for those; a scalar has no such
/// operator, so a string is concatenated with `+` and anything else keeps the plain join.
pub(crate) fn append_expressions(
    left: &TypedExpr,
    right: &TypedExpr,
    append: bool,
    path: &Path,
) -> TypedExpr {
    let plain = || join_expressions(left, right, path);
    if !append {
        return plain();
    }
    match (&left.kind, &right.kind) {
        (ExprKind::List(_), _) | (_, ExprKind::List(_)) => plain(),
        (ExprKind::Record(_), ExprKind::Record(_)) => plain(),
        _ => TypedExpr {
            ty: left.ty.clone(),
            kind: ExprKind::Binary {
                op: Binary::Add,
                left: Box::new(left.clone()),
                right: Box::new(right.clone()),
            },
            effects: left.effects.union(&right.effects),
            span: left.span.clone(),
        },
    }
}
