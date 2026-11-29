//! One test per language feature, in the order the reference walks them: expressions, types,
//! configuration bodies, packages and the flake surface.
//!
//! Each test compiles a snippet the way the driver does — parse, lower, elaborate, normalize,
//! lower to the target language — and asserts on the text or on the diagnostics. The generated
//! text is what a reader of the `.nix` file sees, so the assertions name that text rather than
//! an internal shape.
//!
//! The features live in one test binary and one submodule each, so a case is found by the part
//! of the language it names and the whole suite links once; the helpers below are what the
//! submodules call.

mod expr_and_pattern;
mod modules_and_options;
mod packages_and_flakes;
mod types_and_effects;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_diagnostics::Diagnostic;
use nxl_elab::{NoFiles, Summary, TopItem, World};
use nxl_syntax::{lower, parse};

pub struct Compiled {
    items: Vec<TopItem>,
    diagnostics: Vec<Diagnostic>,
    /// What the normalizer could not lower, as the driver reports it.
    unsupported: Vec<String>,
}

pub fn compile(source: &str) -> Compiled {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("test.nxl")));
    let tree = Arc::new(lowered.file);
    let world = World::build(tree.clone(), Path::new("test.nxl"), &NoFiles);
    let elaborated = nxl_elab::elaborate(
        &tree,
        Path::new("test.nxl"),
        &Summary::default(),
        &world,
        &nxl_lock::Lockfile::default(),
    );
    // The driver reports a scalar written twice and a shape the target language cannot hold;
    // both are decided while normalizing a module body.
    let mut unsupported = Vec::new();
    for item in &elaborated.items {
        let TopItem::Module(module) = item else {
            continue;
        };
        let normalized = nxl_normal::normalize(&module.statements, &module.span);
        for (message, _) in normalized.unsupported {
            unsupported.push(message);
        }
        for conflict in normalized.conflicts {
            unsupported.push(conflict.message);
        }
    }
    Compiled {
        items: elaborated.items,
        diagnostics: elaborated.diagnostics,
        unsupported,
    }
}

/// The Nix text of a module body, as the compiler writes it beside the source.
pub fn module(source: &str) -> String {
    let compiled = compile(source);
    let errors: Vec<&Diagnostic> = compiled
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled
        .items
        .iter()
        .find_map(|item| match item {
            TopItem::Module(module) if !module.template => Some(module),
            _ => None,
        })
        .expect("a placed module");
    let text = std::fs::read_to_string("test.nxl").unwrap_or_default();
    let _ = text;
    let tree = nxl_normal::normalize(&module.statements, &module.span);
    assert!(
        tree.unsupported.is_empty(),
        "unsupported: {:?}",
        tree.unsupported
    );
    nxl_nix::printer::print(&nxl_normal::rebase::compiled_paths(
        nxl_normal::lower::Module {
            source: "test.nxl".into(),
            display: "test.nxl".into(),
            line: 1,
            file: "test.nxl".into(),
            text: source.to_string(),
            options: module.options.clone(),
            self_path: module.self_path.clone(),
            params: module.params.clone(),
            target: nxl_normal::rebase::OutputTarget::BesideSource,
            link: nxl_normal::lower::LinkMode::Standalone,
            context: nxl_std::default_context(),
            library: None,
            tree: tree.tree,
        }
        .lower(),
    ))
}

/// The Nix text of a value file: `let` bindings and one expression.
pub fn value(source: &str) -> String {
    let compiled = compile(source);
    let errors: Vec<&Diagnostic> = compiled
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let beside = nxl_normal::lower::Lowering::new(
        nxl_normal::rebase::OutputTarget::BesideSource,
        "test.nxl",
    );
    let expression = nxl_normal::value::file(&compiled.items, &beside).expect("a value");
    nxl_nix::printer::print(&expression)
}

pub fn package(source: &str) -> String {
    let compiled = compile(source);
    let errors: Vec<&Diagnostic> = compiled
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let package = compiled
        .items
        .iter()
        .find_map(|item| match item {
            TopItem::Package(package) => Some(package),
            _ => None,
        })
        .expect("a package");
    nxl_nix::printer::print(
        &nxl_normal::package::Package {
            package,
            source: "test.nxl".into(),
            target: nxl_normal::rebase::OutputTarget::BesideSource,
            link: nxl_normal::lower::LinkMode::Standalone,
            version: None,
            answers: None,
            generics: package.generics.clone(),
            form: nxl_normal::package::Form::File,
        }
        .lower(),
    )
}

pub fn messages(source: &str) -> Vec<String> {
    let compiled = compile(source);
    let mut messages: Vec<String> = compiled
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.render(source))
        .collect();
    messages.extend(compiled.unsupported);
    messages
}

pub fn fails(source: &str, expected: &str) {
    let messages = messages(source);
    assert!(
        messages.iter().any(|message| message.contains(expected)),
        "expected `{expected}` in {messages:#?}"
    );
}
