//! The bundle and the package table as one text, and the `default.nix` a package file holds.
//!
//! A bundle is what the flake reads instead of a tree of files: every module by path, the
//! values a caller imports by path, and the table the package module reads. Assembling it
//! belongs here rather than in the command line, so the driver can answer with the same text a
//! caller writes.

use std::path::Path;

mod flake;
mod packages;
mod write;

pub use flake::{lock_children, write_inline_flake};
pub use packages::package_file_expression;
pub use write::{assemble, write};

/// The module the bundle places at its root when the declaration names one.
pub const ROOT_MODULE: &str = "modules/default";

/// A lowering whose output goes into the bundle: every path literal it meets is written from
/// the bundle's place, whichever file wrote it.
pub fn into_bundle(bundle: &Path, source: &Path) -> nxl_normal::lower::Lowering<'static> {
    nxl_normal::lower::Lowering::bundled(
        nxl_normal::rebase::OutputTarget::At(bundle.to_path_buf()),
        source,
        nxl_nix::NixExpr::ident("self"),
    )
}

/// The compiled file a mounted module is.
///
/// A `mount` names a module, and a module in the root is its `.nix`: the path the
/// declaration wrote points at the source, which the target language cannot read.
pub fn compiled_module(expr: nxl_nix::NixExpr) -> nxl_nix::NixExpr {
    // A `.nxl` never reaches the target language, wherever it sits: `import(@/lib/x.nxl)` is an
    // application, so the rule applies to every path in the module, not only the outermost.
    fn nested(expr: nxl_nix::NixExpr) -> nxl_nix::NixExpr {
        use nxl_nix::{Bind, NixExpr};
        match expr {
            NixExpr::Path(literal) => match literal.strip_suffix(".nxl") {
                Some(stem) => NixExpr::Path(format!("{stem}.nix")),
                None => NixExpr::Path(literal),
            },
            NixExpr::List(items) => NixExpr::List(items.into_iter().map(nested).collect()),
            NixExpr::Attrs(bindings) => NixExpr::Attrs(
                bindings
                    .into_iter()
                    .map(|binding| match binding {
                        Bind::Named { name, value, docs } => Bind::Named {
                            name,
                            value: nested(value),
                            docs,
                        },
                        Bind::NamedQuoted { name, value } => Bind::NamedQuoted {
                            name,
                            value: nested(value),
                        },
                        Bind::NamedDynamic { name, value } => Bind::NamedDynamic {
                            name: nested(name),
                            value: nested(value),
                        },
                        Bind::Inherit { .. } => binding,
                    })
                    .collect(),
            ),
            NixExpr::Apply {
                function,
                arguments,
                trailing_record,
            } => NixExpr::Apply {
                function: Box::new(nested(*function)),
                arguments: arguments.into_iter().map(nested).collect(),
                trailing_record,
            },
            other => other,
        }
    }
    match expr {
        nxl_nix::NixExpr::Path(literal) => {
            let written = if let Some(stem) = literal.strip_suffix(".nxl") {
                format!("{stem}.nix")
            } else if std::path::Path::new(&literal).extension().is_some() {
                literal
            } else {
                format!("{literal}/default.nix")
            };
            nxl_nix::NixExpr::Path(written)
        }
        other => nested(other),
    }
}
