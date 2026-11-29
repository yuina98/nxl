//! The tree as the lattice `nxl-core` provides: what the lowering folds into `mkMerge` and
//! `mkIf`.

use nxl_core::unit::Unit;
use nxl_elab::core::TypedExpr;

use crate::tree::{Tree, Value};

/// The Nix expression a value stands for, for the lowering and for tests.
pub fn value_expression(value: &Value) -> &TypedExpr {
    &value.expr
}

/// Whether a tree has anything in it.
pub fn is_empty(tree: &TreeUnit) -> bool {
    match tree {
        TreeUnit::Empty => true,
        TreeUnit::Cells(cells) => cells.is_empty(),
        TreeUnit::Guard { inner, .. } => is_empty(inner),
        TreeUnit::Merge(parts) => parts.iter().all(is_empty),
    }
}

pub type TreeUnit = Unit<Value>;

/// The tree as the lattice of `nxl-core`, which is what the lowering folds into `mkMerge`
/// and `mkIf`.
pub fn as_unit(tree: &Tree) -> TreeUnit {
    let mut unit = TreeUnit::Empty;
    for (path, cell) in &tree.cells {
        unit = unit.join(&Unit::cell(path.clone(), cell.priority, cell.value.clone()));
    }
    for (condition, guard) in &tree.guards {
        unit = unit.join(&Unit::guard(condition.clone(), as_unit(&guard.tree)));
    }
    unit
}

/// The names a normalized body reads without binding them, which is what a framework has to
/// hand a module. A mount check answers "does this module ask for `osConfig`" from here,
/// rather than from the identifiers a file happens to spell.
pub fn free_names(tree: &Tree) -> Vec<String> {
    let mut names = Vec::new();
    crate::lower::collect_tree_globals(tree, &mut names);
    names
}
