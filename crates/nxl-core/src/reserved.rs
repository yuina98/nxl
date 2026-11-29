//! Names the language and the target language own.
//!
//! They were literals scattered through the lowering, the bundle and the flake writer, so a
//! reader had to know which crate a given `"prev"` belonged to. A name the language reserves
//! is a fact about the language; a name the target language provides is a fact about the
//! target. Neither is a string a caller may vary.

/// The package set a package body is called with.
pub const SYS: &str = "Sys";

/// The layer below the overlay being defined, for `package x from prev.y`.
pub const PREV: &str = "prev";

/// The namespace a flake declaration names the anchor through.
pub const SELF: &str = "self";

/// Names a declaration may not bind, because the lowering gives them a meaning.
pub const LANG_RESERVED: &[&str] = &[
    // The package set a package body is called with.
    "Sys",  // The layer below the overlay being defined, for `package x from prev.y`.
    "prev", // The namespace a flake declaration names the anchor through.
    "self",
];

/// The anchor's member: where this repository's own packages enter an overlay chain.
pub const REPO_OVERLAY: &str = "repoOverlay";
/// The fixpoint layer the repository's packages build in, which the overlay filters.
pub const REPO_ALL: &str = "repoAll";

/// The configuration tree a module reads: the root of every option path.
pub const CONFIG: &str = "config";

/// Names the target language binds for a module, which a lowering may pass through but a
/// declaration does not supply.
pub const NIX_TARGET_RESERVED: &[&str] = &[
    "pkgs",
    "lib",
    "inputs",
    "outputs",
    "specialArgs",
    "modules",
    "config",
];
