//! What each read of a local name resolved to.
//!
//! Elaboration resolves a name once, with the whole scope stack in front of it, and records
//! the declaration it chose. An editor's definition and reference requests read that table
//! instead of applying the visibility rule a second time.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_elab::{NoFiles, Summary, World};
use nxl_syntax::{lower, parse};

fn resolutions(source: &str) -> Vec<(u32, u32)> {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("test.nxl")));
    let tree = Arc::new(lowered.file);
    let world = World::build(tree.clone(), Path::new("test.nxl"), &NoFiles);
    nxl_elab::elaborate(
        &tree,
        Path::new("test.nxl"),
        &Summary::default(),
        &world,
        &nxl_lock::Lockfile::default(),
    )
    .resolutions
    .into_iter()
    .map(|(read, origin, _kind)| (read.start, origin.start))
    .collect()
}

/// The offset of the nth occurrence of a needle.
fn at(text: &str, needle: &str, nth: usize) -> u32 {
    text.match_indices(needle)
        .nth(nth)
        .expect("the needle is in the text")
        .0 as u32
}

#[test]
fn a_read_resolves_to_the_binding_in_force() {
    let source = "let port = 1\nmodule(...) m {\n  let port = 2\n  emit a = port\n}\n";
    let resolutions = resolutions(source);
    // The read in the body is the inner `port`, not the file's.
    let read = at(source, "port", 2);
    assert!(
        resolutions
            .iter()
            .any(|(use_span, origin)| *use_span == read && *origin == at(source, "port", 1)),
        "{resolutions:?}"
    );
}

#[test]
fn a_read_of_a_module_parameter_resolves_to_the_header() {
    // `config` and `lib` are injected globals, which have no declaration in the file; a
    // parameter the module set passes is a binding like any other.
    let source = "module(hostConfig, lib) {\n  emit a = hostConfig.name\n}\n";
    let resolutions = resolutions(source);
    let read = at(source, "hostConfig", 1);
    assert!(
        resolutions
            .iter()
            .any(|(use_span, origin)| *use_span == read && *origin == at(source, "hostConfig", 0)),
        "{resolutions:?}"
    );
}

#[test]
fn the_kind_of_each_binding_is_recorded_with_it() {
    use nxl_elab::BindingKind;
    let source = "module(hostConfig, lib) {\n  let port = 1\n  for m in [ port ] {\n    emit a = m\n  }\n}\n";
    let parsed = parse(source);
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("test.nxl")));
    let tree = Arc::new(lowered.file);
    let world = World::build(tree.clone(), Path::new("test.nxl"), &NoFiles);
    let resolutions = nxl_elab::elaborate(
        &tree,
        Path::new("test.nxl"),
        &Summary::default(),
        &world,
        &nxl_lock::Lockfile::default(),
    )
    .resolutions;
    let kind_of = |offset: u32| {
        resolutions
            .iter()
            .find(|(read, _, _)| read.start == offset)
            .map(|(_, _, kind)| *kind)
    };
    // The header is the only place `hostConfig` is written, and it declares itself.
    assert_eq!(
        kind_of(at(source, "hostConfig", 0)),
        Some(BindingKind::ModuleParameter)
    );
    assert_eq!(kind_of(at(source, "port", 1)), Some(BindingKind::Let));
    assert_eq!(kind_of(at(source, "m", 1)), Some(BindingKind::For));
}

#[test]
fn a_binding_records_the_region_it_is_visible_in() {
    use nxl_elab::BindingKind;
    let source = "module(hostConfig) {\n  let port = 1\n  for m in [ port ] {\n    m\n  }\n}\n";
    let parsed = parse(source);
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("test.nxl")));
    let tree = Arc::new(lowered.file);
    let world = World::build(tree.clone(), Path::new("test.nxl"), &NoFiles);
    let bindings = nxl_elab::elaborate(
        &tree,
        Path::new("test.nxl"),
        &Summary::default(),
        &world,
        &nxl_lock::Lockfile::default(),
    )
    .bindings;
    let region_of = |name: &str, kind: BindingKind| {
        bindings
            .iter()
            .find(|binding| binding.name == name && binding.kind == kind)
            .and_then(|binding| binding.region.clone())
    };
    // The parameter is visible through the whole module; the loop's name only in the loop.
    let module = region_of("hostConfig", BindingKind::ModuleParameter).expect("the parameter");
    assert_eq!(
        (module.start, module.end),
        (0, source.trim_end().len() as u32)
    );
    let loop_region = region_of("m", BindingKind::For).expect("the loop binding");
    // It starts at the `for` and ends before the module does.
    assert_eq!(loop_region.start, at(source, "for m in", 0));
    assert!(loop_region.end < module.end);
}

#[test]
fn a_read_in_a_for_resolves_to_the_loop_binding() {
    let source = "let f = xs => for m in xs {\n  m\n}\n";
    let resolutions = resolutions(source);
    let read = at(source, "m", 1);
    assert!(
        resolutions
            .iter()
            .any(|(use_span, origin)| *use_span == read && *origin == at(source, "m", 0)),
        "{resolutions:?}"
    );
}
