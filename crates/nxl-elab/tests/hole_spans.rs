//! A diagnostic inside a string's `${…}` is reported where the hole is written.
//!
//! The hole's source is parsed on its own, so the spans it produces start at zero; the
//! elaborator moves them onto the literal that holds it. Without that, a name the reader can
//! see on line 12 was reported on line 1, and an editor put the squiggle at the top of the
//! file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_elab::{NoFiles, Summary, World};
use nxl_syntax::{lower, parse};

fn diagnostics(source: &str) -> Vec<nxl_diagnostics::Diagnostic> {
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
    .diagnostics
}

#[test]
fn a_name_inside_a_hole_is_reported_where_it_is_written() {
    let source = "let x = 1\nlet a = \"\"\"\n${unknown}\n\"\"\"\n";
    let written = source.find("unknown").expect("the hole") as u32;
    let diagnostic = diagnostics(source)
        .into_iter()
        .find(|diagnostic| diagnostic.message.contains("`unknown` is not bound"))
        .expect("the unbound name");
    assert_eq!(
        (diagnostic.span.start, diagnostic.span.end),
        (written, written + "unknown".len() as u32)
    );
}

#[test]
fn a_second_hole_on_another_line_is_reported_there() {
    let source = "let x = 1\nlet a = \"\"\"\n${x} and ${alsoUnknown}\n\"\"\"\n";
    let written = source.find("alsoUnknown").expect("the second hole") as u32;
    let diagnostic = diagnostics(source)
        .into_iter()
        .find(|diagnostic| diagnostic.message.contains("`alsoUnknown` is not bound"))
        .expect("the unbound name");
    assert_eq!(diagnostic.span.start, written);
}
