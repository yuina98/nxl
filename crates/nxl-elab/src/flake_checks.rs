//! What a configuration export promises, checked before anything is generated.
//!
//! Two of these are facts about the declaration itself: which package set a standalone Home
//! Manager needs, and whether the framework's input is declared. The third — whether a
//! mounted module reads a name its framework does not bind — is a fact about the file the
//! declaration mounts, so it is answered where the files are compiled (`nxl-driver`), against
//! the context `@std/flake` states for the slot.

use nxl_syntax::ast;

use nxl_diagnostics::{Code, Diagnostic, Span};

/// The constructor a standalone Home Manager is declared by.
const HOME_CONSTRUCTOR: &str = "home";

/// `E0505`: `self.repoOverlay` names a layer built from `export packages`, so a declaration
/// that reads it has to have one.
pub fn anchor_without_packages(span: &Span) -> Diagnostic {
    Diagnostic::error(
        Code::Structure,
        span.clone(),
        "`self.repoOverlay` is this repository's own layer, which `export packages` builds: declare the export, or write the chain without it",
    )
    .with_rule("E0505")
}

/// Whether a value reads `self`, the name the anchor is written with.
fn mentions_self(expr: &ast::Expr) -> bool {
    match &expr.kind {
        ast::ExprKind::Name(name) => name == "self",
        ast::ExprKind::Field { base, .. } => mentions_self(base),
        ast::ExprKind::List(items) => items.iter().any(mentions_self),
        ast::ExprKind::Record(record) => record.entries.iter().any(|entry| match &entry.value {
            ast::RecordValue::Expr(value) => mentions_self(value),
            _ => false,
        }),
        ast::ExprKind::Call { callee, arguments } => {
            mentions_self(callee) || arguments.iter().any(mentions_self)
        }
        ast::ExprKind::Binary { left, right, .. } => mentions_self(left) || mentions_self(right),
        // `env { base; overlays }`: the chain a host's set is built from.
        ast::ExprKind::Env(env) => env
            .items
            .iter()
            .any(|item| item.value.as_ref().is_some_and(mentions_self)),
        ast::ExprKind::Ascribe { value, .. } | ast::ExprKind::Attributed { value, .. } => {
            mentions_self(value)
        }
        ast::ExprKind::If(branch) => {
            mentions_self(&branch.condition)
                || mentions_self(&branch.then_branch)
                || branch.else_branch.as_deref().is_some_and(mentions_self)
        }
        _ => false,
    }
}

/// `E0503`: a standalone Home Manager is built from a package set, so the declaration has to
/// say which one.
pub fn standalone_needs_environment(span: &Span, configuration: &str) -> Diagnostic {
    Diagnostic::error(
        Code::Structure,
        span.clone(),
        format!("`{configuration}` is a standalone Home Manager: it needs `env = <environment>`"),
    )
    .with_rule("E0503")
}

/// `E0504`: the framework's input has to be declared for the block that uses it.
pub fn missing_framework_input(span: &Span, input: &str) -> Diagnostic {
    Diagnostic::error(
        Code::Name,
        span.clone(),
        format!("`{input}` is used here but not declared; add `flake {input} = \"…\"` to `inputs`"),
    )
    .with_rule("E0504")
}

/// `E0508`: a slot of configurations states no context, so what its modules may read is not
/// known.
pub fn missing_context(span: &Span, slot: &str) -> Diagnostic {
    Diagnostic::error(
        Code::Name,
        span.clone(),
        format!(
            "`{slot}` states no context in `@std/flake`: write a `type Context_{slot} = {{ … }}` naming what a module it mounts may read"
        ),
    )
    .with_rule("E0508")
}

/// The checks a flake declaration answers on its own.
pub fn check(file: &nxl_syntax::ast::File) -> Vec<Diagnostic> {
    let mut checks: Vec<Diagnostic> = Vec::new();
    // Both are answered by the declaration alone. A package's platforms against the system
    // it was written for need the package table, and happen in the lowering.
    let declared_inputs: Vec<String> = file
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ast::ItemKind::Flake(flake) => flake.inputs.as_ref(),
            _ => None,
        })
        .flat_map(|inputs| inputs.entries.iter().map(|e| e.name.clone()))
        .collect();
    // An export normally sits inside `flake { … }`; a top-level one is read as well, because
    // the parser accepts it and the check must see both spellings.
    let mut exports: Vec<&ast::ExportDecl> = Vec::new();
    for item in &file.items {
        match &item.kind {
            ast::ItemKind::Export(export) => exports.push(export),
            ast::ItemKind::Flake(flake) => exports.extend(flake.exports.iter()),
            _ => {}
        }
    }
    // `self.repoOverlay` is the point this repository's own packages enter the chain, and the
    // overlay is built from the package table: a declaration that names it without
    // `export packages` has nothing for it to point at.
    let packages_export = exports
        .iter()
        .find(|export| matches!(export.target, ast::ExportTarget::Packages { .. }));
    let exports_packages = packages_export.is_some();
    if !exports_packages {
        // A set the declaration `let` binds is read by a host's `env`, so the anchor may be
        // named beside the export rather than inside it.
        for item in &file.items {
            if let ast::ItemKind::Let(binding) = &item.kind
                && mentions_self(&binding.value)
            {
                checks.push(anchor_without_packages(&binding.span));
            }
        }
    }
    for export in exports {
        let ast::ExportTarget::Configs { slot, entries } = &export.target else {
            continue;
        };
        // What a module mounted in this slot may read is the context `@std/flake` states for
        // it; a slot that states none would silently drop the names the module reads.
        if nxl_std::context(slot).is_none() {
            checks.push(missing_context(&export.span, slot));
        }
        for entry in entries {
            // `alice = home("…") { … }`: the constructor and its body sit in the value, not in
            // the entry's own fields, which the parser leaves empty for this spelling.
            let host = entry.value.as_ref().and_then(|value| match &value.kind {
                ast::ExprKind::Host(host) => Some(host),
                _ => None,
            });
            let constructor = host
                .map(|host| host.constructor.clone())
                .unwrap_or_else(|| entry.constructor.clone());
            let items: &[ast::ExportOption] = host
                .map(|host| host.items.as_slice())
                .unwrap_or(&entry.items);
            if !exports_packages {
                for item in items {
                    if let Some(value) = &item.value
                        && mentions_self(value)
                    {
                        checks.push(anchor_without_packages(&item.span));
                    }
                }
            }
            let standalone = constructor == HOME_CONSTRUCTOR;
            let embedded = items.iter().any(|item| item.head.join(".") == "homeUsers");
            if standalone && !items.iter().any(|item| item.head.join(".") == "env") {
                checks.push(standalone_needs_environment(&entry.span, &entry.name));
            }
            // The input a Home Manager block needs is the one the library says the framework
            // comes from.
            let framework = nxl_std::constructors().1.input;
            if (standalone || embedded) && !declared_inputs.iter().any(|input| *input == framework)
            {
                checks.push(missing_framework_input(&entry.span, &framework));
            }
        }
    }

    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_standalone_home_without_an_input_is_reported() {
        let parsed = nxl_syntax::parse(
            "flake { export homeConfigurations { alice = home(\"x86_64-linux\") { } } }\n",
        );
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let lowered = nxl_syntax::lower(
            parsed.syntax(),
            std::sync::Arc::new(std::path::PathBuf::from("test.nxl")),
        );
        let checks = check(&lowered.file);
        assert!(
            checks
                .iter()
                .any(|check| check.message.contains("home-manager")),
            "{checks:#?}"
        );
    }

    #[test]
    fn an_anchor_without_a_package_export_is_reported() {
        let parsed = nxl_syntax::parse(
            "let MainEnv = env {\n  base = inputs.nixpkgs\n  overlays = [ self.repoOverlay ]\n}\n\nflake {\n  export nixosConfigurations {\n    host1 = host(\"x86_64-linux\") { env = MainEnv }\n  }\n}\n",
        );
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let lowered = nxl_syntax::lower(
            parsed.syntax(),
            std::sync::Arc::new(std::path::PathBuf::from("test.nxl")),
        );
        let checks = check(&lowered.file);
        assert!(
            checks.iter().any(|check| check.rule == Some("E0505")),
            "{checks:#?}"
        );
    }

    #[test]
    fn an_anchor_beside_a_package_export_is_fine() {
        let parsed = nxl_syntax::parse(
            "let MainEnv = env {\n  base = inputs.nixpkgs\n  overlays = [ self.repoOverlay ]\n}\n\nflake {\n  export packages from ./packages/** { env = MainEnv }\n  export nixosConfigurations {\n    host1 = host(\"x86_64-linux\") { env = MainEnv }\n  }\n}\n",
        );
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let lowered = nxl_syntax::lower(
            parsed.syntax(),
            std::sync::Arc::new(std::path::PathBuf::from("test.nxl")),
        );
        let checks = check(&lowered.file);
        assert!(
            !checks.iter().any(|check| check.rule == Some("E0505")),
            "{checks:#?}"
        );
    }

    fn checks_of(text: &str) -> Vec<Diagnostic> {
        let parsed = nxl_syntax::parse(text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let lowered = nxl_syntax::lower(
            parsed.syntax(),
            std::sync::Arc::new(std::path::PathBuf::from("test.nxl")),
        );
        check(&lowered.file)
    }

    #[test]
    fn a_slot_of_configurations_states_a_context() {
        let checks =
            checks_of("flake {\n  export custom {\n    box = host(\"x86_64-linux\") { }\n  }\n}\n");
        assert!(
            checks.iter().any(|check| check.rule == Some("E0508")),
            "{checks:#?}"
        );
        // The three slots the library states have a context, so they are not reported.
        let checks = checks_of(
            "flake {\n  export nixosConfigurations {\n    box = host(\"x86_64-linux\") { }\n  }\n}\n",
        );
        assert!(
            !checks.iter().any(|check| check.rule == Some("E0508")),
            "{checks:#?}"
        );
    }

    #[test]
    fn a_package_export_needs_no_library_binding() {
        let checks = checks_of(
            "flake {\n  export packages from ./packages/** { env = env { base = inputs.nixpkgs; overlays = [ ]; } }\n}\n",
        );
        assert!(
            !checks.iter().any(|check| check.rule == Some("E0507")),
            "{checks:#?}"
        );
    }
}
