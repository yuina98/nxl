//! `env`: a package set as four dimensions, a function of the system.
//!
//! ```text
//! let MainEnv = env {
//!   base = inputs.nixpkgs
//!   config { allowUnfree = true }
//!   overlays = [ inputs.rust-overlay.overlays.default  self.repoOverlay ]
//! }
//! ```
//!
//! Nothing here knows which input is unstable or where the unfree predicate lives: the base,
//! the config and the overlay chain are the declaration's, and `self.repoOverlay` is an
//! anchor rather than a value — it marks the point where this repository's own packages
//! enter the chain, which is what splits the layer *below* (`prev`) from the fixed point
//! (`final`).
//!
//! The target language has no notion of a set built twice, so the split is materialized
//! twice on purpose: the layer below is the chain up to the anchor, the fixed point is the
//! whole chain. Both are keyed by system, so each is evaluated once per system however many
//! packages read it.

use nxl_nix::NixExpr;

/// One `env` declaration, lowered.
pub struct Environment {
    pub name: String,
    pub base: NixExpr,
    /// The `config` attribute set: `allowUnfree`, `permittedInsecurePackages`, and the rest.
    pub config: Option<NixExpr>,
    /// The overlay chain, bottom to top. The anchor is `self.repoOverlay`.
    pub overlays: Vec<NixExpr>,
}

impl Environment {
    /// The overlay chain without the repository's own layer, as `prev`.
    pub fn below_anchor(&self) -> Vec<NixExpr> {
        self.overlays
            .iter()
            .take_while(|overlay| !is_anchor(overlay))
            .cloned()
            .collect()
    }

    /// The whole chain, as `final`.
    pub fn chain(&self) -> Vec<NixExpr> {
        self.overlays.clone()
    }

    pub fn has_anchor(&self) -> bool {
        self.overlays.iter().any(is_anchor)
    }
}

/// `self.repoOverlay`: the anchor this repository's packages enter at.
pub fn is_anchor(expr: &NixExpr) -> bool {
    match expr {
        NixExpr::Raw(name) => name == "self.repoOverlay",
        // The lowering writes `self.repoOverlay` as a selection, the way any dotted name.
        NixExpr::Select { base, path, .. } => {
            matches!(base.as_ref(), NixExpr::Raw(name) if name == "self")
                && matches!(
                    path.as_slice(),
                    [nxl_nix::Selector::Name(field)] if field == "repoOverlay"
                )
        }
        _ => false,
    }
}

/// The names the generated flake reads the package set by. `packagesEnv` is the set the
/// packages are built in and `packagesEnvPrev` the same set without the repository's own
/// layer; both are functions of the system, so neither is materialized before it is read.
pub const PACKAGES_ENV: &str = "packagesEnv";
pub const PACKAGES_PREV: &str = "packagesEnvPrev";

// What an export does with the sets — the layer the packages enter at, the packages
// themselves, the shells and checks derived from them, the module that hands them to the
// module set, and the set itself — is `std/flake.nxl`'s. What is here is the declaration's
// own data and the anchor that splits the chain.

#[cfg(test)]
mod tests {
    use super::*;
    use nxl_nix::Bind;

    fn environment() -> Environment {
        Environment {
            name: "MainEnv".into(),
            base: NixExpr::select(
                NixExpr::ident("inputs"),
                [nxl_nix::Selector::Name("nixpkgs".into())],
            ),
            config: Some(NixExpr::attrs(vec![Bind::Named {
                name: "allowUnfree".into(),
                value: NixExpr::Bool(true),
                docs: Vec::new(),
            }])),
            overlays: vec![
                NixExpr::select(
                    NixExpr::select(
                        NixExpr::select(
                            NixExpr::ident("inputs"),
                            [nxl_nix::Selector::Name("rust-overlay".into())],
                        ),
                        [nxl_nix::Selector::Name("overlays".into())],
                    ),
                    [nxl_nix::Selector::Name("default".into())],
                ),
                NixExpr::Raw("self.repoOverlay".into()),
            ],
        }
    }

    #[test]
    fn the_anchor_splits_the_layer_below_from_the_fixed_point() {
        let environment = environment();
        assert!(environment.has_anchor());
        assert_eq!(environment.below_anchor().len(), 1);
        assert_eq!(environment.chain().len(), 2);
        // The repository's own layer is not below itself.
        assert!(!environment.below_anchor().iter().any(is_anchor));
    }
}
