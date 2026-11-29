//! The names an expression reads from its surroundings.
//!
//! A generated file has no free variables: every name the body reads but does not bind is
//! collected here so that the writer can make it a parameter.

use nxl_elab::core::{ExprKind, TypedExpr};

use crate::Tree;

pub(super) fn uses_options(tree: &Tree) -> bool {
    tree.cells
        .values()
        .any(|cell| reads_option(&cell.value.expr))
        || tree.lets.iter().any(|(_, value)| reads_option(value))
        // A computed key is read when the product is evaluated, so an option it names has to
        // be bound in the product as well: `${cfg.name}` with no `cfg` is a free variable.
        || tree.dynamic.values().any(reads_option)
        || tree
            .guards
            .values()
            .any(|guard| reads_option(&guard.condition) || uses_options(&guard.tree))
}

pub(super) fn reads_option_where(expr: &TypedExpr, pred: &dyn Fn(&str) -> bool) -> bool {
    let any = |value: &TypedExpr| reads_option_where(value, pred);
    match &expr.kind {
        ExprKind::Option(path) => pred(path),
        ExprKind::List(items) => items.iter().any(any),
        ExprKind::Record(fields) => fields.iter().any(|field| any(&field.value)),
        ExprKind::Call { callee, arguments } => any(callee) || arguments.iter().any(any),
        ExprKind::Binary { left, right, .. } => any(left) || any(right),
        ExprKind::Unary { operand, .. } => any(operand),
        ExprKind::Field { base, dynamic, .. } => {
            any(base) || dynamic.as_ref().is_some_and(|inner| any(inner))
        }
        ExprKind::FromScope { scope, .. } => any(scope),
        ExprKind::HasAttr { base, .. } => any(base),
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            any(condition)
                || any(then_branch)
                || else_branch.as_ref().is_some_and(|other| any(other))
        }
        ExprKind::Str(parts) => parts
            .iter()
            .any(|part| part.value.as_ref().is_some_and(|value| any(value))),
        ExprKind::Coerce { value, .. } => any(value),
        ExprKind::Check { left, right, .. } => any(left) || any(right),
        ExprKind::Block { body } => {
            body.statements.iter().any(|statement| match statement {
                nxl_elab::core::Statement::Let { value, .. }
                | nxl_elab::core::Statement::Bind { value, .. } => any(value),
                nxl_elab::core::Statement::Emit { value, .. } => any(value),
                nxl_elab::core::Statement::Expr(value) => any(value),
                nxl_elab::core::Statement::Assert { condition, .. } => any(condition),
                nxl_elab::core::Statement::Opaque { .. } => false,
            }) || body.value.as_ref().is_some_and(|value| any(value))
        }
        ExprKind::Lambda { body, .. } => any(body),
        ExprKind::Match { scrutinee, arms } => {
            any(scrutinee) || arms.iter().any(|arm| any(&arm.body))
        }
        ExprKind::For { iterable, body, .. } => any(iterable) || any(body),
        ExprKind::Index { base, index } => any(base) || any(index),
        ExprKind::Pipe { init, steps } => any(init) || steps.iter().any(any),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Path(_)
        | ExprKind::ImportModule { .. }
        | ExprKind::ImportNix { .. }
        | ExprKind::Local { .. }
        | ExprKind::Ambient(_)
        | ExprKind::Error => false,
        // A body a constructor states is lowered as its own unit, so an option it reads is
        // read there.
        ExprKind::Host(_) | ExprKind::Env(_) | ExprKind::Package(_) => false,
    }
}

/// Whether lowering an expression writes `lib` for it: a pipe is `lib.pipe`, and the target
/// language has no builtin that does the same.
pub(crate) fn writes_lib(expr: &TypedExpr) -> bool {
    let mut found = false;
    nxl_elab::core::visit(expr, &mut |node| {
        found |= matches!(node.kind, ExprKind::Pipe { .. });
        found
    });
    found
}

/// The same over a configuration body, in the places its values are written.
pub(super) fn tree_writes_lib(tree: &Tree) -> bool {
    tree.lets.iter().any(|(_, value)| writes_lib(value))
        || tree.cells.values().any(|cell| writes_lib(&cell.value.expr))
        || tree.dynamic.values().any(|key| writes_lib(key))
        || tree
            .guards
            .values()
            .any(|guard| writes_lib(&guard.condition) || tree_writes_lib(&guard.tree))
}

/// Whether an expression reads any option at all.
pub(super) fn reads_option(expr: &TypedExpr) -> bool {
    reads_option_where(expr, &|_| true)
}

pub(crate) fn collect_tree_globals(tree: &Tree, names: &mut Vec<String>) {
    collect_globals(tree, names)
}

pub(super) fn collect_globals(tree: &Tree, names: &mut Vec<String>) {
    for (_, value) in &tree.lets {
        collect_expression_globals(value, names);
    }
    for cell in tree.cells.values() {
        collect_expression_globals(&cell.value.expr, names);
    }
    // A computed key is part of the product's expression, so a name it reads from the
    // surroundings is a parameter of the generated function.
    for key in tree.dynamic.values() {
        collect_expression_globals(key, names);
    }
    for guard in tree.guards.values() {
        collect_expression_globals(&guard.condition, names);
        collect_globals(&guard.tree, names);
    }
}

/// The names an expression reads from its surroundings, in the order they appear: the value a
/// caller has to supply, for a file that is a value rather than a module.
pub(crate) fn expression_globals(expr: &TypedExpr) -> Vec<String> {
    let mut names = Vec::new();
    collect_expression_globals(expr, &mut names);
    names
}

pub(super) fn collect_expression_globals(expr: &TypedExpr, names: &mut Vec<String>) {
    match &expr.kind {
        ExprKind::Ambient(name) => {
            // `builtins`, `toString` and the rest of the globals the target language binds
            // are already in scope in the file this names; a body that reads one asks a
            // caller for nothing, and a parameter would be an argument the module system
            // never passes.
            if !nxl_elab::env::BUILTINS.contains(&name.as_str()) && !names.contains(name) {
                names.push(name.clone());
            }
        }
        ExprKind::List(items) => items
            .iter()
            .for_each(|item| collect_expression_globals(item, names)),
        ExprKind::Record(fields) => fields
            .iter()
            .for_each(|field| collect_expression_globals(&field.value, names)),
        ExprKind::Call { callee, arguments } => {
            collect_expression_globals(callee, names);
            arguments
                .iter()
                .for_each(|argument| collect_expression_globals(argument, names));
        }
        ExprKind::Binary { left, right, .. } => {
            collect_expression_globals(left, names);
            collect_expression_globals(right, names);
        }
        ExprKind::Unary { operand, .. } => collect_expression_globals(operand, names),
        ExprKind::Field { base, dynamic, .. } => {
            collect_expression_globals(base, names);
            if let Some(dynamic) = dynamic {
                collect_expression_globals(dynamic, names);
            }
        }
        ExprKind::HasAttr { base, .. } => collect_expression_globals(base, names),
        ExprKind::FromScope { scope, .. } => collect_expression_globals(scope, names),
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_expression_globals(condition, names);
            collect_expression_globals(then_branch, names);
            if let Some(other) = else_branch {
                collect_expression_globals(other, names);
            }
        }
        ExprKind::Str(parts) => parts.iter().for_each(|part| {
            if let Some(value) = &part.value {
                collect_expression_globals(value, names);
            }
        }),
        ExprKind::Coerce { value, .. } => collect_expression_globals(value, names),
        ExprKind::Check { left, right, .. } => {
            collect_expression_globals(left, names);
            collect_expression_globals(right, names);
        }
        ExprKind::Block { body } => {
            for statement in &body.statements {
                match statement {
                    nxl_elab::core::Statement::Let { value, .. }
                    | nxl_elab::core::Statement::Bind { value, .. } => {
                        collect_expression_globals(value, names)
                    }
                    nxl_elab::core::Statement::Emit { value, .. } => {
                        collect_expression_globals(value, names)
                    }
                    nxl_elab::core::Statement::Expr(value) => {
                        collect_expression_globals(value, names)
                    }
                    nxl_elab::core::Statement::Assert { condition, .. } => {
                        collect_expression_globals(condition, names)
                    }
                    nxl_elab::core::Statement::Opaque { .. } => {}
                }
            }
            if let Some(value) = &body.value {
                collect_expression_globals(value, names);
            }
        }
        ExprKind::Lambda { params, body } => {
            let mut inner = Vec::new();
            collect_expression_globals(body, &mut inner);
            let bound: Vec<String> = params
                .iter()
                .flat_map(|param| param.bindings.iter().map(|binding| binding.name.clone()))
                .collect();
            for name in inner {
                if !bound.contains(&name) && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_expression_globals(scrutinee, names);
            for arm in arms {
                collect_expression_globals(&arm.body, names);
            }
        }
        ExprKind::For { iterable, body, .. } => {
            collect_expression_globals(iterable, names);
            collect_expression_globals(body, names);
        }
        ExprKind::Index { base, index } => {
            collect_expression_globals(base, names);
            collect_expression_globals(index, names);
        }
        ExprKind::Pipe { init, steps } => {
            collect_expression_globals(init, names);
            steps
                .iter()
                .for_each(|step| collect_expression_globals(step, names));
        }
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Path(_)
        | ExprKind::ImportModule { .. }
        | ExprKind::ImportNix { .. }
        | ExprKind::Local { .. }
        | ExprKind::Option(_)
        | ExprKind::Error => {}
        // A body a constructor states is lowered as its own unit, so the names it reads are
        // its own.
        ExprKind::Host(_) | ExprKind::Env(_) | ExprKind::Package(_) => {}
    }
}

/// Collects the injected names one expression reads.
pub fn in_expression_public(expr: &TypedExpr, names: &mut Vec<String>) {
    collect_expression_globals(expr, names);
}
