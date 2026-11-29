//! The package language: primitives are a keyword and an expression, and the lowering says
//! where each one lands in the derivation.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_diagnostics::Diagnostic;
use nxl_elab::{NoFiles, Summary, TopItem, World};
use nxl_syntax::{lower, parse};

fn lower_package_with(source: &str, lock: &nxl_lock::Lockfile) -> String {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("pkg.nxl")));
    let tree = Arc::new(lowered.file);
    let world = World::build(tree.clone(), Path::new("pkg.nxl"), &NoFiles);
    let elaborated = nxl_elab::elaborate(
        &tree,
        Path::new("pkg.nxl"),
        &Summary::default(),
        &world,
        lock,
    );
    // A warning is expected where a witness is missing; only an error fails the test.
    let errors: Vec<&Diagnostic> = elaborated
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let package = elaborated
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
            source: "pkg.nxl".into(),
            target: nxl_normal::rebase::OutputTarget::BesideSource,
            link: nxl_normal::lower::LinkMode::Standalone,
            version: package
                .version_binding
                .as_deref()
                .and_then(|binding| lock.version_of(package.declared_name(), binding))
                .or_else(|| lock.version_of(package.declared_name(), "src"))
                .map(str::to_string),
            answers: None,
            generics: package.generics.clone(),
            form: nxl_normal::package::Form::File,
        }
        .lower(),
    )
}

fn lower_package(source: &str) -> String {
    lower_package_with(source, &nxl_lock::Lockfile::default())
}

#[test]
fn build_entries_become_attributes_of_the_derivation() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  build {
    dontUnpack = true
    postInstall = "echo hi"
  }
}
"#,
    );
    assert!(output.contains("dontUnpack = true;"), "{output}");
    assert!(output.contains("postInstall = \"echo hi\";"), "{output}");
    // The package set the body names is bound as well as passed, so a value that came in
    // through a mixin still resolves.
    assert!(output.starts_with("{ pkgs, stdenv }"), "{output}");
    assert!(output.contains("Sys = pkgs;"), "{output}");
}

#[test]
fn build_attributes_are_written_like_the_record_they_are() {
    // A dotted key nests, exactly as it does in a record anywhere else.
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  build {
    doCheck = true
    env.MY_FLAG = "1"
  }
}
"#,
    );
    assert!(output.contains("doCheck = true;"), "{output}");
    assert!(output.contains("env = { MY_FLAG = \"1\"; };"), "{output}");
}

#[test]
fn a_role_appended_from_an_expression_concatenates_instead_of_nesting() {
    // `deps.tool += <expr>` is what a mixin does when the value is the package's choice: the
    // list a body wrote and the one the expression builds meet with `++`, so the target
    // language sees one list of inputs rather than a list holding a list.
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  let runtimeInputs = [ Sys.jq ]
  deps.tool += [ Sys.cmake ]
  deps.tool += runtimeInputs
  deps.lib += runtimeInputs
  deps.path += runtimeInputs
}
"#,
    );
    assert!(
        output.contains("nativeBuildInputs = [ cmake ] ++ runtimeInputs ++ [ makeBinaryWrapper ];"),
        "{output}"
    );
    assert!(output.contains("buildInputs = runtimeInputs;"), "{output}");
    assert!(output.contains("lib.makeBinPath runtimeInputs"), "{output}");
    // The one shape that nests: a list wrapped as an element of another.
    assert!(!output.contains("[ runtimeInputs ]"), "{output}");
}

#[test]
fn deps_fill_the_input_list_the_role_names() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  deps {
    tool = [ Sys.cmake ]
    tool += [ Sys.ninja ]
    lib = [ Sys.openssl ]
  }
}
"#,
    );
    // A `Sys.tool` is the argument `tool`, so the pattern names the tools.
    assert!(
        output.contains("nativeBuildInputs = [ cmake ninja ];"),
        "{output}"
    );
    assert!(output.contains("buildInputs = [ openssl ];"), "{output}");
    assert!(
        output.starts_with("{ cmake, ninja, openssl, pkgs, stdenv }"),
        "{output}"
    );
}

#[test]
fn patches_main_and_meta_land_where_they_belong() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  version = "1.2.3"
  src = ./src
  meta {
    description = "a demo"
  }
  build.patches = [ ./a.patch ./b.patch ]
  main = "demo"
}
"#,
    );
    assert!(
        output.contains("patches = [ ./a.patch ./b.patch ];"),
        "{output}"
    );
    assert!(output.contains("mainProgram = \"demo\";"), "{output}");
    assert!(output.contains("description = \"a demo\";"), "{output}");
    assert!(output.contains("version = \"1.2.3\";"), "{output}");
}

#[test]
fn a_phase_lands_in_the_hook_it_names() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  phase install.program {
    run "install -Dm644 a $out/share/a"
  }
}
"#,
    );
    // `install.program` is the install phase's own body, with the hook calls around it: a
    // script that does not name them gets them, so the phase a package replaces still runs
    // what it announced.
    assert!(output.contains("installPhase ="), "{output}");
    assert!(output.contains("runHook preInstall"), "{output}");
    assert!(output.contains("install -Dm644 a $out/share/a"), "{output}");
    assert!(output.contains("runHook postInstall"), "{output}");
    assert!(!output.contains("postInstall ="), "{output}");
}

#[test]
fn from_transforms_an_existing_derivation() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  from prev.thing {
    build { patches = [ ./fix.patch ] }
  }
}
"#,
    );
    assert!(output.contains("prev.thing.overrideAttrs"), "{output}");
    assert!(output.contains("old:"), "{output}");
    assert!(output.starts_with("{ pkgs, prev, stdenv }"), "{output}");
}

#[test]
fn a_generic_field_is_an_argument_and_a_second_set_keeps_its_name() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv, Unstable: BuildEnv> {
  build {
    installPhase = "echo ${Unstable.thing}"
    buildInputs = [ Sys.zlib ]
  }
}
"#,
    );
    // The second package set is an *environment*, which the flake's `bind environments`
    // supplies, so it is a caller's argument like any other and the lowering does not bind it.
    assert!(!output.contains("Unstable = pkgs.unstable;"), "{output}");
    assert!(output.contains("Unstable.thing"), "{output}");
    assert!(output.contains("zlib"), "{output}");
    assert!(
        output.starts_with("{ Unstable, pkgs, stdenv, zlib }"),
        "{output}"
    );
}

#[test]
fn a_named_builder_replaces_the_default_call() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  builder = rustPlatform.buildRustPackage
  build { cargoHash = "sha256-x" }
}
"#,
    );
    assert!(output.contains("rustPlatform.buildRustPackage"), "{output}");
    assert!(output.starts_with("{ pkgs, rustPlatform }"), "{output}");
}

#[test]
fn an_attribute_left_at_null_is_not_written() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  build {
    cargoHash = null
    doCheck = true
  }
}
"#,
    );
    assert!(!output.contains("cargoHash"), "{output}");
    assert!(output.contains("doCheck = true;"), "{output}");
}

#[test]
fn a_field_that_asks_for_a_build_value_reads_the_lock() {
    let mut lock = nxl_lock::Lockfile::default();
    lock.record(
        "demo.npmDepsHash",
        nxl_lock::Kind::Settled,
        "sha256-AAAA",
        Some("pkg.nxl:1".into()),
    );
    let output = lower_package_with(
        r#"
package demo<Sys: BuildEnv> {
  build {
    source = Sys.buildNpmPackage({ npmDepsHash = fromBuild })
  }
}
"#,
        &lock,
    );
    assert!(
        output.contains("npmDepsHash = \"sha256-AAAA\";"),
        "{output}"
    );
}

#[test]
fn a_witness_the_lock_lacks_stays_null_and_is_reported() {
    let mut lock = nxl_lock::Lockfile::default();
    let output = lower_package_with(
        r#"
package demo<Sys: BuildEnv> {
  build {
    source = Sys.buildNpmPackage({ npmDepsHash = fromBuild })
  }
}
"#,
        &lock,
    );
    // A field that must hold a hash keeps a placeholder the build will reject.
    assert!(output.contains("npmDepsHash = lib.fakeHash;"), "{output}");
    lock.record(
        "demo.npmDepsHash",
        nxl_lock::Kind::Settled,
        "sha256-x",
        None,
    );
    let output = lower_package_with(
        r#"
package demo<Sys: BuildEnv> {
  build {
    source = Sys.buildNpmPackage({ npmDepsHash = fromBuild })
  }
}
"#,
        &lock,
    );
    assert!(output.contains("npmDepsHash = \"sha256-x\";"), "{output}");
}

#[test]
fn a_path_dependency_is_wrapped_for_the_runtime() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  version = "1"
  deps.path = [ Sys.jq ]
  build.wrapBins = [ "demo" ]
}
"#,
    );
    // The wrapper is a build tool, and the programs it wraps are the ones `wrapBins` names.
    assert!(output.contains("makeBinaryWrapper"), "{output}");
    assert!(output.contains("postFixup"), "{output}");
    assert!(output.contains("for program in $out/bin/demo"), "{output}");
    assert!(output.contains("lib.makeBinPath [ jq ]"), "{output}");
    // `wrapBins` names what to wrap, so it is not an attribute of the derivation.
    assert!(!output.contains("wrapBins ="), "{output}");
}

#[test]
fn remove_drops_the_elements_the_right_side_names() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> from prev.demo {
  version = "1"
  build.configureFlags -= [ "--enable-telemetry" ]
}
"#,
    );
    assert!(output.contains("builtins.filter"), "{output}");
    assert!(
        output.contains("builtins.elem x [ \"--enable-telemetry\" ]"),
        "{output}"
    );
    assert!(output.contains("old.configureFlags or [ ]"), "{output}");
}

#[test]
fn an_update_rewrites_what_the_body_wrote_before_it() {
    // `+=` after `=` extends the list the body wrote; reading `old` instead would drop the
    // assignment, and a `-=` after a `+=` would drop the append.
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> from prev.demo {
  version = "1"
  build.flags = [ "z" ]
  build.flags += [ "a" ]
  build.extra = [ "k" ]
  build.extra += [ "l" ]
  build.extra -= [ "k" ]
}
"#,
    );
    assert!(output.contains("[ \"z\" ] ++ [ \"a\" ]"), "{output}");
    assert!(output.contains("[ \"k\" ] ++ [ \"l\" ]"), "{output}");
}

#[test]
fn a_hook_step_appends_to_the_hook_and_not_to_its_phase() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> from prev.demo {
  version = "1"
  phase postInstall.completions { run "echo done" }
}
"#,
    );
    assert!(output.contains("postInstall ="), "{output}");
    assert!(output.contains("old.postInstall"), "{output}");
    assert!(!output.contains("postInstallPhase"), "{output}");
}

#[test]
fn a_raw_phase_writes_no_hook_calls() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  version = "1"
  phase raw build { run "make" }
}
"#,
    );
    assert!(output.contains("buildPhase"), "{output}");
    assert!(!output.contains("runHook"), "{output}");
}

#[test]
fn a_dev_dependency_travels_on_passthru_instead_of_the_build() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  version = "1"
  deps {
    lib = [ Sys.zlib ]
    dev = [ Sys.rust-analyzer ]
  }
}
"#,
    );
    assert!(output.contains("buildInputs = [ zlib ];"), "{output}");
    assert!(!output.contains("nativeBuildInputs"), "{output}");
    assert!(
        output.contains("passthru = { devInputs = [ rust-analyzer ]; };"),
        "{output}"
    );
}

#[test]
fn tests_land_in_passthru() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv> {
  version = "1"
  tests {
    smoke = Sys.hello
  }
}
"#,
    );
    assert!(output.contains("tests = { smoke = hello; }"), "{output}");
}

#[test]
fn a_second_package_set_may_supply_a_tool_but_not_a_library() {
    let parsed = parse(
        r#"
package demo<Sys: BuildEnv, Legacy: BuildEnv> {
  version = "1"
  deps.lib = [ Legacy.ffmpeg_4 ]
}
"#,
    );
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("pkg.nxl")));
    let tree = Arc::new(lowered.file);
    let world = World::build(tree.clone(), Path::new("pkg.nxl"), &NoFiles);
    let elaborated = nxl_elab::elaborate(
        &tree,
        Path::new("pkg.nxl"),
        &Summary::default(),
        &world,
        &nxl_lock::Lockfile::default(),
    );
    let rules: Vec<String> = elaborated
        .diagnostics
        .iter()
        .filter_map(|diagnostic| diagnostic.rule.map(str::to_string))
        .collect();
    assert!(rules.iter().any(|rule| rule == "E0452"), "{rules:?}");
    assert!(parsed.errors.is_empty());
}

#[test]
fn a_package_set_reached_through_a_pipe_is_still_an_argument() {
    let output = lower_package(
        r#"
package demo<Sys: BuildEnv, Unstable: BuildEnv> {
  build {
    buildInputs = pipe [ Unstable.thing ] { builtins.filter(x => x != null) }
  }
}
"#,
    );
    // The body reads `Unstable` only through the pipe, and the header still names it: a
    // parameter the product reads but does not take would be a free variable.
    assert!(
        output.starts_with("{ Unstable, lib, pkgs, stdenv }"),
        "{output}"
    );
    assert!(output.contains("lib.pipe"), "{output}");
}

/// A tracked fetch, with the commit the source states.
const FETCH: &str = r#"
package demo<Sys: BuildEnv> {
  version = "1.0"
  src = fetchGitHub {
    owner = "o"
    repo = "r"
    rev = REPLACEMENT track("0000000000000000000000000000000000000000") {
      provider = githubBranchHead { owner = "o", repo = "r", branch = "main" }
    }
    hash = "sha256-x"
  }
  meta { description = "demo" }
}
"#;

/// A lock whose revision node holds the newer commit.
fn revision_lock() -> nxl_lock::Lockfile {
    nxl_lock::Lockfile::parse(
        "version = 2\n\n[nodes.\"demo.rev\"]\ntype = \"revision\"\nrev = \"1111111111111111111111111111111111111111\"\n",
    )
    .expect("parses")
}

#[test]
fn a_tracked_revision_without_inline_is_read_from_the_lock() {
    let output = lower_package_with(&FETCH.replace("REPLACEMENT", ""), &revision_lock());
    assert!(
        output.contains("rev = \"1111111111111111111111111111111111111111\""),
        "{output}"
    );
    assert!(
        !output.contains("0000000000000000000000000000000000000000"),
        "{output}"
    );
}

#[test]
fn an_inline_revision_keeps_the_commit_the_source_states() {
    let output = lower_package_with(&FETCH.replace("REPLACEMENT", "@inline "), &revision_lock());
    assert!(
        output.contains("rev = \"0000000000000000000000000000000000000000\""),
        "{output}"
    );
    assert!(
        !output.contains("1111111111111111111111111111111111111111"),
        "{output}"
    );
}

#[test]
fn a_locked_version_is_read_under_the_binding_that_states_it() {
    // `nxl update` records the answer under the `let` that holds the tracked value, so the
    // rendering has to ask for that name rather than for the source node.
    let lock = nxl_lock::Lockfile::parse(
        "version = 2\n\n[nodes.\"demo.release\"]\ntype = \"settled\"\nvalue = \"1.4.7\"\n",
    )
    .expect("parses");
    let output = lower_package_with(
        r#"
package demo<Sys: BuildEnv> {
  let release = track("^1") {
    provider = gitTags { url = "https://example.com/o/r.git", tagPattern = "v(?<ver>\\d+\\.\\d+\\.\\d+)" }
  }
  version = release
  src = ./.
  meta { description = "demo" }
}
"#,
        &lock,
    );
    assert!(output.contains("version = \"1.4.7\""), "{output}");
}

#[test]
fn a_version_on_the_source_node_is_still_read() {
    // Locks written before a tracked version took its binding's name hold the answer on the
    // source node, beside the tree's hash.
    let lock = nxl_lock::Lockfile::parse(
        "version = 2\n\n[nodes.\"demo.src\"]\ntype = \"github\"\nversion = \"2.0.4\"\nnar_hash = \"sha256-x\"\n",
    )
    .expect("parses");
    let output = lower_package_with(
        r#"
package demo<Sys: BuildEnv> {
  version = track("^2") {
    provider = githubReleases { owner = "o", repo = "r" }
  }
  src = fetchGitHub { owner = "o", repo = "r", rev = "v${version}", hash = "sha256-x" }
  meta { description = "demo" }
}
"#,
        &lock,
    );
    assert!(output.contains("version = \"2.0.4\""), "{output}");
}
