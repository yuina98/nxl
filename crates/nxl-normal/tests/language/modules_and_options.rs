//! Configuration bodies: modules, options, emits and how their writes merge.

use super::*;

#[test]
fn an_if_keeps_the_branch_it_can_decide() {
    // A static condition is decided where the body is normalized; an expression keeps the
    // `if`, which the target language evaluates lazily.
    let output = module(
        r#"module(lib, ...) demo {
  options { v: Int = 0 }
  if true { emit v = 1 } else { emit v = 2 }
}"#,
    );
    assert!(output.contains("v = 1;"), "{output}");
    assert!(!output.contains("v = 2;"), "{output}");
}

#[test]
fn an_option_assertion_becomes_part_of_the_option() {
    let output = module(
        r#"module(lib, ...) demo {
  options { port: Port = 1 }
  assert port > 0 else "a port is positive"
}"#,
    );
    assert!(output.contains("assertions"), "{output}");
    assert!(output.contains("a port is positive"), "{output}");
}

// ---------------------------------------------------------------- configuration bodies

#[test]
fn emit_writes_relative_to_the_module_and_imports_is_its_own_key() {
    let output = module(
        r#"module(lib, ...) demo {
  options { port: Port = 1 }
  imports [ ./a.nix ]
  emit port = 2
  emit services.demo.port = 3
}"#,
    );
    assert!(output.contains("demo = { port = 2; };"), "{output}");
    assert!(
        output.contains("services = { demo = { port = 3; }; };"),
        "{output}"
    );
    assert!(output.contains("imports = [ ./a.nix ];"), "{output}");
}

#[test]
fn emit_appends_a_list_and_merges_a_record() {
    let output = module(
        r#"module(lib, ...) demo {
  options { ports: [Port] = [ ] }
  emit ports = [ 1 ]
  emit ports += [ 2 ]
}"#,
    );
    assert!(output.contains("[ 1 2 ]"), "{output}");
}

#[test]
fn emit_appends_a_string_with_a_plus() {
    let output = module(
        r#"module(lib, ...) demo {
  options { name: Str = "" }
  emit name = "x"
  emit name += "y"
}"#,
    );
    assert!(output.contains("\"x\" + \"y\""), "{output}");
}

#[test]
fn an_emit_record_writes_each_field_at_the_module() {
    let output = module(
        r#"module(lib, ...) demo {
  options { a: Int = 0 b: Int = 0 }
  emit { a = 1, b = 2 }
}"#,
    );
    assert!(output.contains("a = 1;"), "{output}");
    assert!(output.contains("b = 2;"), "{output}");
}

#[test]
fn a_for_in_a_body_unrolls_and_a_runtime_else_is_a_negated_guard() {
    let output = module(
        r#"module(config, lib, ...) demo {
  options { ports: [Int] = [ ] on: Bool = true }
  for p in [ 1 2 ] { emit ports += [ p ] }
  if config.on { emit a = 1 } else { emit b = 2 }
}"#,
    );
    assert!(output.contains("[ __loop0 __loop1 ]"), "{output}");
    assert!(output.contains("lib.mkIf config.on"), "{output}");
    assert!(output.contains("lib.mkIf (!config.on)"), "{output}");
}

#[test]
fn a_for_over_something_unknown_is_refused() {
    fails(
        r#"module(config, lib, ...) demo {
  for p in config.ports { emit ports += [ p ] }
}"#,
        "a `for` in a configuration body repeats a written list",
    );
}

#[test]
fn a_template_is_used_with_its_generic_and_its_options_are_checked() {
    let output = module(
        r#"module Template {
  options { port: Port = 1 }
}
module(lib, ...) demo {
  use Template { port = 2 }
}"#,
    );
    assert!(output.contains("demo = { port = 2; };"), "{output}");
    fails(
        r#"module Template { options { port: Port = 1 } }
module(lib, ...) demo {
  use Template { port = "x" }
}"#,
        "Port does not meet Str",
    );
}

#[test]
fn self_reads_the_module_s_own_option() {
    let output = module(
        r#"module(lib, ...) demo {
  options { dataDir: Path = "/var/lib/x" }
  emit dir = self.dataDir
}"#,
    );
    assert!(output.contains("dir = cfg.dataDir"), "{output}");
    assert!(!output.contains("cfg.demo.dataDir"), "{output}");
}

#[test]
fn an_option_assertion_of_self_checks_the_value_it_is_applied_to() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    n: Int = 1
    assert self > 0 else "positive"
  }
}"#,
    );
    assert!(
        output.contains("apply = self: if self > 0 then self else throw \"positive\""),
        "{output}"
    );
    assert!(!output.contains("cfg.demo"), "{output}");
}

#[test]
fn an_option_assertion_that_reads_another_option_binds_cfg() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    b: Int = 2
    a: Int = 1
    assert b > 0 else "b"
  }
}"#,
    );
    assert!(output.contains("cfg = config.demo"), "{output}");
    assert!(output.contains("apply = self: if cfg.b > 0"), "{output}");
}

#[test]
fn an_option_assertion_reading_the_configuration_takes_config_as_a_parameter() {
    // The assertion is moved into `mkOption`, so a name it reads is read by the product too:
    // a `config` the pattern omits is a free variable in the generated module.
    let output = module(
        r#"module(config, lib, ...) demo {
  options {
    port: Port = 3002
    assert config.demo.port > 1024 else "low"
  }
}"#,
    );
    assert!(output.starts_with("{ config, lib, ... }:"), "{output}");
    assert!(output.contains("config.demo.port > 1024"), "{output}");
}

#[test]
fn self_members_are_the_options_it_declares() {
    fails(
        r#"module(lib, ...) demo {
  options { dataDir: Path = "/x" }
  emit y = self.nonexistent
}"#,
        "has no option",
    );
    fails(
        r#"module(lib, ...) demo {
  options { database { port: Port = 80 } }
  emit y = database.nope
}"#,
        "has no option",
    );
    let output = module(
        r#"module(lib, ...) demo {
  options { settings: { port: Port = 80 } = { port = 80 } }
  emit y = self.settings.port
}"#,
    );
    assert!(output.contains("y = cfg.settings.port"), "{output}");
}

#[test]
fn a_default_write_yields_to_a_normal_one() {
    let output = module(
        r#"module(lib, ...) demo {
  options { x: Int = 1 }
  emit demo.x = lib.mkDefault(2)
  emit demo.x = 3
}"#,
    );
    assert!(output.contains("x = 3;"), "{output}");
}

#[test]
fn two_writes_at_one_priority_still_conflict() {
    fails(
        r#"module(lib, ...) demo {
  options { x: Int = 1 }
  emit demo.x = lib.mkDefault(2)
  emit demo.x = lib.mkDefault(3)
}"#,
        "cannot merge",
    );
}

#[test]
fn an_order_cycle_is_reported() {
    fails(
        r#"module(lib, ...) p {
  options { units: [Str] = [ ] }
  emit units += { value = "a" id = "a" after ["b"] }
  emit units += { value = "b" id = "b" after ["a"] }
}"#,
        "cycle among `a`, `b`",
    );
}

#[test]
fn two_scalars_at_one_path_are_a_conflict() {
    fails(
        r#"module(lib, ...) demo {
  emit name = "x"
  emit name = "y"
}"#,
        "cannot merge them",
    );
}

#[test]
fn a_guard_carries_a_priority_written_with_mk_force() {
    let output = module(
        r#"module(config, lib, ...) demo {
  options { enable: Bool = false }
  emit enable = lib.mkForce(true)
}"#,
    );
    assert!(output.contains("lib.mkForce true"), "{output}");
}

#[test]
fn a_poset_entry_takes_the_place_its_id_states() {
    let output = module(
        r#"module(lib, ...) p {
  options { units: [Str] = [ ] }
  emit units += { value = "b", id = "b", after = ["c"] }
  emit units += { value = "a", id = "a" }
  emit units += { value = "c", id = "c", before = ["a"] }
}"#,
    );
    assert!(output.contains("[ \"c\" \"b\" \"a\" ]"), "{output}");
    fails(
        r#"module(lib, ...) p {
  options { units: [Str] = [ ] }
  emit units += { value = "b", id = name }
}"#,
        "a poset entry's `id`",
    );
}

#[test]
fn an_option_annotation_writes_what_the_derived_type_cannot() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    @nixType(lib.types.listOf(lib.types.raw))
    @example(["a"])
    @defaultText("nothing yet")
    @internal
    names: [Str] = [ ]
  }
}"#,
    );
    assert!(
        output.contains("type = lib.types.listOf lib.types.raw"),
        "{output}"
    );
    assert!(output.contains("example = [ \"a\" ]"), "{output}");
    assert!(output.contains("defaultText = \"nothing yet\""), "{output}");
    assert!(output.contains("internal = true"), "{output}");
    fails(
        r#"module(lib, ...) demo {
  options {
    @bogus
    names: [Str] = [ ]
  }
}"#,
        "`@bogus` is not an annotation an option reads",
    );
}

#[test]
fn an_option_group_nests_where_it_is_written() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    hardware.monitors {
      width: Int = 1920
      height: Int = 1080
    }
  }
}"#,
    );
    assert!(output.contains("hardware"), "{output}");
    assert!(output.contains("monitors"), "{output}");
    assert!(output.contains("width"), "{output}");
}

#[test]
fn a_private_option_is_declared_but_not_documented() {
    let output = module(
        r#"module(lib, ...) demo {
  private options { helper: Int = 0 }
}"#,
    );
    assert!(output.contains("helper"), "{output}");
    assert!(output.contains("internal = true"), "{output}");
}

#[test]
fn a_body_names_its_files_through_imports_and_import_nix() {
    let output = module(
        r#"module(lib, ...) demo {
  imports [ ./a.nix ./b.nix ]
}"#,
    );
    assert!(output.contains("./a.nix"), "{output}");
    assert!(output.contains("./b.nix"), "{output}");
}

#[test]
fn mount_takes_an_expression_as_one_import() {
    // A module the source computes rather than names by a path is one entry of `imports`,
    // the same list the literal forms write.
    let output = module(
        r#"module(lib, ...) demo {
  mount import(./a.nxl)({ contributions = [ ] })
}"#,
    );
    assert!(
        output.contains("imports = [ ((import ./a.nix) { contributions = [ ]; }) ];"),
        "{output}"
    );
}

#[test]
fn mount_mounts_a_value_the_body_bound() {
    let output = module(
        r#"module(lib, ...) demo {
  let plugin = import(./a.nxl)({ contributions = [ ] })
  mount plugin
}"#,
    );
    assert!(output.contains("imports = [ plugin ];"), "{output}");
}

#[test]
fn a_use_site_writes_the_template_option_at_the_use_s_path() {
    let output = module(
        r#"module Template { options { port: Port = 1 } }
module(lib, ...) services.forgejo {
  use Template { port = 3002 }
}"#,
    );
    assert!(
        output.contains("services = { forgejo = { port = 3002; }; };"),
        "{output}"
    );
}

// ---------------------------------------------------------------- more packages

#[test]
fn an_option_assertion_is_the_option_s_apply() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    port: Port = 1
    assert port > 0 else "a port is positive"
  }
}"#,
    );
    assert!(
        output.contains("apply = self: if self > 0 then self else throw \"a port is positive\""),
        "{output}"
    );
}

#[test]
fn an_option_assertion_reads_self_inside_a_call() {
    // The contract is decided once per value, so `self` means that value in every position the
    // condition writes it — a call argument is not a read of the module's `cfg`.
    let output = module(
        r#"module(lib, ...) demo {
  options {
    dataDir: Path = "/var/lib/x"
    assert lib.hasPrefix("/var/lib/", self) else "under /var/lib"
  }
}"#,
    );
    assert!(
        output.contains("lib.hasPrefix \"/var/lib/\" self"),
        "{output}"
    );
    assert!(!output.contains("cfg.demo"), "{output}");
}

#[test]
fn a_root_emit_writes_at_the_configuration_and_a_plain_one_at_the_module() {
    let output = module(
        r#"module(lib, ...) demo {
  options { port: Port = 1 }
  emit port = 2
  @root emit port = 3
}"#,
    );
    assert!(output.contains("demo = { port = 2; };"), "{output}");
    assert!(output.contains("port = 3;"), "{output}");
}

// ---------------------------------------------------------------- reassignment

#[test]
fn a_reassignment_writes_the_next_version_of_the_local() {
    // `flags` is one name in no language but Nix, so the second value is written under a name
    // of its own and the read after it names that one.
    let output = module(
        r#"module(lib, ...) demo {
  let flags = [ "--release" ]
  flags = flags ++ [ "--gpu" ]
  emit buildFlags = flags
}"#,
    );
    assert!(
        output.contains("flags__2 = flags ++ [ \"--gpu\" ];"),
        "{output}"
    );
    assert!(output.contains("buildFlags = flags__2;"), "{output}");
}

#[test]
fn an_emit_reads_the_version_in_force_where_it_is_written() {
    let output = module(
        r#"module(lib, ...) demo {
  let level = 1
  emit first = level
  level = 2
  emit second = level
}"#,
    );
    assert!(output.contains("first = level;"), "{output}");
    assert!(output.contains("second = level__2;"), "{output}");
}

#[test]
fn an_if_joins_the_version_its_branch_leaves() {
    // The branch only runs when the condition holds, so what it leaves is one `if` whose
    // other side is the version the body was at.
    let output = module(
        r#"module(config, lib, ...) demo {
  options { enable: Bool = false }
  let flags = [ "--release" ]
  if config.enable { flags = flags ++ [ "--gpu" ] }
  emit buildFlags = flags
}"#,
    );
    assert!(output.contains("if"), "{output}");
    assert!(output.contains("else"), "{output}");
    assert!(output.contains("buildFlags = flags__3;"), "{output}");
    // The write the branch makes is under the guard; the version it computed there is its own,
    // and the join reads that version rather than the one the body was at.
    assert!(
        output.contains("flags__2 = flags ++ [ \"--gpu\" ];"),
        "{output}"
    );
    assert!(output.contains("lib.mkIf"), "{output}");
    assert!(output.contains("config.enable"), "{output}");
}

#[test]
fn several_locals_are_joined_through_one_record() {
    let output = module(
        r#"module(config, lib, ...) demo {
  options { more: Bool = false }
  let a = 1
  let b = "x"
  if config.more {
    a = a + 1
    b = b + "y"
  }
  emit pair = [ a b ]
}"#,
    );
    assert!(output.contains("__phi1 ="), "{output}");
    assert!(output.contains("{ a = a__2; b = b__2; }"), "{output}");
    assert!(output.contains("a__3 = __phi1.a;"), "{output}");
    assert!(output.contains("b__3 = __phi1.b;"), "{output}");
    assert!(output.contains("pair = [ a__3 b__3 ];"), "{output}");
}

#[test]
fn a_binding_a_branch_declares_does_not_reach_past_it() {
    // `let y` is the branch's own, so the join leaves it out and the branch keeps a copy of
    // the definitions it needs — the guard renders them, which is what keeps `y` declared.
    let output = module(
        r#"module(config, lib, ...) demo {
  options { enable: Bool = false }
  if config.enable {
    let y = 2
    emit a = y
  }
  emit b = 1
}"#,
    );
    assert!(output.contains("lib.mkIf"), "{output}");
    assert!(output.contains("config.enable"), "{output}");
    assert!(output.contains("y = 2;"), "{output}");
    assert!(output.contains("{ a = y; }"), "{output}");
}

#[test]
fn a_block_used_as_a_value_reassigns_its_own_locals() {
    let output = module(
        r#"module(lib, ...) demo {
  emit v = {
    let y = 1
    y = y + 1
    y
  }
}"#,
    );
    assert!(output.contains("y__2 = y + 1;"), "{output}");
    assert!(output.contains("in\n    y__2;"), "{output}");
}

#[test]
fn an_else_if_joins_before_the_if_that_holds_it() {
    // `else if` is a branch of its own, so the chain joins from its end back outwards and the
    // version the outer `if` reads on that side is the one the chain ended at.
    let output = module(
        r#"module(config, lib, ...) demo {
  options { a: Bool = false b: Bool = false }
  let n = 0
  if config.a {
    n = 1
  } else if config.b {
    n = 2
  }
  emit out = n
}"#,
    );
    assert!(output.contains("n__3 = 2;"), "{output}");
    assert!(output.contains("n__4 ="), "{output}");
    assert!(output.contains("n__5 ="), "{output}");
    assert!(output.contains("out = n__5;"), "{output}");
}

#[test]
fn a_pipe_reads_the_names_its_head_states_from_the_surroundings() {
    // A name reached only through a pipe is still a name the generated function has to take:
    // a free variable in the product is a file the target language refuses by name.
    let output = module(
        r#"module(config, lib, ...) demo {
  options { xs: [Int] = [] }
  emit ys = config.xs |> builtins.map(x => x + 1)
}"#,
    );
    assert!(output.starts_with("{ config, lib, ... }"), "{output}");
    assert!(
        output.contains("lib.pipe config.xs [ (builtins.map (x: x + 1)) ]"),
        "{output}"
    );
}

#[test]
fn a_pipe_that_reads_the_modules_own_option_keeps_its_place() {
    // `cfg` is written by the lowering as soon as the body reads an option, and a read that
    // only a pipe names counts.
    let output = module(
        r#"module(config, lib, ...) demo {
  options { xs: [Int] = [] ys: [Int] = [] }
  emit ys = pipe xs { builtins.map(x => x + 1) }
}"#,
    );
    assert!(output.contains("cfg = config.demo;"), "{output}");
    assert!(
        output.contains("lib.pipe cfg.xs [ (builtins.map (x: x + 1)) ]"),
        "{output}"
    );
}
