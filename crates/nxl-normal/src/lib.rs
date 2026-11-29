//! From a body's statements to the configuration tree.
//!
//! A body is a commutative computation: every `emit` contributes a cell, an `if` with a
//! condition only known at evaluation time contributes a guard, and the order the statements
//! were written in does not survive. This pass performs that normalization, and the tree it
//! produces is what the Nix lowering reads.

pub mod bundle;
pub mod environment;
pub mod flake;
pub mod lower;
pub mod merge;
pub mod package;
pub mod rebase;
pub mod substitute;
pub mod tree;
pub mod unit;
pub mod value;

pub use tree::{Conflict, ConflictKind, Guard, Normalized, Tree, TreeCell, Value, normalize};
pub use unit::{TreeUnit, as_unit, free_names, is_empty, value_expression};

// The readers of these two are `package` and `lower`, which name them from the crate root.
pub(crate) use merge::{ordered_by_edges, sort_by_order};
