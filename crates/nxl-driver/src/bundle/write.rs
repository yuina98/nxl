//! Assembling the bundle text a caller writes.

use std::path::{Path, PathBuf};

use super::{into_bundle, package_file_expression};

/// The bundle text, the number of modules it holds, the files it still reads by path, and
/// every id it keys.
pub fn write(
    path: &Path,
    modules: &[(PathBuf, crate::Compiled)],
    values: &[(PathBuf, nxl_nix::NixExpr)],
    packages: &[(PathBuf, nxl_elab::CorePackage)],
    library: Option<&Path>,
) -> Result<(String, usize, Vec<String>), String> {
    let (attributes, count, referenced) = assemble(path, modules, values, packages, library)?;
    let expression = nxl_normal::bundle::wrap(attributes);
    Ok((nxl_nix::printer::print(&expression), count, referenced))
}

/// The same set without the `self` around it, for a caller that binds the name itself — the
/// generated flake, which carries the modules beside its outputs.
pub fn assemble(
    path: &Path,
    modules: &[(PathBuf, crate::Compiled)],
    values: &[(PathBuf, nxl_nix::NixExpr)],
    packages: &[(PathBuf, nxl_elab::CorePackage)],
    library: Option<&Path>,
) -> Result<(nxl_nix::NixExpr, usize, Vec<String>), String> {
    let mut ids: Vec<String> = modules
        .iter()
        .map(|(source, _)| nxl_normal::bundle::id_of(&source.display().to_string()))
        .chain(
            values
                .iter()
                .map(|(source, _)| nxl_normal::bundle::id_of(&source.display().to_string())),
        )
        .collect();
    let mut lowered = Vec::new();
    for (source, compiled) in modules {
        let module = compiled.module().expect("a module");
        let file = std::fs::read_to_string(source).unwrap_or_default();
        let built = nxl_normal::lower::Module {
            source: source.display().to_string(),
            line: crate::line_of(&file, module.span.start),
            file: source.clone(),
            text: file,
            options: module.options.clone(),
            self_path: module.self_path.clone(),
            params: module.params.clone(),
            target: nxl_normal::rebase::OutputTarget::At(path.to_path_buf()),
            link: nxl_normal::lower::LinkMode::Bundled {
                base: nxl_nix::NixExpr::ident("self"),
            },
            context: compiled.context.clone(),
            // The bundle holds every library file, so a reference selects its entry and no
            // value is inlined.
            library: None,
            display: compiled.display_path.clone(),
            tree: nxl_normal::normalize(&module.statements, &module.span).tree,
        };
        lowered.push((
            nxl_normal::bundle::id_of(&source.display().to_string()),
            built.lower(),
        ));
    }
    // A file that is a plain expression — an overlay, `dir/module.nxl` — is named by
    // path from its callers, and the bundle holds it like any other.
    for (source, expression) in values {
        // The expression reaches the bundle with its `.nxl` spelling intact: that spelling is
        // what tells a module reference from a file a caller reads as a path, and the bundle
        // compiles what it leaves alone after linking.
        lowered.push((
            nxl_normal::bundle::id_of(&source.display().to_string()),
            expression.clone(),
        ));
    }

    // The standard library travels with the compiler, so the bundle holds it too: a module
    // that reads `@std/nix` selects the entry instead of a path that exists nowhere. Every
    // file is written whether or not the tree names it, so two trees that compile the same
    // source hold the same bundle.
    for (name, _) in nxl_std::files() {
        let std_path = std::path::PathBuf::from(format!("{}{name}.nxl", nxl_std::PREFIX));
        let Some(compiled) = crate::compile_std(&std_path) else {
            continue;
        };
        let Some(expression) =
            nxl_normal::value::file(&compiled.items, &into_bundle(path, &std_path))
        else {
            continue;
        };
        let id = nxl_normal::bundle::id_of(&std_path.display().to_string());
        ids.push(id.clone());
        lowered.push((id, expression));
    }

    // The package table: one entry per declared package, keyed by the name the declaration
    // gives it. The expression is the function the file compiles to; a file that declares
    // several packages is one expression that returns them by name, and `keyed` says so. The
    // flake hands the table to the package module it generates.
    if !packages.is_empty() {
        let mut files = Vec::new();
        let mut keyed = Vec::new();
        let mut overlay = Vec::new();
        let mut seen: std::collections::BTreeMap<&str, &Path> = std::collections::BTreeMap::new();
        let mut by_source: std::collections::BTreeMap<&Path, Vec<&str>> =
            std::collections::BTreeMap::new();
        for (source, package) in packages {
            let name = package.declared_name();
            if let Some(first) = seen.insert(name, source.as_path()) {
                return Err(format!(
                    "package `{name}` is declared in both `{}` and `{}`; a name names one package",
                    first.display(),
                    source.display()
                ));
            }
            by_source.entry(source.as_path()).or_default().push(name);
            // `as overlay` is a property of the package, not of the file, so the names are
            // collected as a list of their own.
            if package.overlay {
                overlay.push(name.to_string());
            }
        }
        for (source, declared) in by_source {
            let id = nxl_normal::bundle::id_of(&source.display().to_string());
            let Some((expression, keyed_file)) = package_file_expression(
                source,
                library,
                nxl_normal::rebase::OutputTarget::At(path.to_path_buf()),
                nxl_normal::lower::LinkMode::Bundled {
                    base: nxl_nix::NixExpr::ident("self"),
                },
            ) else {
                continue;
            };
            for name in declared {
                files.push(nxl_nix::Bind::Named {
                    name: name.to_string(),
                    value: nxl_nix::NixExpr::select(
                        nxl_nix::NixExpr::ident("self"),
                        [nxl_nix::Selector::Quoted(id.clone())],
                    ),
                    docs: Vec::new(),
                });
                if keyed_file {
                    keyed.push(nxl_nix::Bind::Named {
                        name: name.to_string(),
                        value: nxl_nix::NixExpr::Bool(true),
                        docs: Vec::new(),
                    });
                }
            }
            if let Some(last) = lowered.iter_mut().find(|(other, _)| *other == id) {
                last.1 = expression;
            } else {
                lowered.push((id.clone(), expression));
                ids.push(id);
            }
        }
        let entry = nxl_nix::NixExpr::attrs(vec![
            nxl_nix::Bind::Named {
                name: nxl_core::protocol::BundleTableSpec::FIELD_FILES.into(),
                value: nxl_nix::NixExpr::attrs(files),
                docs: Vec::new(),
            },
            nxl_nix::Bind::Named {
                name: nxl_core::protocol::BundleTableSpec::FIELD_KEYED.into(),
                value: nxl_nix::NixExpr::attrs(keyed),
                docs: Vec::new(),
            },
            nxl_nix::Bind::Named {
                name: nxl_core::protocol::BundleTableSpec::FIELD_OVERLAY.into(),
                value: nxl_nix::NixExpr::list(
                    overlay
                        .iter()
                        .map(|name| nxl_nix::NixExpr::string(name.clone()))
                        .collect(),
                ),
                docs: Vec::new(),
            },
        ]);
        let key = nxl_core::protocol::BundleTableSpec::ATTR_KEY;
        ids.push(key.to_string());
        lowered.push((key.to_string(), entry));
    }

    let attributes = nxl_normal::bundle::attributes(lowered);
    // The paths the bundle still names by hand: a userscript, a patch, an extension
    // directory, a `dev/` helper. Those are files the tree keeps as they are; a generated
    // module among them would be a reference the bundle cannot carry.
    let referenced = nxl_nix::paths(&nxl_normal::bundle::wrap(attributes.clone()));
    Ok((attributes, modules.len(), referenced))
}
