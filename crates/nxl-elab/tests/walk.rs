//! `nxl_elab::core::visit` is the walk every reader of Core uses, so what it reaches is the
//! whole of what a reader can answer for: a piece of a configuration nested in a loop is as
//! findable as one written at the top, and a value stated in a pattern or an annotation is an
//! expression like any other.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_elab::core::{visit, visit_option, visit_statement};
use nxl_elab::{Summary, TopItem, TypedExpr, World};
use nxl_syntax::{lower, parse};

fn items(source: &str) -> Vec<TopItem> {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("walk.nxl")));
    let tree = Arc::new(lowered.file);
    let loader = nxl_elab::MemoryFiles::new();
    let world = World::build(tree.clone(), Path::new("walk.nxl"), &loader);
    let elaborated = nxl_elab::elaborate(
        &tree,
        Path::new("walk.nxl"),
        &Summary::default(),
        &world,
        &nxl_lock::Lockfile::default(),
    );
    assert!(
        elaborated.diagnostics.is_empty(),
        "the source has to check: {:?}",
        elaborated
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.render(source))
            .collect::<Vec<_>>()
    );
    elaborated.items
}

/// Every node the walk reaches, as the text the node covers.
fn reached(source: &str, expression: &TypedExpr) -> Vec<String> {
    let mut seen = Vec::new();
    visit(expression, &mut |node: &TypedExpr| {
        seen.push(
            source[node.span.start as usize..node.span.end as usize]
                .replace('\n', " ")
                .to_string(),
        );
        false
    });
    seen
}

#[test]
fn a_piece_nested_in_a_loop_is_reached() {
    let source = "({ cfg }) => host(\"x86_64-linux\") {\n  for u in cfg.users {\n    for m in u.modules {\n      mount m\n    }\n  }\n}\n";
    let items = items(source);
    let TopItem::Value(value) = &items[0] else {
        panic!("a file that is one value");
    };
    let seen = reached(source, value);
    // `m` is written in the inner loop's body, so reaching it is what says the walk descends
    // into a piece that a piece holds rather than stopping at the outer one.
    assert!(seen.iter().any(|node| node == "m"), "{seen:?}");
}

#[test]
fn a_default_stated_by_a_pattern_is_reached() {
    let source = "let f = ({ a ? 2 }) => a\nf\n";
    let items = items(source);
    let TopItem::Let { value, .. } = &items[0] else {
        panic!("a let");
    };
    let seen = reached(source, value);
    assert!(seen.iter().any(|node| node == "2"), "{seen:?}");
}

#[test]
fn a_statement_reaches_the_keys_a_dynamic_emit_writes() {
    let source = "module(...) m {\n  let name = \"x\"\n  emit systemd.services.${name} = { }\n}\n";
    let items = items(source);
    let TopItem::Module(module) = &items[0] else {
        panic!("a module");
    };
    let mut seen: Vec<String> = Vec::new();
    for statement in &module.statements {
        visit_statement(statement, &mut |node: &TypedExpr| {
            seen.push(source[node.span.start as usize..node.span.end as usize].to_string());
            false
        });
    }
    assert!(seen.iter().any(|node| node == "name"), "{seen:?}");
}

#[test]
fn an_option_reaches_the_argument_of_an_annotation() {
    let source = "module(config, lib) {\n  options {\n    @example(8080)\n    port: Int = 1\n      assert self > 0 else \"positive\"\n  }\n}\n";
    let items = items(source);
    let TopItem::Module(module) = &items[0] else {
        panic!("a module");
    };
    let option = &module.options[0];
    let mut seen: Vec<String> = Vec::new();
    visit_option(option, &mut |node: &TypedExpr| {
        seen.push(source[node.span.start as usize..node.span.end as usize].to_string());
        false
    });
    assert!(seen.iter().any(|node| node == "8080"), "{seen:?}");
    // `self` in an assertion is the value the option's `apply` receives, so what the walk
    // reaches is the condition the read sits in rather than a name of its own.
    assert!(seen.iter().any(|node| node == "> 0"), "{seen:?}");
    assert!(seen.iter().any(|node| node == "\"positive\""), "{seen:?}");
}
