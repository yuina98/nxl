//! Packages, their build statements, and the flake surface around them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_elab::{NoFiles, Summary, World};
use nxl_syntax::{lower, parse};

use super::*;

#[test]
fn a_package_writes_its_build_attributes_and_meta() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" license = Sys.lib.licenses.mit }
  build { dontUnpack = true }
}"#,
    );
    assert!(output.contains("dontUnpack = true;"), "{output}");
    assert!(output.contains("description = \"demo\";"), "{output}");
    assert!(output.contains("inherit pname version;"), "{output}");
}

#[test]
fn a_dependency_lands_in_the_list_its_role_names() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  deps {
    tool = [ Sys.cmake ]
    lib = [ Sys.zlib ]
    test = [ Sys.pytest ]
    runtime = [ Sys.openssl ]
  }
}"#,
    );
    assert!(output.contains("nativeBuildInputs = [ cmake ]"), "{output}");
    assert!(output.contains("buildInputs = [ zlib ]"), "{output}");
    assert!(
        output.contains("nativeCheckInputs = [ pytest ]"),
        "{output}"
    );
    assert!(
        output.contains("propagatedBuildInputs = [ openssl ]"),
        "{output}"
    );
}

#[test]
fn a_phase_writes_its_hook() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  phase install { run "install -Dm755 x $out/bin/x" }
}"#,
    );
    assert!(output.contains("installPhase"), "{output}");
}

#[test]
fn a_from_clause_starts_from_the_layer_below() {
    let output = package(
        r#"package demo<Sys: BuildEnv> from prev.demo {
  version = "1"
  meta { description = "demo" }
  build { doCheck = false }
}"#,
    );
    assert!(output.contains("prev.demo"), "{output}");
    assert!(output.contains("doCheck = false;"), "{output}");
}

#[test]
fn a_check_and_passthru_tests_write_one_key() {
    // `check` writes `passthru.tests`; a `passthru` block written after it must merge there
    // rather than write the key a second time.
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  tests.smoke = Sys.hello
  passthru { tests = { } }
}"#,
    );
    assert_eq!(output.matches("tests =").count(), 1, "{output}");
}

#[test]
fn a_check_is_a_derivation_beside_the_package() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  tests.smoke = Sys.hello
}"#,
    );
    assert!(output.contains("passthru"), "{output}");
    assert!(output.contains("tests"), "{output}");
}

// ---------------------------------------------------------------- more expressions

#[test]
fn passthru_hangs_attributes_off_the_derivation() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  passthru { updateScript = ./update.sh }
}"#,
    );
    assert!(output.contains("passthru"), "{output}");
    assert!(output.contains("updateScript"), "{output}");
}

#[test]
fn patches_from_a_directory_expand_its_series() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  build.patches += [ ./patches/one.patch ]
}"#,
    );
    assert!(output.contains("patches"), "{output}");
    assert!(output.contains("one.patch"), "{output}");
}

#[test]
fn an_order_outside_a_phase_is_reported() {
    fails(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  after "x"
}"#,
        "nothing to order",
    );
}

#[test]
fn add_extends_an_attribute_the_derivation_carries() {
    let output = package(
        r#"package demo<Sys: BuildEnv> from prev.demo {
  version = "1"
  meta { description = "demo" }
  build.postPatch += "echo done"
}"#,
    );
    assert!(output.contains("postPatch"), "{output}");
    assert!(output.contains("old.postPatch"), "{output}");
}

#[test]
fn a_package_body_reads_the_names_it_binds() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  let inner = { x = 1 }
  build { extra = inner.x }
}"#,
    );
    assert!(output.contains("inner"), "{output}");
    assert!(output.contains("extra = inner.x;"), "{output}");
}

// ---------------------------------------------------------------- statements that used to be lost

#[test]
fn two_runs_of_one_step_are_two_lines_of_one_script() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  phase install.program {
    run "echo one"
    run "echo two"
  }
}"#,
    );
    assert!(output.contains("echo one\n        echo two"), "{output}");
}

#[test]
fn two_steps_of_one_hook_share_the_script_in_their_stated_order() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  phase build.a { run "echo a" }
  phase build.b { run "echo b" before "a" }
}"#,
    );
    // One `buildPhase`, with `b` first because that is what it asked for.
    assert_eq!(output.matches("buildPhase").count(), 1, "{output}");
    let b = output.find("echo b").expect("b");
    let a = output.find("echo a").expect("a");
    assert!(b < a, "{output}");
}

#[test]
fn a_package_body_refuses_what_it_cannot_hold() {
    fails(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  options { a: Int = 1 }
}"#,
        "a package body has no `options`",
    );
    fails(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  emit networking.hostName = "x"
}"#,
        "writes `build`, `deps`, `meta`, `passthru`, `tests` or `args`",
    );
    fails(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  let flag = Sys.stdenv.isLinux
  if flag { build { doCheck = false } }
}"#,
        "needs a condition the compiler can decide",
    );
    fails(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  deps { host = [ Sys.zlib ] }
}"#,
        "names no role",
    );
}

#[test]
fn a_static_if_in_a_package_body_selects_its_entries() {
    let output = package(
        r#"package demo<Sys: BuildEnv> {
  version = "1"
  meta { description = "demo" }
  if true { build { doCheck = false } }
}"#,
    );
    assert!(output.contains("doCheck = false;"), "{output}");
}

#[test]
fn a_home_users_option_replaces_the_default_instead_of_repeating_it() {
    let output = value(
        r#"{ mk = cfg => host("x86_64-linux") {
  homeUsers(useGlobalPkgs = true) {
    alice = { mount ./home.nxl }
  }
} }"#,
    );
    assert_eq!(output.matches("useGlobalPkgs").count(), 1, "{output}");
}

#[test]
fn a_darwin_configuration_names_the_framework_it_comes_from() {
    let output = value(
        r#"{ mk = cfg => darwin("aarch64-darwin") {
  env = env { base = inputs.nixpkgs; overlays = [ ]; }
} }"#,
    );
    // The framework and its function are the library's, so what the fixture can see is the
    // row the declaration's constructor became.
    assert!(output.contains("input = \"nix-darwin\""), "{output}");
    assert!(output.contains("system = \"darwinSystem\""), "{output}");
    assert!(output.contains("configuration"), "{output}");
}

#[test]
fn an_input_entry_writes_the_spec_the_target_language_reads() {
    let output = nxl_normal::flake::inputs(
        &[
            nxl_normal::flake::Input {
                name: "nixpkgs".into(),
                shared: true,
                isolated: false,
                source_only: false,
                value: nxl_nix::NixExpr::string("github:nixos/nixpkgs"),
                extra: None,
                docs: Vec::new(),
            },
            nxl_normal::flake::Input {
                name: "systems".into(),
                shared: false,
                isolated: false,
                source_only: true,
                value: nxl_nix::NixExpr::string("github:nix-systems/default"),
                extra: None,
                docs: Vec::new(),
            },
        ],
        &std::collections::BTreeMap::new(),
    );
    let printed = nxl_nix::printer::print(&output);
    assert!(
        printed.contains("url = \"github:nixos/nixpkgs\""),
        "{printed}"
    );
    assert!(printed.contains("flake = false"), "{printed}");
}

#[test]
fn a_flake_block_holds_its_exports_and_a_top_level_export_is_a_mistake() {
    let parsed = parse(
        r#"flake {
  systems = [ "x86_64-linux" ]
  export overlays.default = final => prev => { }
}"#,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let parsed = parse("export overlays { }");
    assert_eq!(
        parsed.errors.first().map(|error| error.message.as_str()),
        Some("an `export` belongs inside the `flake { … }` block")
    );
}

#[test]
fn an_input_source_may_be_a_constructor_with_options() {
    let source = r#"flake {
  inputs {
    shared flake home-manager = flake("github:nix-community/home-manager", { follows.nixpkgs = "nixpkgs" })
    isolated source systems = raw("github:nix-systems/default")
  }

  systems = [ "x86_64-linux" ]
  outputs = inputs => { }
}"#;
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("flake.nxl")));
    let tree = Arc::new(lowered.file);
    let world = World::build(tree.clone(), Path::new("flake.nxl"), &NoFiles);
    let flake = nxl_elab::elaborate_flake(
        &tree,
        &Summary::default(),
        &world,
        &nxl_lock::Lockfile::default(),
    )
    .expect("a flake");
    let inputs = flake.input_declarations.expect("the inputs");
    assert_eq!(inputs.len(), 2);
    assert!(inputs[0].extra.is_some(), "the options record");
}

#[test]
fn the_package_export_reads_the_options_it_is_given() {
    let source = r#"flake {
  inputs {
    shared nixpkgs = "github:nixos/nixpkgs/nixos-26.11"
  }

  let MainEnv = env {
    base = inputs.nixpkgs
    overlays = [ ]
  }

  systems = [ "x86_64-linux" ]
  export packages from ./packages/** {
    env = MainEnv
    derive checks = true
    derive devShells = true
    overlay = false
    exclude = [ "skip-me" ]
  }
}"#;
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("flake.nxl")));
    let tree = Arc::new(lowered.file);
    let world = World::build(tree.clone(), Path::new("flake.nxl"), &NoFiles);
    let flake = nxl_elab::elaborate_flake(
        &tree,
        &Summary::default(),
        &world,
        &nxl_lock::Lockfile::default(),
    )
    .expect("a flake");
    let packages = flake.packages.expect("the package export");
    assert_eq!(packages.environment, "MainEnv");
    assert!(packages.checks);
    assert!(packages.dev_shells);
    assert!(!packages.overlay);
    assert_eq!(packages.excluded, vec!["skip-me".to_string()]);
}
