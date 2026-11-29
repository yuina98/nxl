//! Where a path literal is written.
//!
//! A source file writes `./patches/x.patch` and means "beside me". The generated file may sit
//! somewhere else — beside its source, in the bundle at the tree root, or in one file of its
//! own — so the literal is resolved from the file that wrote it to the file it is written
//! into. Both ends are known while lowering, which is why this is a function rather than a
//! pass over the target AST.

use std::path::{Component, Path, PathBuf};

use nxl_core::path::normalize;
use nxl_elab::core::CorePath;
use nxl_nix::{Bind, NixExpr, Selector};

/// The file a lowering writes into, which is what its path literals are written from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OutputTarget {
    /// Not a file of ours: the literal keeps the spelling it was written with.
    #[default]
    Unchanged,
    /// The `.nix` beside its source, as `nxl compile <dir>` writes it.
    BesideSource,
    /// One file at this path, such as the bundle or a package's `default.nix`.
    At(PathBuf),
}

impl OutputTarget {
    /// The directory a literal written for this target counts from: the file's own directory
    /// beside the source, the target file's directory for one file, and the source's directory
    /// again when nothing is written.
    pub fn directory(&self, source: &Path) -> PathBuf {
        match self {
            OutputTarget::Unchanged | OutputTarget::BesideSource => {
                source.parent().map(Path::to_path_buf).unwrap_or_default()
            }
            OutputTarget::At(to) => to.parent().map(Path::to_path_buf).unwrap_or_default(),
        }
    }
}

/// The literal `path` stands for, written so the file `target` names reads the same path.
///
/// The source file decides what the literal meant; the target decides how it is spelled. An
/// absolute path is a decision the source made, so it is left alone whatever the target is.
pub fn resolve(path: &CorePath, target: &OutputTarget) -> String {
    let literal = path.literal.as_str();
    if matches!(target, OutputTarget::Unchanged) {
        return literal.to_string();
    }
    let directory = target.directory(path.source.as_path());
    if literal.starts_with('/') {
        return literal.to_string();
    }
    // `@std/x` is the library the compiler carries: it belongs to no directory of the tree,
    // and the bundle names it by the id it holds rather than by a path from any file.
    if literal.starts_with(nxl_std::PREFIX) {
        return literal.to_string();
    }
    // `@/x` is the tree root: the compiler walks the tree from the directory it was given, and
    // every source path it holds is relative to that.
    let resolved = match literal.strip_prefix("@/") {
        Some(rest) => normalize(Path::new(rest)),
        None => normalize(&source_directory(path).join(literal)),
    };
    match written_from(&directory, &resolved) {
        Some(written) => written,
        // A path the compiler cannot count the steps to — one that leaves the tree — keeps the
        // spelling the resolution gave it.
        None => spell(&resolved),
    }
}

/// The literal a file of the tree is written as, read from `target`'s place. A standalone
/// output reads a module's generated `.nix` beside it, so the path it writes starts at the
/// root rather than at the file that referred to it.
pub fn literal_for(file: &Path, writer: &Path, target: &OutputTarget) -> String {
    if file
        .to_str()
        .is_some_and(|text| text.starts_with(nxl_std::PREFIX))
    {
        return file.display().to_string();
    }
    let directory = target.directory(writer);
    match written_from(&directory, &normalize(file)) {
        Some(written) => written,
        None => spell(&normalize(file)),
    }
}

/// The directory the file that wrote the literal sits in.
fn source_directory(path: &CorePath) -> PathBuf {
    path.source
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// `path` written from `base`, both lexically below the tree root.
///
/// `None` when either one is not below the root: `..` steps above it are not something the
/// compiler can count.
fn written_from(base: &Path, path: &Path) -> Option<String> {
    let base_parts = normal_parts(base)?;
    let path_parts = normal_parts(path)?;
    let mut shared = 0;
    while shared < base_parts.len()
        && shared < path_parts.len()
        && base_parts[shared] == path_parts[shared]
    {
        shared += 1;
    }
    let mut written = PathBuf::new();
    for _ in shared..base_parts.len() {
        written.push("..");
    }
    for part in &path_parts[shared..] {
        written.push(part);
    }
    Some(spell(&written))
}

/// The components of a lexical path, `None` when it does not stay below the root.
fn normal_parts(path: &Path) -> Option<Vec<std::ffi::OsString>> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_os_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts)
}

/// A resolved path as a path literal: `./.` for the directory itself, `./x` for one below it,
/// and an absolute or `..` path as it stands.
fn spell(written: &Path) -> String {
    let text = written.display().to_string();
    if text.is_empty() {
        "./.".to_string()
    } else if text.starts_with('.') || text.starts_with('/') {
        text
    } else {
        format!("./{text}")
    }
}

pub fn compiled_paths(expr: NixExpr) -> NixExpr {
    match expr {
        NixExpr::Select {
            base,
            path,
            fallback,
        } => NixExpr::Select {
            base: Box::new(compiled_paths(*base)),
            path: path
                .into_iter()
                .map(|selector| match selector {
                    Selector::Dynamic(inner) => Selector::Dynamic(Box::new(compiled_paths(*inner))),
                    other => other,
                })
                .collect(),
            fallback: fallback.map(|fallback| Box::new(compiled_paths(*fallback))),
        },
        NixExpr::With { scope, body } => NixExpr::With {
            scope: Box::new(compiled_paths(*scope)),
            body: Box::new(compiled_paths(*body)),
        },
        NixExpr::Op { op, left, right } => NixExpr::Op {
            op,
            left: Box::new(compiled_paths(*left)),
            right: Box::new(compiled_paths(*right)),
        },
        NixExpr::HasAttr { base, path } => NixExpr::HasAttr {
            base: Box::new(compiled_paths(*base)),
            path,
        },
        NixExpr::Path(literal) => match literal.strip_suffix(".nxl") {
            Some(stem) => NixExpr::Path(format!("{stem}.nix")),
            None => NixExpr::Path(literal),
        },
        NixExpr::List(items) => NixExpr::List(items.into_iter().map(compiled_paths).collect()),
        NixExpr::Attrs(bindings) => NixExpr::Attrs(
            bindings
                .into_iter()
                .map(|binding| match binding {
                    Bind::Named { name, value, docs } => Bind::Named {
                        name,
                        value: compiled_paths(value),
                        docs,
                    },
                    Bind::NamedQuoted { name, value } => Bind::NamedQuoted {
                        name,
                        value: compiled_paths(value),
                    },
                    Bind::NamedDynamic { name, value } => Bind::NamedDynamic {
                        name: compiled_paths(name),
                        value: compiled_paths(value),
                    },
                    bind => bind,
                })
                .collect(),
        ),
        NixExpr::Apply {
            function,
            arguments,
            trailing_record,
        } => NixExpr::Apply {
            function: Box::new(compiled_paths(*function)),
            arguments: arguments.into_iter().map(compiled_paths).collect(),
            trailing_record,
        },
        NixExpr::Lambda { param, body } => NixExpr::Lambda {
            param: match param {
                nxl_nix::Param::Record { fields, rest } => nxl_nix::Param::Record {
                    fields: fields
                        .into_iter()
                        .map(|(name, default)| (name, default.map(compiled_paths)))
                        .collect(),
                    rest,
                },
                name => name,
            },
            body: Box::new(compiled_paths(*body)),
        },
        NixExpr::If {
            condition,
            then_branch,
            else_branch,
        } => NixExpr::If {
            condition: Box::new(compiled_paths(*condition)),
            then_branch: Box::new(compiled_paths(*then_branch)),
            else_branch: Box::new(compiled_paths(*else_branch)),
        },
        NixExpr::Let { bindings, body } => NixExpr::Let {
            bindings: bindings
                .into_iter()
                .map(|binding| match binding {
                    Bind::Named { name, value, docs } => Bind::Named {
                        name,
                        value: compiled_paths(value),
                        docs,
                    },
                    Bind::NamedQuoted { name, value } => Bind::NamedQuoted {
                        name,
                        value: compiled_paths(value),
                    },
                    bind => bind,
                })
                .collect(),
            body: Box::new(compiled_paths(*body)),
        },
        other => other,
    }
}

/// The compiled file a mounted module is.
///
/// A `mount` names a module, and a module in the generated tree is its `.nix`: the path the
/// declaration wrote points at the source, which the target language cannot read.
pub fn compiled(expr: NixExpr) -> NixExpr {
    match expr {
        // An interpolated path whose *last* part is a literal suffix can still be rewritten:
        // `…/${u}/home.nxl` names a compiled file, while `…/${u}` names a directory only
        // evaluation can resolve.
        NixExpr::Path(literal) if literal.contains("${") => match literal.strip_suffix(".nxl") {
            Some(stem) => NixExpr::Path(format!("{stem}.nix")),
            None => NixExpr::Path(literal),
        },
        NixExpr::Path(literal) => {
            let written = if let Some(stem) = literal.strip_suffix(".nxl") {
                format!("{stem}.nix")
            } else if std::path::Path::new(&literal).extension().is_some() {
                literal
            } else {
                format!("{literal}/default.nix")
            };
            NixExpr::Path(written)
        }
        NixExpr::List(items) => NixExpr::List(items.into_iter().map(compiled).collect()),
        NixExpr::Attrs(bindings) => NixExpr::Attrs(
            bindings
                .into_iter()
                .map(|binding| match binding {
                    Bind::Named { name, value, docs } => Bind::Named {
                        name,
                        value: compiled(value),
                        docs,
                    },
                    Bind::NamedQuoted { name, value } => Bind::NamedQuoted {
                        name,
                        value: compiled(value),
                    },
                    Bind::NamedDynamic { name, value } => Bind::NamedDynamic {
                        name,
                        value: compiled(value),
                    },
                    other => other,
                })
                .collect(),
        ),
        NixExpr::Apply {
            function,
            arguments,
            trailing_record,
        } => NixExpr::Apply {
            function: Box::new(compiled(*function)),
            arguments: arguments.into_iter().map(compiled).collect(),
            trailing_record,
        },
        NixExpr::Lambda { param, body } => NixExpr::Lambda {
            param,
            body: Box::new(compiled(*body)),
        },
        NixExpr::Let { bindings, body } => NixExpr::Let {
            bindings: bindings
                .into_iter()
                .map(|binding| match binding {
                    Bind::Named { name, value, docs } => Bind::Named {
                        name,
                        value: compiled(value),
                        docs,
                    },
                    other => other,
                })
                .collect(),
            body: Box::new(compiled(*body)),
        },
        NixExpr::Select {
            base,
            path,
            fallback,
        } => NixExpr::Select {
            base: Box::new(compiled(*base)),
            path,
            fallback: fallback.map(|fallback| Box::new(compiled(*fallback))),
        },
        NixExpr::If {
            condition,
            then_branch,
            else_branch,
        } => NixExpr::If {
            condition: Box::new(compiled(*condition)),
            then_branch: Box::new(compiled(*then_branch)),
            else_branch: Box::new(compiled(*else_branch)),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn literal(source: &str, literal: &str) -> CorePath {
        CorePath {
            source: Arc::new(PathBuf::from(source)),
            literal: literal.to_string(),
        }
    }

    #[test]
    fn a_sibling_path_is_written_from_the_bundle() {
        assert_eq!(
            resolve(
                &literal("packages/x/default.nxl", "./patches/a.patch"),
                &OutputTarget::At(PathBuf::from("bundle.nix"))
            ),
            "./packages/x/patches/a.patch"
        );
    }

    #[test]
    fn a_path_out_of_the_module_is_normalized() {
        assert_eq!(
            resolve(
                &literal("home/profiles/a.nxl", "../../secrets"),
                &OutputTarget::At(PathBuf::from("bundle.nix"))
            ),
            "./secrets"
        );
    }

    #[test]
    fn a_root_anchored_path_is_written_from_the_output() {
        // Written deep in the tree, anchored at the root, and the output is at the root.
        assert_eq!(
            resolve(
                &literal(
                    "packages/haskell/nixfmt/default.nxl",
                    "@/modules/mixins/cargo.nxl"
                ),
                &OutputTarget::At(PathBuf::from("bundle.nix"))
            ),
            "./modules/mixins/cargo.nxl"
        );
        // The source does not matter: the anchor is the root whatever file writes it.
        assert_eq!(
            resolve(
                &literal("packages/a/default.nxl", "@/x.nxl"),
                &OutputTarget::At(PathBuf::from("bundle.nix"))
            ),
            resolve(
                &literal("x.nxl", "x.nxl"),
                &OutputTarget::At(PathBuf::from("bundle.nix"))
            )
        );
    }

    #[test]
    fn a_root_anchored_path_beside_its_source_steps_out_of_the_directory() {
        // `lib/values.nxl` says `@/x`, and the file it is written into sits in `lib/`.
        assert_eq!(
            resolve(
                &literal("lib/values.nxl", "@/x"),
                &OutputTarget::BesideSource
            ),
            "../x"
        );
    }

    #[test]
    fn a_path_that_escapes_the_output_keeps_its_steps() {
        assert_eq!(
            resolve(
                &literal("a/b/c.nxl", "../../../elsewhere"),
                &OutputTarget::At(PathBuf::from("out/bundle.nix"))
            ),
            "../elsewhere"
        );
    }

    #[test]
    fn an_absolute_path_is_left_alone() {
        assert_eq!(
            resolve(
                &literal("a.nxl", "/nix/store/x"),
                &OutputTarget::At(PathBuf::from("bundle.nix"))
            ),
            "/nix/store/x"
        );
        assert_eq!(
            resolve(
                &literal("a.nxl", "/nix/store/x"),
                &OutputTarget::BesideSource
            ),
            "/nix/store/x"
        );
    }

    #[test]
    fn the_output_beside_the_source_keeps_the_literal() {
        assert_eq!(
            resolve(
                &literal("packages/x/default.nxl", "./patches/a.patch"),
                &OutputTarget::BesideSource
            ),
            "./patches/a.patch"
        );
        assert_eq!(
            resolve(
                &literal("packages/x/default.nxl", "./."),
                &OutputTarget::BesideSource
            ),
            "./."
        );
    }

    #[test]
    fn an_unchanged_target_keeps_the_literal() {
        assert_eq!(
            resolve(
                &literal("packages/x/default.nxl", "@/a/b"),
                &OutputTarget::Unchanged
            ),
            "@/a/b"
        );
    }
}
