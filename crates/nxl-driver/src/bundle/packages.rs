//! The `default.nix` a package file compiles to, which the bundle's package table holds.

use std::path::Path;

/// The `default.nix` a package file compiles to: the function the engine applies.
///
/// One package is the file's value; several are the fields of a record a caller reads by
/// name, which is the shape the engine imports such a file for.
pub fn package_file_expression(
    source: &Path,
    library: Option<&Path>,
    target: nxl_normal::rebase::OutputTarget,
    link: nxl_normal::lower::LinkMode,
) -> Option<(nxl_nix::NixExpr, bool)> {
    let compiled = crate::compile(source, library);
    if compiled.has_errors() {
        return None;
    }
    let declared: Vec<&nxl_elab::CorePackage> = compiled
        .items
        .iter()
        .filter_map(|item| match item {
            nxl_elab::TopItem::Package(package) => Some(package),
            _ => None,
        })
        .collect();
    if declared.is_empty() {
        return None;
    }
    let lock = nxl_lock::Lockfile::beside(source);
    // The answers, by node id, so a package this file writes as a value reads the same
    // `@witness` the declaration beside it does.
    let answers: std::collections::BTreeMap<String, String> = lock.answers();
    let lowered: Vec<(String, nxl_nix::NixExpr)> = declared
        .iter()
        .map(|package| {
            (
                package.declared_name().to_string(),
                nxl_normal::package::Package {
                    package,
                    source: source.display().to_string(),
                    target: target.clone(),
                    link: link.clone(),
                    // A value that names its node is read from that node; one that does not
                    // is read under `<package>.<binding>`, which is where `nxl update` records
                    // it. Locks written before a tracked version took its binding's name hold
                    // the answer on the source node, `src`.
                    version: package
                        .version_witness
                        .as_deref()
                        .and_then(|id| lock.version_by_id(id))
                        .or_else(|| {
                            package.version_binding.as_deref().and_then(|binding| {
                                lock.version_of(package.declared_name(), binding)
                            })
                        })
                        .or_else(|| lock.version_of(package.declared_name(), "src"))
                        .map(str::to_string),
                    answers: Some(&answers),
                    generics: package.generics.clone(),
                    form: nxl_normal::package::Form::File,
                }
                .lower(),
            )
        })
        .collect();
    Some(match lowered.as_slice() {
        [(_, only)] => (only.clone(), false),
        many => (
            nxl_nix::NixExpr::Lambda {
                param: nxl_nix::Param::Record {
                    fields: vec![("pkgs".into(), None)],
                    rest: false,
                },
                body: Box::new(nxl_nix::NixExpr::attrs(
                    many.iter()
                        .map(|(name, value)| nxl_nix::Bind::Named {
                            name: name.clone(),
                            // The engine hands such a file the package set and reads the values
                            // it returns, so each one is applied here.
                            value: nxl_nix::NixExpr::apply(
                                nxl_nix::NixExpr::apply(
                                    nxl_nix::NixExpr::select(
                                        nxl_nix::NixExpr::select(
                                            nxl_nix::NixExpr::ident("pkgs"),
                                            [nxl_nix::Selector::Name("lib".into())],
                                        ),
                                        [nxl_nix::Selector::Name("callPackageWith".into())],
                                    ),
                                    vec![nxl_nix::NixExpr::ident("pkgs")],
                                ),
                                vec![value.clone(), nxl_nix::NixExpr::attrs(Vec::new())],
                            ),
                            docs: Vec::new(),
                        })
                        .collect(),
                )),
            },
            true,
        ),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_witnessed_version_is_read_from_its_node() {
        // The source states the version before the last bump; the lock holds the answer
        // under the id the annotation names.
        let base = std::env::temp_dir().join(format!("nxl-witness-version-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("a directory");
        let source = base.join("default.nxl");
        std::fs::write(
            &source,
            "package demo<Sys: BuildEnv> {\n  version = @witness(\"demo/release\", githubReleases { owner = \"o\", repo = \"r\" }) \"1.0.0\"\n  src = ./.\n}\n",
        )
        .expect("a source");
        std::fs::write(
            base.join("nxl.lock"),
            "version = 1\n\n[nodes.\"demo/release\"]\ntype = \"settled\"\nvalue = \"1.2.0\"\n",
        )
        .expect("a lock");
        let compiled = crate::compile(&source, None);
        let package = compiled
            .items
            .iter()
            .find_map(|item| match item {
                nxl_elab::TopItem::Package(package) => Some(package),
                _ => None,
            })
            .expect("a package");
        assert_eq!(package.version_witness.as_deref(), Some("demo/release"));
        let Some((expression, _)) = super::package_file_expression(
            &source,
            None,
            nxl_normal::rebase::OutputTarget::BesideSource,
            nxl_normal::lower::LinkMode::Standalone,
        ) else {
            panic!("a package file");
        };
        let printed = nxl_nix::printer::print(&expression);
        assert!(printed.contains("1.2.0"), "{printed}");
        assert!(!printed.contains("1.0.0"), "{printed}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
