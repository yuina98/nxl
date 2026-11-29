//! Written types, rows, refinements and the interfaces a module is checked against.

use super::*;

#[test]
fn a_type_alias_and_an_annotation_are_checked() {
    let output = value(
        r#"type Point = { x: Int, y: Int }
let p: Point = { x = 1 y = 2 }
{ p = p }"#,
    );
    assert!(output.contains("p = p;"), "{output}");
    fails(
        r#"type Point = { x: Int, y: Int }
let p: Point = { x = 1 z = 2 }
{ p = p }"#,
        "unexpected field",
    );
}

#[test]
fn a_record_literal_is_checked_field_by_field() {
    let source = |body: &str| {
        format!(
            r#"type Cfg = {{ port: Port, name: Str, note: ?Str }}
module(lib, ...) demo {{
  let c: Cfg = {body}
  emit demo.c = c
}}"#
        )
    };
    // A field's own type is what the value is read against, so the diagnostic names the field.
    fails(
        &source(r#"{ port = 1.5, name = "x" }"#),
        "expected Port, found Float",
    );
    // A closed row says which fields exist, so leaving one out is the literal's mistake.
    fails(&source(r#"{ port = 1 }"#), "missing field(s) name");
    fails(
        &source(r#"{ port = 1, name = "x", extra = 2 }"#),
        "unexpected field(s) extra",
    );
    // An optional field may be omitted, and a nested literal is checked the same way.
    let output = module(&source(r#"{ port = 1, name = "x" }"#));
    assert!(output.contains("demo"), "{output}");
}

#[test]
fn a_map_is_its_own_type_not_a_record_with_a_rest() {
    // `Map<Str, T>` states what every entry holds, and a record literal standing where a map
    // is wanted is checked entry by entry.
    let output = module(
        r#"module(lib, ...) demo {
  options {
    env: Map<Str, Str> = { a = "x" }
    subs: Map<Str, Submodule { port: Port = 1 }> = { }
  }
}"#,
    );
    assert!(
        output.contains("lib.types.attrsOf lib.types.str"),
        "{output}"
    );
    assert!(output.contains("lib.types.attrsOf"), "{output}");
    assert!(output.contains("lib.types.submodule"), "{output}");
    fails(
        r#"module(lib, ...) demo {
  options { env: Map<Str, Str> = { a = 1 } }
}"#,
        "Str does not meet Int",
    );
    // A field a submodule's type gives a default may be left out.
    let output = module(
        r#"module(lib, ...) demo {
  options {
    sel: Map<Str, Submodule { matches: [Str] = [ ], filter: [Str] = [ ] }> = { }
  }
  emit sel = { google.matches = [ ] }
}"#,
    );
    assert!(output.contains("attrsOf"), "{output}");
}

#[test]
fn an_expected_type_is_pushed_into_the_syntax() {
    // The lambda's parameter is `Int` because the annotation says so, so the body is `Int` and
    // a mismatch against `Str` is reported; a list's elements are checked one by one.
    fails(
        r#"let f: (x: Int) -> Str = x => x + 1
{ v = f(1) }"#,
        "expected Str, found Int",
    );
    fails(
        r#"let xs: [Int] = [ 1 "two" ]
{ v = xs }"#,
        "expected Int, found Str",
    );
}

#[test]
fn map_keeps_its_value_type_and_submodule_its_fields() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    env: Map<Str, Str> = { }
    subs: Map<Str, Submodule { port: Port = 1 }> = { }
  }
}"#,
    );
    assert!(
        output.contains("lib.types.attrsOf lib.types.str"),
        "{output}"
    );
    assert!(output.contains("lib.types.submodule"), "{output}");
}

#[test]
fn a_field_default_does_not_make_its_type_optional() {
    // The checker lets a field be left out because its type states a default; the target
    // option holds the type that was written, so `?T` keeps one `nullOr` and a plain `Str`
    // keeps none.
    let output = module(
        r#"module(lib, ...) demo {
  options {
    subs: Map<Str, Submodule {
      mode: Str = "0600"
      maybe: ?Str = null
    }> = { }
  }
}"#,
    );
    assert!(output.contains("type = lib.types.str;"), "{output}");
    assert!(
        output.contains("lib.types.nullOr lib.types.str"),
        "{output}"
    );
    assert!(!output.contains("nullOr (lib.types.nullOr"), "{output}");
}

#[test]
fn a_record_nested_in_a_submodule_keeps_its_fields() {
    // A submodule's field is rendered by the same rules as the option itself, so a map of
    // records inside one keeps the fields its type wrote, and a name the type is written as
    // resolves to the record the alias holds.
    let output = module(
        r#"module(lib, ...) demo {
  type User = Submodule {
    uid: Int
    extraGroups: [Str] = [ ]
  }
  options {
    instance: Map<Str, Submodule { users: Map<Str, User> = { } }> = { }
    items: [Submodule { extension: Path, mode: Str = "0600" }] = [ ]
  }
}"#,
    );
    assert!(output.contains("type = lib.types.int;"), "{output}");
    assert!(
        output.contains("lib.types.listOf lib.types.str"),
        "{output}"
    );
    assert!(output.contains("lib.types.path"), "{output}");
    assert_eq!(output.matches("lib.types.submodule").count(), 3, "{output}");
}

#[test]
fn a_function_field_becomes_function_to() {
    // The target language checks how many arguments a function takes, not what they are, so
    // the chain of `functionTo` carries the arity and `DeferredModule` the result.
    let output = module(
        r#"module(lib, ...) demo {
  options {
    feature: Map<Str, Submodule {
      user: (user: Raw) -> DeferredModule = user => { }
      system: [DeferredModule] = [ ]
    }> = { }
  }
}"#,
    );
    assert!(
        output.contains("lib.types.functionTo lib.types.deferredModule"),
        "{output}"
    );
    assert!(
        output.contains("lib.types.listOf lib.types.deferredModule"),
        "{output}"
    );
}

#[test]
fn a_builtin_name_renders_the_type_it_names() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    joined: Lines = ""
    data: Json = null
    free: Attrs = { }
    count: UnsignedInt = 0
    size: PositiveInt = 1
    source: Either<Lines, Path> = ""
    optional: ?Attrs = null
  }
}"#,
    );
    assert!(output.contains("lib.types.lines"), "{output}");
    assert!(output.contains("lib.types.json"), "{output}");
    assert!(output.contains("type = lib.types.attrs;"), "{output}");
    assert!(!output.contains("attrsOf lib.types.raw"), "{output}");
    assert!(output.contains("lib.types.ints.unsigned"), "{output}");
    assert!(output.contains("lib.types.ints.positive"), "{output}");
    assert!(
        output.contains("lib.types.either lib.types.lines lib.types.path"),
        "{output}"
    );
    assert!(
        output.contains("lib.types.nullOr lib.types.attrs"),
        "{output}"
    );
}

#[test]
fn the_rest_of_the_builtin_names_render_their_constructor() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    anything: Anything = { }
    name: NonEmptyStr = "x"
    slug: StrMatching("^[a-z]+$") = "abc"
    path: SeparatedString(":") = ""
    names: NonEmptyList<Str> = [ "x" ]
    once: Unique<Str> = "x"
    number: IntBetween(1, 65535) = 80
    config: Toml = { }
    either: OneOf<Str, Int, Bool> = 1
  }
}"#,
    );
    assert!(output.contains("lib.types.anything"), "{output}");
    assert!(output.contains("lib.types.nonEmptyStr"), "{output}");
    assert!(
        output.contains(r#"lib.types.strMatching "^[a-z]+$""#),
        "{output}"
    );
    assert!(
        output.contains(r#"lib.types.separatedString ":"#),
        "{output}"
    );
    assert!(
        output.contains("lib.types.nonEmptyListOf lib.types.str"),
        "{output}"
    );
    assert!(output.contains("lib.types.uniq lib.types.str"), "{output}");
    assert!(
        output.contains("lib.types.ints.between 1 65535"),
        "{output}"
    );
    assert!(output.contains("lib.types.toml"), "{output}");
    assert!(
        output.contains("lib.types.oneOf [ lib.types.str lib.types.int lib.types.bool ]"),
        "{output}"
    );
}

#[test]
fn a_member_of_one_of_is_what_meets_it() {
    let output = module(
        r#"module(lib, ...) demo {
  options { value: OneOf<Str, Int> = "x" }
  emit demo.value = 1
}"#,
    );
    assert!(output.contains("value = 1"), "{output}");
    fails(
        r#"module(lib, ...) demo {
  options { value: OneOf<Str, Int> = "x" }
  emit demo.value = true
}"#,
        "OneOf<Str, Int> does not meet Bool",
    );
    // A non-empty list is a list, so a list literal meets it, and its elements are checked.
    fails(
        r#"module(lib, ...) demo {
  options { names: NonEmptyList<Str> = [ "x" ] }
  emit demo.names = [ 1 ]
}"#,
        "Str does not meet Int",
    );
}

#[test]
fn a_named_type_rejects_what_it_does_not_take() {
    fails(
        r#"module(lib, ...) demo {
  options { count: UnsignedInt = 1 }
  emit demo.count = "one"
}"#,
        "UnsignedInt does not meet Str",
    );
    fails(
        r#"module(lib, ...) demo {
  options { source: Either<Lines, Path> = "" }
  emit demo.source = 1
}"#,
        "Either<Lines, Path> does not meet Int",
    );
}

#[test]
fn a_deferred_module_takes_the_module_a_body_writes() {
    let output = module(
        r#"module(lib, ...) demo {
  options { mods: [DeferredModule] = [ ] }
  emit demo.mods = [ { services.demo.enable = true } ]
}"#,
    );
    assert!(output.contains("services"), "{output}");
}

#[test]
fn a_union_of_literals_is_the_type_of_exactly_those_values() {
    let output = module(
        r#"type Level = 2 | 3
module(lib, ...) demo {
  options {
    level: Level = 3
    mode: "a" | "b" = "a"
  }
}"#,
    );
    assert!(output.contains("lib.types.int"), "{output}");
    assert!(output.contains("lib.types.enum"), "{output}");
    fails(
        r#"type Level = 2 | 3
module(lib, ...) demo {
  options { level: Level = 4 }
}"#,
        "4 is not one of 2, 3",
    );
    fails(
        r#"module(lib, ...) demo {
  options { level: Int | 3 = 3 }
}"#,
        "a union names literals",
    );
}

#[test]
fn a_union_states_its_members_once_and_in_order() {
    // `Refined` is `where φ` alone now, so a union is the type a value is checked against and
    // the members a diagnostic lists; writing one twice does not list it twice.
    fails(
        r#"module(lib, ...) demo {
  options { level: 3 | 2 | 3 = 5 }
}"#,
        "5 is not one of 2, 3",
    );
    // A value other than the members keeps the base's diagnostic.
    fails(
        r#"module(lib, ...) demo {
  options { mode: "a" | "b" = 1 }
}"#,
        "Str",
    );
    // A refinement is not a union: `where` states a predicate and cannot name a value.
    let output = module(
        r#"module(lib, ...) demo {
  options { port: Int where self > 0 = 22 }
}"#,
    );
    assert!(output.contains("lib.types.int"), "{output}");
}

#[test]
fn an_enum_accepts_only_the_members_it_names() {
    fails(
        r#"module(lib, ...) demo {
  options { level: Enum([2, 3]) = 5 }
}"#,
        "5 is not one of 2, 3",
    );
    let output = module(
        r#"module(lib, ...) demo {
  options { level: Enum([2, 3]) = 3 }
}"#,
    );
    assert!(output.contains("lib.types.int"), "{output}");
}

#[test]
fn an_optional_list_and_enum_render_their_constructor() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    maybe: ?Str = null
    many: [Int] = [ ]
    level: Enum([2, 3]) = 2
  }
}"#,
    );
    assert!(
        output.contains("lib.types.nullOr lib.types.str"),
        "{output}"
    );
    assert!(
        output.contains("lib.types.listOf lib.types.int"),
        "{output}"
    );
    assert!(output.contains("lib.types.int"), "{output}");
}

#[test]
fn a_positional_payload_is_checked_against_its_type() {
    fails(
        r#"module(lib, ...) demo {
  options { backend: variant { mysql(Str) } = mysql(1) }
}"#,
        "Str does not meet Int",
    );
}

#[test]
fn a_value_the_checker_could_not_shape_is_checked_where_it_runs() {
    // The gradual boundary is a contract in the target language, not a guess: `config.*` has no
    // static shape, and the option's type is what the value must have.
    let output = module(
        r#"module(config, lib, ...) demo {
  options {
    count: Int = 0
    names: [Str] = [ ]
  }
  emit count = config.someCount
  emit names = config.someNames
}"#,
    );
    assert!(output.contains("builtins.isInt __contract"), "{output}");
    assert!(output.contains("builtins.isList __contract"), "{output}");
    assert!(output.contains("does not have the shape"), "{output}");
}

#[test]
fn a_priority_survives_the_gradual_boundary() {
    // `lib.mkForce` is what the write reads to learn its priority, so no contract may wrap it.
    let output = module(
        r#"module(config, lib, ...) demo {
  options { enabled: Bool = false }
  emit enabled = lib.mkForce(config.something)
}"#,
    );
    assert!(output.contains("lib.mkForce config.something"), "{output}");
    assert!(!output.contains("builtins.isBool"), "{output}");
}

#[test]
fn an_operation_of_an_adapter_typed_value_is_inlined_where_it_is_called() {
    let output = module(
        r#"interface Host {
  openPort: (port: Port, note: Str) -> Unit
}
let nixosHost: Host = {
  openPort = (port, note) => {
    emit networking.firewall.allowedTCPPorts += [ port ]
  }
}
module(lib, ...) demo {
  emit nixosHost.openPort(8080, "note")
}"#,
    );
    assert!(output.contains("allowedTCPPorts = [ 8080 ]"), "{output}");
}

#[test]
fn an_abstract_type_member_is_substituted_at_the_call_site() {
    let output = module(
        r#"interface Host {
  type ServiceUnit
  service: (name: Str, unit: ServiceUnit) -> Unit
}
let h: Host = {
  type ServiceUnit = { exec: Str }
  service = (name, unit) => { emit t.n = name }
}
module(lib, ...) demo {
  emit h.service("x", { exec = "/bin/x" })
}"#,
    );
    assert!(output.contains("t = { n = \"x\"; }"), "{output}");
    fails(
        r#"interface Host {
  type ServiceUnit
  service: (name: Str, unit: ServiceUnit) -> Unit
}
let h: Host = {
  type ServiceUnit = { exec: Str }
  service = (name, unit) => { emit t.n = name }
}
module(lib, ...) demo {
  emit h.service("x", 1)
}"#,
        "expected record",
    );
}

#[test]
fn an_adapter_member_the_interface_does_not_declare_is_a_mistake() {
    fails(
        r#"interface I {
  a: (x: Int) -> Unit
}
let extra: I = {
  a = x => { emit t.x = x }
  c = 1
}"#,
        "`c` is not declared by the interface",
    );
}

#[test]
fn a_let_generalizes_the_type_variables_of_its_value() {
    // One binding, two uses at two types: the variables are quantified at the `let` and
    // fresh at each read.
    let reported = messages(
        r#"let id = x => x
let a = id(1)
let b = id("s")
{ a = a, b = b }"#,
    );
    assert!(reported.is_empty(), "{reported:#?}");
    // A use that fixes the variable contradicts the annotation.
    fails(
        r#"let id = x => x
let a: Str = id(1)
{ a = a }"#,
        "Str does not meet Int",
    );
}

#[test]
fn an_implements_clause_names_what_the_module_must_provide() {
    fails(
        r#"interface I {
  run: (name: Str) -> Unit
}
module Impl implements I {
  options { x: Int = 1 }
}"#,
        "`I` declares `run`",
    );
    // A member with the same name and another signature is reported.
    fails(
        r#"interface I {
  run: (name: Str) -> Unit
}
module Impl implements I {
  options { run: Str = "x" }
}"#,
        "E0419",
    );
    // The clause is on a template, which is not placed anywhere; what matters is that the
    // member it names is accepted with the signature the interface declares.
    let messages = messages(
        r#"interface I {
  run: (name: Str) -> Unit
}
module Impl implements I {
  options { run: (s: Str) -> Unit = s => { emit t.x = s } }
}"#,
    );
    assert!(messages.is_empty(), "{messages:#?}");
}

#[test]
fn an_interface_is_checked_member_by_member() {
    let output = value(
        r#"interface Greeter {
  greet: (name: Str) -> Str
}
let g: Greeter = {
  greet = name => "hi ${name}"
}
{ value = g.greet("x") }"#,
    );
    // An operation is inlined where it is called, so the value is the body with the
    // argument substituted, not a call on the adapter record.
    assert!(output.contains("value = \"hi ${\"x\"}\""), "{output}");
    fails(
        r#"interface Greeter {
  greet: (name: Str) -> Str
}
let g: Greeter = { }"#,
        "greet",
    );
}

// ---------------------------------------------------------------- packages

#[test]
fn a_regex_refinement_is_the_target_language_s_matcher() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    name: Str where matches /^[a-z]+$/ = "demo"
  }
}"#,
    );
    assert!(
        output.contains("(builtins.match \"^[a-z]+$\" self) != null"),
        "{output}"
    );
    assert!(output.contains("does not match"), "{output}");
}

#[test]
fn a_matches_refinement_checks_a_literal_default() {
    fails(
        r#"module(lib, ...) demo {
  options { name: Str where matches /^[a-z]+$/ = "UPPER" }
}"#,
        "does not match",
    );
    let output = module(
        r#"module(lib, ...) demo {
  options { name: Str where matches /^[a-z]+$/ = "lower" }
}"#,
    );
    assert!(output.contains("builtins.match"), "{output}");
}

#[test]
fn a_refinement_does_not_ask_the_module_system_for_a_global() {
    // `under` compares with `toString`, which the target language binds, so the module takes
    // no argument for it: a parameter would be one `evalModules` never passes.
    let output = module(
        r#"module(lib, ...) demo {
  options { dataDir: Path where under("/var/lib") = "/var/lib/x" }
}"#,
    );
    assert!(output.starts_with("{ lib, ... }:"), "{output}");
    assert!(output.contains("(toString self)"), "{output}");
}

#[test]
fn length_and_under_are_runtime_checks() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    name: Str where length <= 3 = "abc"
    xs: [Int] where length <= 2 = [ 1, 2 ]
    dataDir: Path where under("/var/lib") = "/var/lib/x"
  }
}"#,
    );
    assert!(output.contains("builtins.stringLength self"), "{output}");
    assert!(output.contains("builtins.length self"), "{output}");
    assert!(output.contains("lib.hasPrefix \"/var/lib/\""), "{output}");
    assert!(output.contains("is longer than 3"), "{output}");
    assert!(output.contains("is not under"), "{output}");
    fails(
        r#"module(lib, ...) demo {
  options { name: Str where length <= 3 = "toolong" }
}"#,
        "exceeds 3",
    );
    fails(
        r#"module(lib, ...) demo {
  options { dataDir: Path where under("/var/lib") = "/etc/x" }
}"#,
        "is not under",
    );
}

#[test]
fn an_affix_refinement_is_asked_of_text_only() {
    // A prefix is a fact about text: asking an `Int` for one has no answer to render, so the
    // refinement is rejected where it is written.
    fails(
        r#"module(lib, ...) demo {
  options { count: Int where startsWith("x") = 1 }
}"#,
        "`startsWith` needs a string or a path",
    );
    fails(
        r#"module(lib, ...) demo {
  options { names: [Str] where endsWith(".nix") = [ ] }
}"#,
        "`endsWith` needs a string or a path",
    );
}

#[test]
fn a_range_is_reported_once_for_one_written_default() {
    // The range has a report of its own, which names the bound the value left; deciding it a
    // second time as a comparison would leave two errors for one mistake.
    let messages = messages(
        r#"module(lib, ...) demo {
  options { port: Int where 1..10 = 20 }
}"#,
    );
    let reports = messages
        .iter()
        .filter(|message| message.contains("is not within 1..10"))
        .count();
    assert_eq!(reports, 1, "{messages:#?}");
}

#[test]
fn a_refined_option_reads_as_the_value_it_declares() {
    // A condition outside the option reads it: the refinement is the `apply` the value meets,
    // not a shape, so `self.e` keeps its fields and `self.port` its base type.
    let output = module(
        r#"module(config, lib, ...) demo {
  options {
    e: { port: Port = 8080, workers: Int = 2 } where self.port > 1024 && self.workers > 0 = { port = 8080, workers = 4 }
    port: Int where 1..65535 = 8080
  }
  assert self.e.workers <= 16 else "too many"
  assert self.port > 1024 else "privileged"
  emit n = self.e.workers + self.port
}"#,
    );
    // Both options keep the condition they declare, and the reads stay reads of the value.
    assert!(output.contains("apply = self: if"), "{output}");
    assert!(output.contains("self.port > 1024"), "{output}");
    assert!(output.contains("cfg.e.workers"), "{output}");
}

#[test]
fn two_refinement_terms_are_joined_by_and() {
    // `&&` joins refinement terms, not only comparisons: each side is a condition about the
    // value, so the pair is the condition the `apply` states.
    let output = module(
        r#"module(lib, ...) demo {
  options { s: Str where startsWith("w") && matches /^[a-z-]+$/ = "w-x" }
}"#,
    );
    assert!(output.contains("lib.hasPrefix \"w\" self"), "{output}");
    assert!(
        output.contains("builtins.match \"^[a-z-]+$\" self"),
        "{output}"
    );
    // A term joined to another is still decided where the default is written.
    fails(
        r#"module(lib, ...) demo {
  options { s: Str where startsWith("w") && matches /^[a-z-]+$/ = "1x" }
}"#,
        "does not satisfy startsWith(\"w\") && matches",
    );
}

#[test]
fn a_match_needs_a_variant_the_checker_can_name() {
    // A value from the dynamic boundary has no members to dispatch on, so every arm would read
    // as one that binds the whole value and the first would win. The annotation is what says
    // which members to dispatch on.
    fails(
        r#"let d: Dynamic = builtins.foo
let pick = match d { a => 1 }
{ }"#,
        "`match` needs a variant, found Dynamic",
    );
}

#[test]
fn a_where_refinement_checks_the_default_and_the_value() {
    fails(
        r#"module(lib, ...) demo {
  options { port: Int where 1..65535 = 70000 }
}"#,
        "70000 is not within 1..65535",
    );
    let output = module(
        r#"module(lib, ...) demo {
  options { port: Int where 1..65535 = 80 }
}"#,
    );
    // The printer wraps the condition, so the assertion reads the parts it keeps.
    assert!(output.contains("apply = self: if"), "{output}");
    assert!(output.contains("self >= 1 && self <= 65535"), "{output}");
    assert!(output.contains("then"), "{output}");
    // The sentence names the option, the condition and the line that declared it.
    assert!(
        output.contains("nxl: test.nxl:2: demo.port is not within 1 .. 65535"),
        "{output}"
    );
}

#[test]
fn a_runtime_check_passes_the_two_writes_as_arguments() {
    // A `let` binding the two sides would see its own bindings, so a write naming a local of
    // that name would read the check instead of the local; an argument is evaluated where the
    // call stands, so the local stands.
    let output = module(
        r#"module(config, lib, ...) demo {
  options { n: Int = 1 }
  let __join0 = 41
  emit demo.a = __join0 + 1
  emit demo.a = config.demo.n
}"#,
    );
    assert!(output.contains("__join0: __join1:"), "{output}");
    assert!(output.contains("__join0 + 1"), "{output}");
    // The two writes follow the lambda that compares them, so neither is a binding it sees.
    let flat: String = output.split_whitespace().collect();
    assert!(flat.contains(")(__join0+1)config.demo.n;"), "{output}");
}

#[test]
fn a_mod_refinement_is_decided_for_a_literal_default() {
    // `mod` is the remainder the target language's truncating division leaves, so its sign
    // follows the dividend — a literal default is judged here rather than at evaluation.
    fails(
        r#"module(lib, ...) demo {
  options { even: Int where self mod 2 == 0 = 3 }
}"#,
        "does not satisfy self mod 2 == 0",
    );
    fails(
        r#"module(lib, ...) demo {
  options { sign: Int where self mod 2 == -1 = 5 }
}"#,
        "does not satisfy self mod 2 == -1",
    );
    let output = module(
        r#"module(lib, ...) demo {
  options {
    even: Int where self mod 2 == 0 = 4
    negative: Int where self mod 2 == -1 = -5
    divisor: Int where self mod -2 == 1 = 5
    zero: Int where self mod 0 == 0 = 5
  }
}"#,
    );
    // Every one of them keeps the runtime form; a zero divisor is what that form divides by.
    assert!(
        output.contains("__mod - __mod / __mod_by * __mod_by"),
        "{output}"
    );
    assert!(output.contains("__mod_by = 0;"), "{output}");
}
