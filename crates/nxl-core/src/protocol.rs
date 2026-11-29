//! The shapes crates exchange with each other.
//!
//! A bundle carries more than modules: it carries the table of packages the compiler found,
//! and three crates write and read that table — the CLI that builds it, and the two templates
//! that lower it into Nix. The names were strings in each of them, so a rename in one place
//! silently stopped matching in the others. They are here instead, once.

use std::collections::BTreeMap;

/// The `specialArgs` member the package table travels to the module set under.
///
/// The generated `flake.nix` adds it and a module reads it by name, so the two have to agree
/// without either naming a framework: it is the compiler's protocol, like the bundle's table
/// entry.
pub const PACKAGES_ARG: &str = "nxlPackages";

/// The package table a bundle holds: the packages the tree declares, by the name each
/// declaration gives itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BundleTableSpec {
    /// Package name to the entry that holds its function.
    pub files: BTreeMap<String, String>,
    /// The packages whose file takes the package set and returns several of them.
    pub keyed: BTreeMap<String, String>,
    /// The packages that say `as overlay`: the ones that may replace the upstream attribute
    /// of their own name.
    pub overlay: Vec<String>,
}

impl BundleTableSpec {
    /// The bundle entry the table lives under.
    pub const ATTR_KEY: &'static str = "nxl/table";
    /// The attribute holding [`BundleTableSpec::files`].
    pub const FIELD_FILES: &'static str = "files";
    /// The attribute holding [`BundleTableSpec::keyed`].
    pub const FIELD_KEYED: &'static str = "keyed";
    /// The attribute holding [`BundleTableSpec::overlay`].
    pub const FIELD_OVERLAY: &'static str = "overlay";
}
