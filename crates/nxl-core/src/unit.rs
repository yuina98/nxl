//! `Unit`: what a module body evaluates to.
//!
//! A body writes configuration in a *commutative* effect, so its value is a join-semilattice:
//! joining is commutative, associative and idempotent, which is exactly the statement that
//! the order of `emit` lines does not matter. A `mkIf` is not a join operator; it is the
//! result of handling a dynamic condition inside a body, so it appears here as a guard that
//! distributes over join.
//!
//! Priorities (`mkDefault`, `mkForce`) live in the same lattice: a cell holds the values
//! written at the highest priority seen, and values at the same priority are kept together
//! for the target type to merge.

use std::collections::BTreeMap;

use crate::{Effect, EffectRow, Type};

/// Where a value lands in the generated attribute set. The static part is enough to merge
/// two writes; a write with a dynamic segment is kept whole under a fresh key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Path(pub Vec<Segment>);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Segment {
    /// A written name: `services`, `port`, `"org/gnome"`.
    Name(String),
    /// A name only known when the expression runs: `systemd.services.${name}`.
    Dynamic(String),
}

impl Path {
    /// The path as the target language spells it: `services.forgejo.port`, with a computed
    /// segment standing under the label the tree knows it by.
    pub fn text(&self) -> String {
        let segments: Vec<String> = self
            .0
            .iter()
            .map(|segment| match segment {
                Segment::Name(name) => name.clone(),
                Segment::Dynamic(name) => format!("${{{name}}}"),
            })
            .collect();
        segments.join(".")
    }

    fn fingerprint(&self) -> String {
        self.text()
    }

    pub fn new(segments: impl IntoIterator<Item = Segment>) -> Path {
        Path(segments.into_iter().collect())
    }

    pub fn child(&self, name: impl Into<String>) -> Path {
        let mut segments = self.0.clone();
        segments.push(Segment::Name(name.into()));
        Path(segments)
    }

    /// The path of everything written under a segment, or `None` when the query is not a
    /// prefix of this path.
    pub fn strip_prefix(&self, prefix: &Path) -> Option<Path> {
        let rest = self.0.strip_prefix(&prefix.0[..])?;
        Some(Path(rest.to_vec()))
    }

    pub fn is_dynamic(&self) -> bool {
        self.0
            .iter()
            .any(|segment| matches!(segment, Segment::Dynamic(_)))
    }
}

/// `mkDefault < normal < mkForce`. Two writes at the same priority are kept together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Priority {
    Default,
    #[default]
    Normal,
    Force,
}

/// What can be joined: a value the checker keeps until the tree is written out. The
/// elaborator instantiates this with its own expression type.
pub trait Join: Clone {
    /// Joining two values written at the same path and priority. It must be commutative,
    /// associative and idempotent; the tests below check those laws.
    fn join(&self, other: &Self) -> Self;
}

/// One place in the tree: the value written there, at the highest priority seen.
///
/// Two writes at the same priority are merged by the target type, so the cell holds one
/// value: the merge of everything written. That keeps the lattice small and puts the
/// decision — lists concatenate, attribute sets merge, scalars conflict — where the type is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell<T> {
    pub priority: Priority,
    pub value: T,
}

impl<T: Join> Cell<T> {
    pub fn new(priority: Priority, value: T) -> Cell<T> {
        Cell { priority, value }
    }

    pub fn join(&self, other: &Cell<T>) -> Cell<T> {
        match self.priority.cmp(&other.priority) {
            std::cmp::Ordering::Less => other.clone(),
            std::cmp::Ordering::Greater => self.clone(),
            std::cmp::Ordering::Equal => Cell {
                priority: self.priority,
                value: self.value.join(&other.value),
            },
        }
    }
}

/// A configuration tree under construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unit<T> {
    Empty,
    /// Writes at a path.
    Cells(BTreeMap<Path, Cell<T>>),
    /// `lib.mkIf condition then`: the guard distributes over join.
    Guard {
        condition: String,
        inner: Box<Unit<T>>,
    },
    /// `lib.mkMerge`: a join of several parts that cannot be flattened further.
    Merge(Vec<Unit<T>>),
}

impl<T: Join> Unit<T> {
    pub fn empty() -> Unit<T> {
        Unit::Empty
    }

    pub fn cell(path: Path, priority: Priority, value: T) -> Unit<T> {
        let mut cells = BTreeMap::new();
        cells.insert(path, Cell::new(priority, value));
        Unit::Cells(cells)
    }

    pub fn guard(condition: impl Into<String>, inner: Unit<T>) -> Unit<T> {
        Unit::Guard {
            condition: condition.into(),
            inner: Box::new(inner),
        }
    }

    pub fn join(&self, other: &Unit<T>) -> Unit<T> {
        match (self, other) {
            (Unit::Empty, other) => other.clone(),
            (this, Unit::Empty) => this.clone(),
            (Unit::Cells(a), Unit::Cells(b)) => {
                let mut cells = a.clone();
                for (path, cell) in b {
                    match cells.get(path) {
                        Some(existing) => {
                            cells.insert(path.clone(), existing.join(cell));
                        }
                        None => {
                            cells.insert(path.clone(), cell.clone());
                        }
                    }
                }
                Unit::Cells(cells)
            }
            // A guard distributes over the join of what it guards, so two guards with one
            // condition collapse into one.
            (
                Unit::Guard {
                    condition: a,
                    inner: x,
                },
                Unit::Guard {
                    condition: b,
                    inner: y,
                },
            ) if a == b => Unit::guard(a.clone(), x.join(y)),
            _ => Unit::merge_parts(self, other),
        }
    }

    /// Joins two units whose shapes do not combine directly. Parts are grouped by what they
    /// write, so the result does not depend on the order the parts arrived in.
    fn merge_parts(a: &Unit<T>, b: &Unit<T>) -> Unit<T> {
        let mut groups: BTreeMap<String, Unit<T>> = BTreeMap::new();
        for part in Unit::flatten(a).into_iter().chain(Unit::flatten(b)) {
            let key = part.fingerprint();
            match groups.remove(&key) {
                Some(existing) => {
                    groups.insert(key, existing.join(&part));
                }
                None => {
                    groups.insert(key, part);
                }
            }
        }
        if groups.len() == 1 {
            groups.into_values().next().expect("one group")
        } else {
            Unit::Merge(groups.into_values().collect())
        }
    }

    fn flatten(unit: &Unit<T>) -> Vec<Unit<T>> {
        match unit {
            Unit::Merge(parts) => parts.iter().flat_map(Unit::flatten).collect(),
            Unit::Empty => Vec::new(),
            other => vec![other.clone()],
        }
    }

    /// A rendering of the *shape* only, so two parts can be compared without comparing the
    /// values they carry.
    fn fingerprint(&self) -> String {
        match self {
            Unit::Empty => String::new(),
            Unit::Cells(cells) => {
                let names: Vec<String> = cells.keys().map(Path::fingerprint).collect();
                format!("cells({})", names.join(","))
            }
            Unit::Guard { condition, inner } => {
                format!("if({condition}){{{}}}", inner.fingerprint())
            }
            Unit::Merge(parts) => {
                let names: Vec<String> = parts.iter().map(Unit::fingerprint).collect();
                format!("merge({})", names.join(","))
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Unit::Empty => true,
            Unit::Cells(cells) => cells.is_empty(),
            Unit::Guard { inner, .. } => inner.is_empty(),
            Unit::Merge(parts) => parts.iter().all(Unit::is_empty),
        }
    }
}

/// The effect row a body needs. A body that writes configuration handles `Config`; the
/// checker compares this against what the surrounding declaration allows.
pub fn config_effect() -> EffectRow {
    EffectRow::of([Effect::Config])
}

/// The result type of a body: `Unit`, at stage 0.
pub fn unit_type() -> Type {
    Type::Unit
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A toy value whose join is the maximum, so the laws are visible.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Max(u32);

    impl Join for Max {
        fn join(&self, other: &Max) -> Max {
            Max(self.0.max(other.0))
        }
    }

    fn path(name: &str) -> Path {
        Path::new([Segment::Name(name.to_string())])
    }

    fn cell(name: &str, priority: Priority, value: u32) -> Unit<Max> {
        Unit::cell(path(name), priority, Max(value))
    }

    fn at(unit: &Unit<Max>, name: &str) -> u32 {
        match unit {
            Unit::Cells(cells) => cells[&path(name)].value.0,
            other => panic!("expected cells, got {other:?}"),
        }
    }

    #[test]
    fn join_is_commutative() {
        let a = cell("x", Priority::Normal, 1);
        let b = cell("x", Priority::Normal, 2);
        assert_eq!(a.join(&b), b.join(&a));
    }

    #[test]
    fn join_is_idempotent() {
        let a = cell("x", Priority::Normal, 3);
        assert_eq!(a.join(&a), a);
    }

    #[test]
    fn join_is_associative() {
        let a = cell("x", Priority::Default, 1);
        let b = cell("x", Priority::Normal, 2);
        let c = cell("y", Priority::Normal, 3);
        assert_eq!(a.join(&b).join(&c), a.join(&b.join(&c)));
    }

    #[test]
    fn the_highest_priority_wins() {
        let forced = cell("x", Priority::Force, 1);
        let normal = cell("x", Priority::Normal, 9);
        assert_eq!(at(&forced.join(&normal), "x"), 1);
        assert_eq!(at(&normal.join(&forced), "x"), 1);
    }

    #[test]
    fn values_at_one_priority_are_merged_by_their_type() {
        let a = cell("x", Priority::Normal, 1);
        let b = cell("x", Priority::Normal, 2);
        assert_eq!(at(&a.join(&b), "x"), 2);
        assert_eq!(at(&b.join(&a), "x"), 2);
    }

    #[test]
    fn an_empty_unit_is_the_identity() {
        let a = cell("x", Priority::Normal, 1);
        assert_eq!(a.join(&Unit::empty()), a);
        assert_eq!(Unit::empty().join(&a), a);
    }

    #[test]
    fn a_guard_distributes_over_join() {
        let guarded = Unit::guard("cfg.enable", cell("x", Priority::Normal, 1));
        let other = Unit::guard("cfg.enable", cell("y", Priority::Normal, 2));
        match guarded.join(&other) {
            Unit::Guard { condition, inner } => {
                assert_eq!(condition, "cfg.enable");
                assert_eq!(at(&inner, "x"), 1);
                assert_eq!(at(&inner, "y"), 2);
            }
            other => panic!("expected one guard, got {other:?}"),
        }
    }

    #[test]
    fn different_conditions_stay_separate() {
        let a = Unit::guard("a", cell("x", Priority::Normal, 1));
        let b = Unit::guard("b", cell("x", Priority::Normal, 2));
        assert!(matches!(a.join(&b), Unit::Merge(parts) if parts.len() == 2));
        assert_eq!(a.join(&b), b.join(&a));
    }

    #[test]
    fn a_dynamic_segment_makes_a_path_dynamic() {
        let dynamic = Path::new([
            Segment::Name("systemd".into()),
            Segment::Name("services".into()),
            Segment::Dynamic("name".into()),
        ]);
        assert!(dynamic.is_dynamic());
        assert!(!path("x").is_dynamic());
        assert_eq!(
            dynamic.strip_prefix(&Path::new([Segment::Name("systemd".into())])),
            Some(Path::new([
                Segment::Name("services".into()),
                Segment::Dynamic("name".into())
            ]))
        );
    }
}
