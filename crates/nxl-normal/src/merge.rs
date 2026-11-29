//! Joining two writes at one path, and the order a list of them states.

use nxl_core::unit::Path;
use nxl_diagnostics::Span;
use nxl_elab::core::{Binary, ExprKind, Order, TypedExpr};

use crate::tree::Value;

/// The order a set of entries states, by a partial order over their ids.
///
/// `edges[i]` names the entries that must come before `i`. The written order breaks every
/// tie, so a body that states no constraint keeps the order it was written in. When every
/// entry left waits for another the constraints hold a cycle: the rest keep the written
/// order, and the returned cycle names the entries that could not be placed.
///
/// A phase's steps and a list an `emit` states are the same problem, so both come through
/// here rather than keeping a topological sort each.
pub(crate) fn ordered_by_edges(
    len: usize,
    edges: &[Vec<usize>],
) -> (Vec<usize>, Option<Vec<usize>>) {
    let mut placed = vec![false; len];
    let mut order: Vec<usize> = Vec::with_capacity(len);
    let mut cycle: Option<Vec<usize>> = None;
    while order.len() < len {
        let ready = (0..len)
            .find(|index| !placed[*index] && edges[*index].iter().all(|earlier| placed[*earlier]));
        let next = match ready {
            Some(next) => next,
            None => {
                // Everything left waits on something left: no constraint can be satisfied.
                if cycle.is_none() {
                    cycle = Some((0..len).filter(|index| !placed[*index]).collect());
                }
                match (0..len).find(|index| !placed[*index]) {
                    Some(next) => next,
                    None => break,
                }
            }
        };
        placed[next] = true;
        order.push(next);
    }
    (order, cycle)
}

/// The order a list of writes states, by the ids they name.
///
/// A phase's steps and a list an `emit` states are the same problem: a partial order over
/// ids, with the written order breaking every tie. The entries come back in the order the
/// constraints put them in.
pub(crate) fn sort_by_order(entries: Vec<(Order, nxl_nix::NixExpr)>) -> Vec<nxl_nix::NixExpr> {
    let ids: Vec<&str> = entries.iter().map(|(order, _)| order.id.as_str()).collect();
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
    for (index, (order, _)) in entries.iter().enumerate() {
        let mut link = |other: &str, before: bool| {
            let Some(target) = ids.iter().position(|id| *id == other) else {
                return;
            };
            if target == index {
                return;
            }
            if before {
                edges[target].push(index);
            } else {
                edges[index].push(target);
            }
        };
        for other in &order.before {
            link(other, true);
        }
        for other in &order.after {
            link(other, false);
        }
    }
    let (order, _cycle) = ordered_by_edges(entries.len(), &edges);
    let mut slots: Vec<Option<nxl_nix::NixExpr>> =
        entries.into_iter().map(|(_, value)| Some(value)).collect();
    order
        .into_iter()
        .filter_map(|index| slots[index].take())
        .collect()
}

/// Sorts the entries of one list by the partial order their ids state.
///
/// The written order breaks every tie, and an id that no entry has is ignored: a constraint
/// names a sibling, and a sibling that is not there constrains nothing. When every remaining
/// entry waits for another, the constraints hold a cycle; the report names the entries that
/// could not be placed, and the written order still decides what is emitted.
pub(crate) fn sort_ordered(
    entries: Vec<(Order, TypedExpr)>,
) -> (Vec<(Order, TypedExpr)>, Option<(Span, Span, String)>) {
    let ids: Vec<&str> = entries.iter().map(|(order, _)| order.id.as_str()).collect();
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
    for (index, (order, _)) in entries.iter().enumerate() {
        let mut link = |other: &str, before: bool| {
            let Some(target) = ids.iter().position(|id| *id == other) else {
                return;
            };
            if target == index {
                return;
            }
            if before {
                edges[target].push(index);
            } else {
                edges[index].push(target);
            }
        };
        for other in &order.before {
            link(other, true);
        }
        for other in &order.after {
            link(other, false);
        }
    }
    let (order, cycle) = ordered_by_edges(entries.len(), &edges);
    let report = cycle.map(|indices| {
        let names: Vec<&str> = indices
            .iter()
            .map(|index| entries[*index].0.id.as_str())
            .collect();
        let first = entries[indices[0]].1.span.clone();
        let second = indices
            .get(1)
            .map(|index| entries[*index].1.span.clone())
            .unwrap_or_else(|| first.clone());
        (
            first,
            second,
            format!(
                "the order constraints form a cycle among {}",
                names
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
    });
    let mut slots: Vec<Option<(Order, TypedExpr)>> = entries.into_iter().map(Some).collect();
    (
        order
            .into_iter()
            .filter_map(|index| slots[index].take())
            .collect(),
        report,
    )
}

/// Joins two expressions written at one path and priority.
///
/// Lists concatenate and attribute sets merge, which is what the target language does for an
/// option of that type. Anything else is a scalar pair: two literals are decided here, and the
/// tree reports the ones that differ, while a pair the compiler cannot compare leaves a check
/// that both values agree when the product runs. Keeping one of the two would make the result
/// depend on the order the writes were read in.
pub(crate) fn join_expressions(left: &TypedExpr, right: &TypedExpr, path: &Path) -> TypedExpr {
    match (&left.kind, &right.kind) {
        (ExprKind::List(a), ExprKind::List(b)) => {
            let mut items = a.clone();
            items.extend(b.iter().cloned());
            TypedExpr {
                ty: left.ty.clone(),
                kind: ExprKind::List(items),
                effects: left.effects.union(&right.effects),
                span: left.span.clone(),
            }
        }
        (ExprKind::Record(a), ExprKind::Record(b)) => {
            let mut fields = a.clone();
            for field in b {
                match fields
                    .iter_mut()
                    .find(|existing| existing.name == field.name)
                {
                    Some(existing) => {
                        existing.value = join_expressions(
                            &existing.value,
                            &field.value,
                            &path.child(field.name.clone()),
                        );
                    }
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
        // Two literals are the whole story: equal writes are one write, and two that differ
        // are a compile-time conflict the tree reports.
        _ if literal_text(left).is_some() && literal_text(right).is_some() => left.clone(),
        _ => TypedExpr {
            ty: left.ty.clone(),
            kind: ExprKind::Check {
                left: Box::new(left.clone()),
                right: Box::new(right.clone()),
                message: check_message(path, &left.span, &right.span),
            },
            effects: left.effects.union(&right.effects),
            span: left.span.clone(),
        },
    }
}

/// What the runtime check says when the two writes disagree: the option path, and where each
/// of the two stands, so a reader knows which lines to compare.
fn check_message(path: &Path, left: &Span, right: &Span) -> String {
    let name = path.text();
    let name = if name.is_empty() { "this value" } else { &name };
    format!(
        "{name}: two values are written at one priority and differ ({} and {})",
        position(left),
        position(right)
    )
}

/// Where a write stands, as `file:line:column`.
///
/// The position is written into the product rather than reported as a diagnostic, so it has to
/// be resolved here: the source is read to turn the byte offset into the line a reader counts.
/// The file is named the way `_file` names it, so the product is the same whether the tree was
/// walked or the file was typed at the command line.
fn position(span: &Span) -> String {
    match std::fs::read_to_string(span.file()) {
        Ok(text) => {
            let (line, column) = span.line_col(&text);
            format!("{}:{line}:{column}", nxl_core::path::display(span.file()))
        }
        Err(_) => span.to_string(),
    }
}

pub(crate) fn join_conflict_message(value: &TypedExpr) -> String {
    format!(
        "two values are written here and {} cannot merge them",
        value.ty
    )
}

/// A condition rendered for the tree: the guard key is what two guards compare by.
pub(crate) fn render(expr: &TypedExpr) -> String {
    match &expr.kind {
        ExprKind::Bool(true) => "true".into(),
        ExprKind::Bool(false) => "false".into(),
        ExprKind::Ambient(name) | ExprKind::Local { name, .. } => name.clone(),
        ExprKind::Field { base, name, .. } => format!("{}.{name}", render(base)),
        ExprKind::FromScope { scope, name } => format!("{}.{name}", render(scope)),
        ExprKind::Call { callee, arguments } => {
            let parts: Vec<String> = arguments.iter().map(render).collect();
            format!("{}({})", render(callee), parts.join(", "))
        }
        ExprKind::Binary { op, left, right } => format!(
            "{} {} {}",
            render(left),
            match op {
                Binary::And => "&&",
                Binary::Or => "||",
                Binary::Eq => "==",
                Binary::Ne => "!=",
                _ => "?",
            },
            render(right)
        ),
        _ => "<condition>".into(),
    }
}

/// Whether two writes are two *different* scalars, which no merge can reconcile. Lists and
/// attribute sets are not a conflict — they merge — and an unknown value is not one either,
/// because the target language may still accept it.
pub(crate) fn is_scalar_conflict(left: &Value, right: &Value) -> bool {
    match (literal_text(&left.expr), literal_text(&right.expr)) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

/// The text a literal stands for, or `None` for a value only evaluation knows.
fn literal_text(expr: &TypedExpr) -> Option<String> {
    match &expr.kind {
        ExprKind::Int(value) => Some(value.to_string()),
        ExprKind::Float(value) => Some(value.to_string()),
        ExprKind::Bool(value) => Some(value.to_string()),
        ExprKind::Str(parts) => Some(
            parts
                .iter()
                .filter_map(|part| part.text.clone())
                .collect::<Vec<_>>()
                .join(""),
        ),
        ExprKind::Null => Some("null".into()),
        _ => None,
    }
}
