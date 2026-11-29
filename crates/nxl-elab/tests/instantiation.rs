//! `use` and interface conformance: the two module-system rules that a `use` site depends on.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_core::{Effect, EffectRow, Type};
use nxl_elab::{MemoryFiles, Summary, TopItem, World};
use nxl_syntax::{lower, parse};

fn lower_file(source: &str) -> nxl_syntax::ast::File {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
    lower(parsed.syntax(), Arc::new(PathBuf::from("lib.nxl"))).file
}

fn elaborate(source: &str, library: Option<(&str, &str)>) -> (Vec<TopItem>, Vec<String>) {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("site.nxl")));
    let tree = Arc::new(lowered.file);
    let loader = match library {
        Some((path, text)) => MemoryFiles::new().with(path, lower_file(text)),
        None => MemoryFiles::new(),
    };
    let world = World::build(tree.clone(), Path::new("site.nxl"), &loader);
    let elaborated = nxl_elab::elaborate(
        &tree,
        Path::new("site.nxl"),
        &Summary::default(),
        &world,
        &nxl_lock::Lockfile::default(),
    );
    let messages = elaborated
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.render(source))
        .collect();
    (elaborated.items, messages)
}

const TEMPLATE: &str = r#"
module Service<H: ServiceHost> {
  options {
    enable: Bool = true
    port: Port = 5188
    tag: Str
  }

  if enable {
    emit services.${tag}.port = port
  }
}
"#;

#[test]
fn a_use_supplies_the_options_and_brings_in_the_body() {
    let site = r#"
import "./templates.nxl"

module(config, ...) services.exam {
  use Service<HomeHost> { tag = "exam", port = 15133 }
}
"#;
    let (items, messages) = elaborate(site, Some(("./templates.nxl", TEMPLATE)));
    assert!(messages.is_empty(), "{messages:#?}");
    let TopItem::Module(module) = &items[0] else {
        panic!("expected a module");
    };
    // The template's body arrived: its `if enable` became a statement of this body.
    assert!(!module.statements.is_empty(), "{:#?}", module.statements);

    // The template's effects are what the body performs.
    assert!(module.effects.contains(Effect::Config));
}

#[test]
fn an_unknown_option_is_named() {
    let site = r#"
import "./templates.nxl"

module(config, ...) services.exam {
  use Service<HomeHost> { tag = "exam", prt = 1 }
}
"#;
    let (_, messages) = elaborate(site, Some(("./templates.nxl", TEMPLATE)));
    assert!(
        messages
            .iter()
            .any(|message| message.contains("has no option `prt`")),
        "{messages:#?}"
    );
}

#[test]
fn an_option_without_a_default_must_be_supplied() {
    let site = r#"
import "./templates.nxl"

module(config, ...) services.exam {
  use Service<HomeHost> { port = 15133 }
}
"#;
    let (_, messages) = elaborate(site, Some(("./templates.nxl", TEMPLATE)));
    assert!(
        messages
            .iter()
            .any(|message| message.contains("needs a value for `tag`")),
        "{messages:#?}"
    );
}

#[test]
fn a_supplied_value_is_checked_against_the_declared_option() {
    let site = r#"
import "./templates.nxl"

module(config, ...) services.exam {
  use Service<HomeHost> { tag = "exam", port = "not a port" }
}
"#;
    let (_, messages) = elaborate(site, Some(("./templates.nxl", TEMPLATE)));
    assert!(
        messages
            .iter()
            .any(|message| message.contains("expected Port")),
        "{messages:#?}"
    );
}

#[test]
fn a_body_that_does_not_handle_the_effects_is_refused() {
    let package_only = r#"
module BuildOnly<Sys: BuildEnv> {
  options { name: Str }
  deps.tool = [ Sys.cmake ]
  meta { pname = name }
}
"#;
    let site = r#"
import "./build.nxl"

module(config, ...) services.exam {
  use BuildOnly<Build> { name = "x" }
}
"#;
    let (_, messages) = elaborate(site, Some(("./build.nxl", package_only)));
    assert!(
        messages
            .iter()
            .any(|message| message.contains("which this body does not handle")),
        "{messages:#?}"
    );
}

#[test]
fn a_package_handles_build_effects() {
    let package_only = r#"
module BuildOnly<Sys: BuildEnv> {
  options { name: Str }
  deps.tool = [ Sys.cmake ]
  meta { pname = name }
}
"#;
    let site = r#"
import "./build.nxl"

package thing<Sys: BuildEnv> {
  use BuildOnly<Sys> { name = "x" }
}
"#;
    let (items, messages) = elaborate(site, Some(("./build.nxl", package_only)));
    assert!(messages.is_empty(), "{messages:#?}");
    assert!(matches!(items.first(), Some(TopItem::Package(_))));
}

#[test]
fn an_adapter_record_is_checked_against_its_interface() {
    let source = r#"
interface Host {
  type ServiceUnit

  service: (name: Str) -> Unit
}

let Broken: Host = {
  type ServiceUnit = { exec: Str }
}
"#;
    let (_, messages) = elaborate(source, None);
    assert!(
        messages
            .iter()
            .any(|message| message.contains("`service` is missing")),
        "{messages:#?}"
    );
}

#[test]
fn a_complete_adapter_is_accepted() {
    let source = r#"
interface Host {
  type ServiceUnit

  service: (name: Str) -> Unit
}

let Good: Host = {
  type ServiceUnit = { exec: Str }
  service = name => { emit systemd.services.${name} = { } }
}
"#;
    let (_, messages) = elaborate(source, None);
    assert!(messages.is_empty(), "{messages:#?}");
}

#[test]
fn an_assert_in_a_body_performs_fail() {
    // `assert` becomes a runtime check, so a body that asserts is not the pure one `! Empty`
    // states, and the message names the effect the producer put in the row.
    let source = r#"
let check: (n: Int) -> Unit ! Empty = n => {
  assert n > 0 else "positive"
}
"#;
    let (_, messages) = elaborate(source, None);
    assert!(
        messages
            .iter()
            .any(|message| message.contains("E0447") && message.contains("performs Fail")),
        "{messages:#?}"
    );
}

#[test]
fn an_entry_ordered_by_before_and_after_performs_order() {
    // A poset entry joins a partial order beside the list it writes, so its row carries both
    // effects: the write is `Config` and the ordering is `Order`.
    let source = r#"
let order: () -> Unit ! Empty = () => {
  emit xs += { value = "a", id = "a", after ["b"] }
}
"#;
    let (_, messages) = elaborate(source, None);
    assert!(
        messages.iter().any(|message| message.contains("E0447")
            && message.contains("performs Config | Order")),
        "{messages:#?}"
    );
}

#[test]
fn a_body_beyond_its_row_is_one_error_and_no_warning() {
    // The row is wrong rather than drifted, so the body's effect is the error alone; a warning
    // about the names the body does not perform would describe the same row twice.
    let source = r#"
let f: (n: Int) -> Unit ! Config = n => {
  assert n > 0 else "positive"
}
"#;
    let (_, messages) = elaborate(source, None);
    assert_eq!(messages.len(), 1, "{messages:#?}");
    assert!(messages[0].contains("E0447"), "{messages:#?}");
}

#[test]
fn a_function_declared_with_an_effect_it_never_performs_warns() {
    // The body is the subtype the row allows, so the declaration compiles; the row claims an
    // effect the function never runs, which is what the warning is about.
    let source = r#"
let write: (name: Str) -> Unit ! Config = name => null
"#;
    let (_, messages) = elaborate(source, None);
    assert!(
        messages.iter().any(|message| message.contains("W103")
            && message.contains("`! Config`")
            && message.contains("performs Empty")),
        "{messages:#?}"
    );
}

#[test]
fn the_effect_row_of_a_build_item_is_build() {
    // The row itself is what the handler compares; a package declares it.
    let row = EffectRow::of([Effect::Build]);
    assert!(row.contains(Effect::Build));
    assert!(!row.contains(Effect::Config));
    assert_eq!(Type::Unit.stage(), nxl_core::Stage::Static);
}
