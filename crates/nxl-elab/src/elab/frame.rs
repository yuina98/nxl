//! The locals a statement list can reassign.
//!
//! A frame is one statement list: a module body, a block, a package body. `x = v` replaces
//! the value of a `let` of the frame it is written in, so the frame is the whole of the table
//! the check reads — a name of an enclosing frame is out of reach, which is what keeps a
//! closure or a loop body from writing into the body that wrote it.
//!
//! The target language has one binding per name and no mutation, so each version is written
//! under a name of its own (`flags`, `flags__2`) and the reads after it name that. Where a
//! frame is at, version by version, is therefore a fact of the source rather than of the
//! product, which is why it is kept here and not in the Core statements.
//!
//! A branch of an `if` in statement position walks its items in the frame holding the `if`,
//! because a reassignment there is one of that body's. A `let` written inside the branch is a
//! binding of its own, so its slot is recorded at the deeper scope depth and the join leaves
//! it out: it dies where the branch does.

use std::collections::BTreeMap;

use nxl_core::Type;

/// One local of a frame, at the version in force.
#[derive(Debug, Clone)]
pub(crate) struct Slot {
    pub(crate) ty: Type,
    /// The name the version in force is written as: the `let`'s own name first, then the
    /// fresh ones the assignments took.
    pub(crate) written: String,
    /// How many assignments this local has taken; zero is the `let`.
    pub(crate) version: u32,
    /// The scope depth the binding was declared at. A `let` inside a branch sits one deeper
    /// than the frame, which is how the join tells a version of a local from a shadowing.
    pub(crate) depth: usize,
}

/// The locals one statement list declares, by the name the source spells.
#[derive(Debug, Clone)]
pub(crate) struct Frame {
    depth: usize,
    locals: BTreeMap<String, Slot>,
}

impl Frame {
    pub(crate) fn new(depth: usize) -> Frame {
        Frame {
            depth,
            locals: BTreeMap::new(),
        }
    }

    /// The slot a name is at, whichever scope of the frame declared it: what an assignment
    /// replaces.
    pub(crate) fn slot(&self, name: &str) -> Option<&Slot> {
        self.locals.get(name)
    }

    /// The local this frame declares, which is what an `if` joins. `None` for a name the
    /// branch itself declared: that binding does not reach past the branch.
    pub(crate) fn local(&self, name: &str) -> Option<&Slot> {
        self.locals
            .get(name)
            .filter(|slot| slot.depth == self.depth)
    }

    /// Registers the binding a `let` of this statement list declares.
    pub(crate) fn declare(&mut self, name: &str, ty: Type, written: String, depth: usize) {
        self.locals.insert(
            name.to_string(),
            Slot {
                ty,
                written,
                version: 0,
                depth,
            },
        );
    }

    /// Moves the local to the version the assignment just wrote.
    pub(crate) fn reassign(&mut self, name: &str, written: String) {
        if let Some(slot) = self.locals.get_mut(name) {
            slot.version += 1;
            slot.written = written;
        }
    }

    /// Puts a local at the version a join gave it.
    pub(crate) fn set_version(&mut self, name: &str, written: String, version: u32) {
        if let Some(slot) = self.locals.get_mut(name) {
            slot.version = version;
            slot.written = written;
        }
    }

    /// The names this frame declares, in the order the map keeps them.
    pub(crate) fn names(&self) -> impl Iterator<Item = &String> {
        self.locals
            .iter()
            .filter(|(_, slot)| slot.depth == self.depth)
            .map(|(name, _)| name)
    }
}
