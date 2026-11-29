//! Lowering keeps its promise on the shapes the grammar accepts: no empty nodes, and the
//! structure the later passes rely on.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_syntax::ast::*;
use nxl_syntax::{Listing, lower, lower_with, parse};

/// A walk of the real file system, for the tests that mount a glob. The library reads no
/// directory; a test that builds one may.
struct DiskListing;

impl Listing for DiskListing {
    fn files_under(&self, directory: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        walk(directory, &mut found);
        found
    }
}

fn walk(directory: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "nxl") {
            out.push(path);
        }
    }
}

fn lower_source(source: &str) -> File {
    let parsed = parse(source);
    assert!(
        parsed.errors.is_empty(),
        "unexpected parse errors: {:?}",
        parsed.errors
    );
    let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("test.nxl")));
    let errors = error_spans(&lowered.file);
    assert!(errors.is_empty(), "lowering left empty nodes: {errors:?}");
    lowered.file
}

fn only_module(file: File) -> ModuleDecl {
    for item in file.items {
        if let ItemKind::Module(module) = item.kind {
            return module;
        }
    }
    panic!("no module in the file")
}

#[test]
fn a_group_written_inside_a_group_keeps_its_entries() {
    // `net { local { port } }` is two prefixes, and the fields under the second used to be
    // dropped: the block held the inner group's node and only its fields were read.
    let file = lower_source(
        r#"
module(lib, ...) {
  options {
    net {
      local {
        port: Port = 3002
      }
      private options {
        hidden: Int = 1
      }
      shared: Bool = false
    }
  }
}
"#,
    );
    let module = only_module(file);
    let Some(ModuleItem::Options(block)) = module.body.first() else {
        panic!("no options block");
    };
    let OptionEntry::Group { path, entries, .. } = &block.entries[0] else {
        panic!("expected a group");
    };
    assert_eq!(path.len(), 1);
    assert_eq!(entries.len(), 3);
    let OptionEntry::Group {
        path,
        entries: local,
        private,
        ..
    } = &entries[0]
    else {
        panic!("expected a nested group, got {:?}", entries[0]);
    };
    assert_eq!(path.len(), 1);
    assert!(!private);
    assert!(matches!(local[0], OptionEntry::Field(_)));
    let OptionEntry::Group {
        private,
        entries: hidden,
        ..
    } = &entries[1]
    else {
        panic!("expected the nested private options");
    };
    assert!(private);
    assert!(matches!(hidden[0], OptionEntry::Field(_)));
    assert!(matches!(entries[2], OptionEntry::Field(_)));
}

#[test]
fn options_keep_their_groups_and_refinements() {
    let file = lower_source(
        r#"
module(lib, ...) {
  options {
    /// The port.
    port: Int where 1..65535 = 5188
      assert port > 1024 else "needs a privilege"

    hardware.monitors {
      config: Dynamic = null
    }
  }
}
"#,
    );
    let module = only_module(file);
    for item in &module.body {
        if let ModuleItem::Options(block) = item {
            assert_eq!(block.entries.len(), 2);
            let OptionEntry::Field(port) = &block.entries[0] else {
                panic!("expected a field");
            };
            assert_eq!(port.name, "port");
            assert_eq!(port.docs.lines, vec!["The port."]);
            assert!(matches!(&port.ty.kind, TypeKind::Refined { .. }));
            assert_eq!(port.asserts.len(), 1);
            assert!(matches!(block.entries[1], OptionEntry::Group { .. }));
            return;
        }
    }
    panic!("no options block");
}

#[test]
fn a_nested_private_options_block_declares_its_fields_privately() {
    // `private options { … }` inside a block is the body-level form nested: no prefix is
    // added, and the flag reaches the lowering so `internal` is written for its fields.
    let file = lower_source(
        r#"
module(lib, ...) demo {
  options {
    before: Int = 1
    private options {
      secret: Str = "x"
    }
  }
}
"#,
    );
    let module = only_module(file);
    for item in &module.body {
        if let ModuleItem::Options(block) = item {
            assert_eq!(block.entries.len(), 2);
            let OptionEntry::Group {
                path,
                entries,
                private,
                ..
            } = &block.entries[1]
            else {
                panic!("expected a group");
            };
            assert!(path.is_empty(), "the nested block adds no prefix");
            assert!(*private);
            let OptionEntry::Field(secret) = &entries[0] else {
                panic!("expected the field the block declares");
            };
            assert_eq!(secret.name, "secret");
            return;
        }
    }
    panic!("no options block");
}

#[test]
fn a_doc_comment_belongs_to_the_field_it_precedes() {
    // A group is a path rather than an option, so the comment above it has no description to
    // become: it must not travel to the field after the group. A field inside a group takes
    // its own comment the same way a field of the block does.
    let file = lower_source(
        r#"
module(lib, ...) {
  options {
    /// The database section.
    database {
      /// The port the database listens on.
      port: Int = 5432
    }

    /// The listener.
    listener: Int = 1
  }
}
"#,
    );
    let module = only_module(file);
    for item in &module.body {
        if let ModuleItem::Options(block) = item {
            let OptionEntry::Group { entries, .. } = &block.entries[0] else {
                panic!("expected a group");
            };
            let OptionEntry::Field(port) = &entries[0] else {
                panic!("expected the field the group declares");
            };
            assert_eq!(port.docs.lines, vec!["The port the database listens on."]);
            let OptionEntry::Field(listener) = &block.entries[1] else {
                panic!("expected the field after the group");
            };
            assert_eq!(listener.docs.lines, vec!["The listener."]);
            return;
        }
    }
    panic!("no options block");
}

#[test]
fn emit_distinguishes_setting_appending_a_record_and_a_call() {
    let file = lower_source(
        r#"
module(lib, ...) {
  emit a = 1
  emit b += [1]
  emit c { d = 1 }
  emit Host.unit("x", { exec = "y" })
}
"#,
    );
    let module = only_module(file);
    let ops: Vec<EmitOp> = module
        .body
        .iter()
        .filter_map(|item| match item {
            ModuleItem::Emit(emit) => Some(emit.op),
            _ => None,
        })
        .collect();
    assert_eq!(
        ops,
        vec![EmitOp::Set, EmitOp::Append, EmitOp::Record, EmitOp::Call]
    );
}

#[test]
fn a_package_keeps_its_build_items_in_order() {
    let file = lower_source(
        r#"
package thing<Sys: BuildEnv> from prev.thing as overlay {
  deps {
    tool = [ Sys.cmake ]
  }
  phase install.man {
    run "true"
  }
  build.patches += [ ./one.patch ]
  tests.keep = true
}
"#,
    );
    for item in &file.items {
        if let ItemKind::Package(package) = &item.kind {
            assert!(package.from.is_some());
            assert!(package.overlay);
            assert_eq!(package.generics.len(), 1);
            let kinds: Vec<&str> = package
                .body
                .iter()
                .map(|item| match item {
                    ModuleItem::Build(BuildItem::Section { section, .. }) => section.name(),
                    ModuleItem::Build(BuildItem::Phase { .. }) => "phase",
                    _ => "other",
                })
                .collect();
            assert_eq!(kinds, vec!["deps", "phase", "build", "tests"]);
            return;
        }
    }
    panic!("no package");
}

#[test]
fn an_interface_member_is_an_abstract_type_or_an_operation() {
    let file = lower_source(
        r#"
interface ServiceHost {
  type ServiceUnit
  unit: (name: Str, timer: ?Dynamic) -> Unit ! Config
}
"#,
    );
    for item in &file.items {
        if let ItemKind::Interface(interface) = &item.kind {
            assert_eq!(interface.name, "ServiceHost");
            assert!(matches!(
                interface.members[0],
                InterfaceMember::Abstract { .. }
            ));
            match &interface.members[1] {
                InterfaceMember::Operation { ty, .. } => match &ty.kind {
                    TypeKind::Arrow {
                        params, effects, ..
                    } => {
                        assert_eq!(params.len(), 2);
                        assert_eq!(effects, &vec!["Config".to_string()]);
                    }
                    other => panic!("expected an arrow, got {other:?}"),
                },
                other => panic!("expected an operation, got {other:?}"),
            }
            return;
        }
    }
    panic!("no interface");
}

#[test]
fn expressions_keep_their_shape() {
    let file = lower_source(
        r#"
module() x {
  emit y = match backend { sqlite => "s", postgres({ host }) => host }
  emit z = xs |> lib.map(x => x + 1) |> lib.id
  emit w = { a = 1 b }
}
"#,
    );
    let module = only_module(file);
    let mut seen_match = false;
    for item in &module.body {
        if let ModuleItem::Emit(emit) = item {
            let value = emit.value.as_ref().unwrap_or(&emit.target);
            if let ExprKind::Match(matched) = &value.kind {
                seen_match = true;
                assert_eq!(matched.arms.len(), 2);
                assert!(matches!(matched.arms[1].pattern, Pattern::Applied { .. }));
            }
        }
    }
    assert!(seen_match);
}

#[test]
fn an_interpolation_keeps_the_arguments_of_an_application() {
    // `toString 3` is juxtaposition: two expressions in one slot. The first is the callee.
    let expression =
        nxl_syntax::lower_expression("toString 3", Arc::new(PathBuf::from("interpolation.nxl")))
            .expect("an expression");
    match expression.kind {
        ExprKind::Call { arguments, .. } => assert_eq!(arguments.len(), 1),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_interpolation_without_application_is_one_expression() {
    let expression =
        nxl_syntax::lower_expression("lib.getExe", Arc::new(PathBuf::from("interpolation.nxl")))
            .expect("an expression");
    assert!(matches!(expression.kind, ExprKind::Field { .. }));
}

#[test]
fn an_inputs_block_reads_the_qualifier_the_kind_and_the_name() {
    let text = r#"
flake {
  inputs {
    shared nixpkgs = "github:nixos/nixpkgs/nixos-26.11"
    isolated old = "github:nixos/nixpkgs/nixos-23.11"
    source systems = "github:nix-systems/default" {
        inputs.nixpkgs.follows = "nixpkgs"
      }
  }
}
"#;
    let parsed = nxl_syntax::parse(text);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("flake.nxl")));
    let declaration = lowered
        .file
        .items
        .iter()
        .find_map(|item| match &item.kind {
            nxl_syntax::ast::ItemKind::Flake(flake) => flake.inputs.as_ref(),
            _ => None,
        })
        .expect("an inputs declaration");
    let names: Vec<&str> = declaration
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, ["nixpkgs", "old", "systems"]);
    assert_eq!(
        declaration.entries[0].qualifier,
        Some(nxl_syntax::ast::InputQualifier::Shared)
    );
    assert_eq!(
        declaration.entries[1].qualifier,
        Some(nxl_syntax::ast::InputQualifier::Isolated)
    );
    assert_eq!(
        declaration.entries[2].kind,
        Some(nxl_syntax::ast::InputKind::Source)
    );
    // The record after the source is the entry's own attributes, not an argument.
    let extra = declaration.entries[2].extra.as_ref().expect("a record");
    assert_eq!(extra.entries.len(), 1);
    assert!(matches!(
        declaration.entries[2].source.kind,
        nxl_syntax::ast::ExprKind::Str(_)
    ));
}

#[test]
fn a_use_may_name_the_file_it_instantiates() {
    let text = r#"
package demo {
  use @/modules/mixins/cargo.nxl { }
}
"#;
    let parsed = nxl_syntax::parse(text);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("x.nxl")));
    let package = lowered
        .file
        .items
        .iter()
        .find_map(|item| match &item.kind {
            nxl_syntax::ast::ItemKind::Package(package) => Some(package),
            _ => None,
        })
        .expect("a package");
    let use_item = package
        .body
        .iter()
        .find_map(|item| match item {
            nxl_syntax::ast::ModuleItem::Use(use_item) => Some(use_item),
            _ => None,
        })
        .expect("a use");
    assert_eq!(
        use_item.source.as_ref().map(|path| path.raw.as_str()),
        Some("@/modules/mixins/cargo.nxl")
    );
    // The name is no longer written; the file says which module it is.
    assert!(use_item.target.is_empty());
}

#[test]
fn a_mount_expands_to_the_modules_it_names() {
    // A glob takes every `.nxl` under the directory, sorted; a single path is one module.
    let directory = std::env::temp_dir().join("nxl-mount-test");
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(directory.join("mods/a")).expect("a directory");
    std::fs::create_dir_all(directory.join("mods/b")).expect("a directory");
    std::fs::write(directory.join("mods/a/default.nxl"), "module A { }\n").expect("a file");
    std::fs::write(directory.join("mods/b/default.nxl"), "module B { }\n").expect("a file");
    std::fs::write(
        directory.join("host.nxl"),
        "module(lib, ...) {\n  mount ./mods/**\n}\n",
    )
    .expect("a file");

    let source = directory.join("host.nxl");
    let text = std::fs::read_to_string(&source).expect("the file");
    let parsed = nxl_syntax::parse(&text);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = lower_with(parsed.syntax(), std::sync::Arc::new(source), &DiskListing);
    let module = lowered
        .file
        .items
        .iter()
        .find_map(|item| match &item.kind {
            nxl_syntax::ast::ItemKind::Module(module) => Some(module),
            _ => None,
        })
        .expect("a module");
    let imported = module
        .body
        .iter()
        .find_map(|item| match item {
            nxl_syntax::ast::ModuleItem::Imports { modules, .. } => Some(modules),
            _ => None,
        })
        .expect("an imports list");
    let written: Vec<String> = imported
        .iter()
        .map(|expr| match &expr.kind {
            nxl_syntax::ast::ExprKind::Path(path) => path.raw.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(written.len(), 2, "{written:?}");
    assert!(written[0].ends_with("mods/a/default.nxl"), "{written:?}");
    assert!(written[1].ends_with("mods/b/default.nxl"), "{written:?}");
}

#[test]
fn a_host_constructor_is_an_expression() {
    // A function can build a host and return it, so the constructor is not a statement form.
    let text = r#"
let host1 = host("x86_64-linux") { env = MainEnv; mount @/hosts/host1 }
"#;
    let parsed = nxl_syntax::parse(text);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("x.nxl")));
    let value = lowered
        .file
        .items
        .iter()
        .find_map(|item| match &item.kind {
            nxl_syntax::ast::ItemKind::Let(item) => Some(&item.value),
            _ => None,
        })
        .expect("a let");
    let nxl_syntax::ast::ExprKind::Host(host) = &value.kind else {
        panic!("{value:?}");
    };
    assert_eq!(host.constructor, "host");
    // The system is an expression: the framework takes it as a value.
    match host.system.as_ref().map(|system| &system.kind) {
        Some(nxl_syntax::ast::ExprKind::Str(text)) => {
            assert_eq!(text.raw.trim_matches('"'), "x86_64-linux")
        }
        other => panic!("{other:?}"),
    }
    let heads: Vec<String> = host.items.iter().map(|item| item.head.join(".")).collect();
    assert_eq!(heads, ["env", "mount"]);
}

#[test]
fn a_conditional_entry_keeps_its_condition_and_its_branch() {
    let text = r#"
flake {
  export nixosConfigurations {
    host1 = host("x86_64-linux") {
      mount @/hosts/host1
      if pathExists(@/users/alice/nixos.nxl) {
        mount @/users/alice/nixos.nxl
      }
    }
  }
}
"#;
    let parsed = nxl_syntax::parse(text);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("x.nxl")));
    let export = lowered
        .file
        .items
        .iter()
        .find_map(|item| match &item.kind {
            nxl_syntax::ast::ItemKind::Flake(flake) => flake.exports.first(),
            _ => None,
        })
        .expect("an export");
    let nxl_syntax::ast::ExportTarget::Configs { entries, .. } = &export.target else {
        panic!("{export:?}");
    };
    // The entry is an expression now, so the conditional lives in the constructor's body.
    let Some(nxl_syntax::ast::Expr {
        kind: nxl_syntax::ast::ExprKind::Host(host),
        ..
    }) = &entries[0].value
    else {
        panic!("{entries:?}");
    };
    let conditional = host
        .items
        .iter()
        .find(|item| item.condition.is_some())
        .expect("a conditional");
    assert_eq!(conditional.branch.len(), 1, "{conditional:?}");
    assert_eq!(conditional.branch[0].head, ["mount"]);
}

#[test]
fn a_loop_inside_a_home_users_block_names_each_user_by_its_variable() {
    let text = r#"
let h = host("x86_64-linux") {
  homeUsers(useUserPackages = true) {
    for u in cfg.users {
      [u] = { mount @/home/users/x }
    }
  }
}
"#;
    let parsed = nxl_syntax::parse(text);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("x.nxl")));
    let value = lowered
        .file
        .items
        .iter()
        .find_map(|item| match &item.kind {
            nxl_syntax::ast::ItemKind::Let(item) => Some(&item.value),
            _ => None,
        })
        .expect("a let");
    let nxl_syntax::ast::ExprKind::Host(host) = &value.kind else {
        panic!("{value:?}");
    };
    let users = host
        .items
        .iter()
        .find(|item| item.head.join(".") == "homeUsers")
        .expect("a homeUsers block");
    let (key, items) = users.users.first().expect("a user");
    match key {
        nxl_syntax::ast::Segment::Dynamic(expr) => {
            assert!(matches!(expr.kind, nxl_syntax::ast::ExprKind::Name(ref name) if name == "u"))
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].head, ["mount"]);
}

#[test]
fn an_emit_target_keeps_its_segments() {
    // `emit a.${b}.c = …`: the target's parts, with the part that runs at evaluation time
    // kept as an expression.
    let text = r#"
let mk = cfg => host("x86_64-linux") {
  for v in cfg.vs {
    emit specialisation.${v.name}.configuration = { }
  }
}
"#;
    let parsed = nxl_syntax::parse(text);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("x.nxl")));
    let host = lowered
        .file
        .items
        .iter()
        .find_map(|item| match &item.kind {
            nxl_syntax::ast::ItemKind::Let(item) => Some(&item.value),
            _ => None,
        })
        .and_then(|value| match &value.kind {
            nxl_syntax::ast::ExprKind::Lambda(lambda) => Some(&lambda.body),
            _ => None,
        })
        .and_then(|body| match &body.kind {
            nxl_syntax::ast::ExprKind::Host(host) => Some(host),
            _ => None,
        })
        .expect("a host");
    let emit = host
        .items
        .iter()
        .find_map(|item| item.branch.first())
        .expect("the loop's body");
    let names: Vec<String> = emit
        .path
        .iter()
        .map(|segment| match segment {
            nxl_syntax::ast::Segment::Name(name) => name.clone(),
            nxl_syntax::ast::Segment::Dynamic(_) => "<expr>".to_string(),
            nxl_syntax::ast::Segment::Quoted(name) => name.clone(),
        })
        .collect();
    assert_eq!(
        names,
        ["specialisation", "<expr>", "configuration"],
        "{names:?}"
    );
}

fn first_let(source: &str) -> Expr {
    let file = lower_source(source);
    file.items
        .into_iter()
        .find_map(|item| match item.kind {
            ItemKind::Let(item) => Some(item.value),
            _ => None,
        })
        .expect("a let")
}

#[test]
fn a_pipe_holds_its_head_and_its_steps() {
    let value = first_let(
        r#"let names = pipe hosts {
  lib.attrValues
  map(h => h.name)
}"#,
    );
    let ExprKind::Pipe { head, steps } = &value.kind else {
        panic!("{value:?}");
    };
    assert!(
        matches!(&head.kind, ExprKind::Name(name) if name == "hosts"),
        "{head:?}"
    );
    assert_eq!(steps.len(), 2, "{steps:?}");
    assert!(
        matches!(&steps[1].kind, ExprKind::Call { .. }),
        "{:?}",
        steps[1]
    );
}

#[test]
fn a_pipe_written_as_a_name_is_still_a_name() {
    // The word is not reserved: only a value and a block after it make the form.
    let value = first_let("let x = pipe");
    assert!(
        matches!(&value.kind, ExprKind::Name(name) if name == "pipe"),
        "{value:?}"
    );
}

#[test]
fn a_step_may_name_the_value_it_was_handed() {
    let value = first_let("let x = pipe \"a\" { builtins.elem(_, allowed) }");
    let ExprKind::Pipe { steps, .. } = &value.kind else {
        panic!("{value:?}");
    };
    let ExprKind::Call { arguments, .. } = &steps[0].kind else {
        panic!("{:?}", steps[0]);
    };
    assert!(
        matches!(&arguments[0].kind, ExprKind::Name(name) if name == "_"),
        "{arguments:?}"
    );
}

#[test]
fn a_block_of_constructor_calls_is_a_slot_of_configurations() {
    // The block and a record are written the same way; what makes the block a slot of
    // configurations is a value that is a constructor's call.
    let text = r#"
flake {
  export custom {
    box = host("x86_64-linux") { mount @/modules/box }
  }
  export overlays {
    default = self.repoOverlay
  }
}
"#;
    let parsed = nxl_syntax::parse(text);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let lowered = nxl_syntax::lower(parsed.syntax(), Arc::new(PathBuf::from("flake.nxl")));
    let flake = lowered
        .file
        .items
        .iter()
        .find_map(|item| match &item.kind {
            nxl_syntax::ast::ItemKind::Flake(flake) => Some(flake),
            _ => None,
        })
        .expect("a flake block");
    match &flake.exports[0].target {
        nxl_syntax::ast::ExportTarget::Configs { slot, entries } => {
            assert_eq!(slot, "custom");
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].name, "box");
            assert_eq!(entries[0].constructor, "host");
            assert_eq!(entries[0].system, "x86_64-linux");
        }
        other => panic!("{other:?}"),
    }
    match &flake.exports[1].target {
        nxl_syntax::ast::ExportTarget::Named { slot, value, .. } => {
            assert_eq!(slot, "overlays");
            assert!(matches!(value.kind, nxl_syntax::ast::ExprKind::Record(_)));
        }
        other => panic!("{other:?}"),
    }
}
