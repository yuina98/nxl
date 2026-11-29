//! The checker's regression set: each case is a rule that the corpus made necessary.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nxl_elab::{NoFiles, Summary, TopItem, World};
use nxl_syntax::{lower, parse};

fn elaborate(source: &str) -> (Vec<TopItem>, Vec<String>, usize) {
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
    let messages = elaborated
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.render(source))
        .collect();
    (elaborated.items, messages, elaborated.contracts)
}

fn ok(source: &str) {
    let (_, messages, _) = elaborate(source);
    assert!(messages.is_empty(), "unexpected diagnostics: {messages:#?}");
}

fn fails(source: &str, expected: &str) {
    let (_, messages, _) = elaborate(source);
    assert!(
        messages.iter().any(|message| message.contains(expected)),
        "expected `{expected}` in {messages:#?}"
    );
}

#[test]
fn an_operation_of_an_interface_parameter_is_reported() {
    fails(
        r#"
interface I { run: (n: Str) -> Unit }
let Impl: I = { run = n => { emit t.x = n } }
let f = (h: I, s: Str) => h.run(s)
module(config, ...) demo { f(Impl, "v") }
"#,
        "E0417",
    );
    // The adapter bound in the same file is still inlined where it is called.
    ok(r#"
interface I { run: (n: Str) -> Unit }
let Impl: I = { run = n => { emit t.x = n } }
module(config, ...) demo { emit Impl.run("v") }
"#);
}

#[test]
fn an_option_default_must_have_the_declared_type() {
    fails(
        "module(lib, ...) { options { port: Port = \"x\" } }",
        "Port does not meet Str",
    );
    ok("module(lib, ...) { options { port: Port = 5188 } }");
}

#[test]
fn a_bare_emit_target_is_relative_to_the_module() {
    let (items, messages, _) = elaborate(
        r#"
module(config, ...) gallery {
  options { port: Port = 5188 }
  emit port = 15133
}
"#,
    );
    assert!(messages.is_empty(), "{messages:#?}");
    let TopItem::Module(module) = &items[0] else {
        panic!("expected a module");
    };
    let path: Vec<String> = module
        .statements
        .iter()
        .find_map(|statement| match statement {
            nxl_elab::core::Statement::Emit { path, .. } => Some(
                path.iter()
                    .map(|segment| match segment {
                        nxl_core::unit::Segment::Name(name) => name.clone(),
                        nxl_core::unit::Segment::Dynamic(_) => "<dynamic>".to_string(),
                    })
                    .collect(),
            ),
            _ => None,
        })
        .expect("an emit");
    assert_eq!(path, vec!["gallery".to_string(), "port".to_string()]);
}

#[test]
fn a_declared_option_type_rejects_a_wrong_value() {
    fails(
        r#"
module(config, ...) gallery {
  options { port: Port = 5188 }
  emit port = "not a port"
}
"#,
        "expected Port, found Str",
    );
}

#[test]
fn a_string_with_a_dynamic_part_is_stage_one() {
    ok(r#"module(config, ...) { let where = "${config.home.homeDirectory}/x" }"#);
}

#[test]
fn calling_a_non_function_is_reported() {
    fails(
        "module(lib, ...) { let x = 1; let y = x(2) }",
        "is not a function",
    );
}

#[test]
fn a_function_is_curried_so_a_short_argument_list_leaves_the_rest() {
    ok("module(lib, ...) { let f = (a, b) => a; let g = f(1); let y = g(2) }");
    fails(
        "module(lib, ...) { let f = a => a; let y = f(1, 2) }",
        "passes 2 argument(s) but the function takes 1",
    );
}

#[test]
fn list_elements_join_their_records() {
    ok(r#"module(lib, ...) { let xs = [ { a = 1 }, { b = 2 } ] }"#);
}

#[test]
fn a_secret_does_not_flow_into_a_plain_string() {
    // The annotated declaration is what makes the secret a secret; the plain one then
    // cannot take it.
    let (_, messages, _) = elaborate(
        r#"
module(lib, ...) {
  let secret: Secret Str = "x"
  let plain: Str = secret
}
"#,
    );
    assert!(
        messages.iter().any(|message| message.contains("Secret")),
        "{messages:#?}"
    );
}

#[test]
fn a_match_must_cover_every_member() {
    fails(
        r#"
module(lib, ...) {
  options {
    backend: variant { sqlite, postgres } = sqlite
  }
  emit note = match backend { sqlite => "s" }
}
"#,
        "does not cover `postgres`",
    );
}

#[test]
fn a_computed_key_stays_where_it_was_written() {
    // `a.${k}.b` names a computed segment in the middle of a path; the segments around it
    // keep their names, which a tree keyed by the placeholder used to collapse.
    let (items, messages, _) = elaborate(
        r#"
module(lib, ...) {
  let k = "k"
  emit { r = { a.${k}.b = 1 } }
}
"#,
    );
    assert!(messages.is_empty(), "{messages:#?}");
    let module = items
        .iter()
        .find_map(|item| match item {
            TopItem::Module(module) => Some(module),
            _ => None,
        })
        .expect("a module");
    let printed = format!("{:?}", module.statements);
    assert!(printed.contains("\"a\""), "{printed}");
    assert!(printed.contains("\"b\""), "{printed}");
}

#[test]
fn two_computed_keys_in_one_path_are_both_kept() {
    // `"x".${k}.${k}` writes the same placeholder twice; keeping one expression per path
    // left the first level named `${…}`.
    let (items, messages, _) = elaborate(
        r#"
module(lib, ...) {
  let k = "k"
  emit { r = { a.${k}.${k} = 1 } }
}
"#,
    );
    assert!(messages.is_empty(), "{messages:#?}");
    let module = items
        .iter()
        .find_map(|item| match item {
            TopItem::Module(module) => Some(module),
            _ => None,
        })
        .expect("a module");
    let printed = format!("{:?}", module.statements);
    let computed = printed.matches("dynamic_name: Some").count();
    assert_eq!(computed, 2, "{printed}");
}

#[test]
fn a_misspelled_name_carries_the_name_it_meant() {
    // The nearest bound name is offered as a replacement, which `nxl fix` applies.
    let parsed = parse(
        r#"
module(lib, ...) {
  let counter = 1
  emit { x = coutner }
}
"#,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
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
    let diagnostic = elaborated
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.message.contains("coutner"))
        .expect("a diagnostic about the misspelling");
    assert_eq!(diagnostic.fixes.len(), 1);
    assert_eq!(diagnostic.fixes[0].replacement, "counter");
}

#[test]
fn a_match_arm_binds_the_payload_fields_it_names() {
    // `postgres({ host, port })` names the payload's fields, and the lowering binds each to
    // a projection of the scrutinee, so the arm body can read them.
    let (items, messages, _) = elaborate(
        r#"
module(lib, ...) {
  options {
    chosen: variant { sqlite, postgres(host: Str, port: Int) } = postgres({ host = "db", port = 5432 })
  }
  emit out = match chosen {
    sqlite => "none",
    postgres({ host, port }) => "${host}:${toString(port)}"
  }
}
"#,
    );
    assert!(messages.is_empty(), "{messages:#?}");
    let module = items
        .iter()
        .find_map(|item| match item {
            TopItem::Module(module) => Some(module),
            _ => None,
        })
        .expect("a module");
    let printed = format!("{:?}", module.statements);
    assert!(
        printed.contains("Binding { name: \"host\", path: [Field(\"host\")]"),
        "{printed}"
    );
    assert!(
        printed.contains("Binding { name: \"port\", path: [Field(\"port\")]"),
        "{printed}"
    );
}

#[test]
fn self_is_a_closed_namespace_with_a_short_list_of_members() {
    let (_, messages, _) = elaborate(
        r#"
flake {
  export overlays { default = self.repoOverla }
}
"#,
    );
    let message = messages.join("\n");
    // The member it does have is named, and the near miss is offered as the fix.
    assert!(message.contains("E0415"), "{message}");
    assert!(message.contains("repoOverlay"), "{message}");
    assert!(message.contains("did you mean"), "{message}");
}

#[test]
fn self_cannot_be_bound() {
    let (_, messages, _) = elaborate(
        r#"
let self = 1
"#,
    );
    let message = messages.join("\n");
    assert!(message.contains("E0416"), "{message}");
    assert!(message.contains("reserved"), "{message}");
}

#[test]
fn a_flake_level_expression_reads_the_files_own_let() {
    // The assembler a repository writes is a top-level `let`; an export that calls it must not
    // read the name as unbound.
    let (_, messages, _) = elaborate(
        r#"
let mkHost = cfg => host("x86_64-linux") { args { hostName = cfg.name } }
flake {
  export nixosConfigurations {
    host1 = mkHost({ name = "host1"; })
  }
}
"#,
    );
    let message = messages.join("\n");
    assert!(!message.contains("E110"), "{message}");
}

#[test]
fn a_pattern_binds_the_type_of_the_field_it_reads() {
    // `a` and `b` are the record's fields, not the record: an arithmetic use has to see
    // numbers, and the arithmetic itself is what fails if they do not.
    ok(r#"
let r = { a = 1, b = 2 }
let { a, b } = r
let sum = a + b
sum
"#);
}

#[test]
fn a_pattern_must_match_the_shape_of_its_value() {
    fails(
        r#"
let { a } = 1
"#,
        "a record pattern reads `a` as a field, but the value is Int",
    );
    fails(
        r#"
let [ p ] = "one"
"#,
        "a list pattern binds by position, but the value is Str",
    );
}

#[test]
fn a_field_a_closed_record_does_not_carry_cannot_be_bound() {
    fails(
        r#"
type Host = { name: Str }
let f = ({ port }: Host) => port
f({ name = "host1" })
"#,
        "the record has no field `port`",
    );
}

#[test]
fn only_a_match_arm_matches_a_variant_member() {
    fails(
        r#"
type B = variant { one { a: Int }, two }
let v: B = two
let one({ a }) = v
a
"#,
        "names a variant member, which only a `match` arm matches",
    );
}

#[test]
fn arithmetic_requires_a_number_on_both_sides() {
    fails(r#"let v = "x" + 1"#, "arithmetic needs numbers");
    fails(r#"let v = 1 - "x""#, "arithmetic needs numbers");
    fails(r#"let v = "x" * 2"#, "arithmetic needs numbers");
    fails(r#"let v = true + 1"#, "arithmetic needs numbers");
    fails(r#"let v = ./x + 1"#, "arithmetic needs numbers");
    ok(r#"let v: Float = 1 + 1.5"#);
}

#[test]
fn an_ordering_comparison_needs_two_numbers_or_two_strings() {
    fails(r#"let v = "x" < 1"#, "comparison needs two numbers");
    fails(r#"let v = true < false"#, "comparison needs two numbers");
    ok(r#"let v = "a" < "b""#);
    ok(r#"let v: Bool = 1 <= 1.5"#);
}

#[test]
fn an_option_declared_twice_is_a_name_error() {
    fails(
        "module(lib, ...) demo {\n  options {\n    a: Int = 1\n    a: Str = \"x\"\n  }\n}",
        "declared twice",
    );
}

#[test]
fn an_abstract_member_cannot_take_a_builtin_name() {
    fails("interface I {\n  type Unit\n}\n", "builtin type name");
    ok("interface I {\n  type ServiceUnit\n}\n");
}

// ---------------------------------------------------------------- reassignment

#[test]
fn a_reassignment_keeps_the_type_the_let_declared() {
    // `x = 1` fixes the local at `Int`; a later value of another type is a mismatch rather
    // than a second binding.
    fails(
        "module(lib, ...) {\n  let x = 1\n  x = \"str\"\n}",
        "Int does not meet Str",
    );
    ok("module(lib, ...) {\n  let x = 1\n  x = x + 1\n}");
}

#[test]
fn a_body_it_is_nested_in_keeps_its_locals() {
    // A block used as a value is a statement list of its own, so what it writes is its own
    // business and not the body's.
    fails(
        "module(lib, ...) {\n  let x = 1\n  let v = {\n    let y = 1\n    x = 2\n    y\n  }\n}",
        "`x` is declared by a body this one is nested in",
    );
    ok("module(lib, ...) {\n  let v = {\n    let x = 1\n    x = 2\n    x\n  }\n}");
}

#[test]
fn a_parameter_and_a_loop_variable_are_read_only() {
    fails(
        "module(pkgs, ...) {\n  pkgs = 1\n}",
        "is not a local this body may reassign",
    );
    fails(
        "module(lib, ...) {\n  for item in [ 1 2 ] {\n    item = 3\n  }\n}",
        "is not a local this body may reassign",
    );
}

#[test]
fn a_name_no_let_declares_is_not_a_reassignment() {
    fails("module(lib, ...) {\n  x = 1\n}", "no `let x` is in scope");
    // A `let` below the assignment is the same mistake written in the other order.
    fails("module(lib, ...) {\n  x = 1\n  let x = 2\n}", "comes below");
}

#[test]
fn an_option_is_written_with_emit() {
    fails(
        "module(lib, ...) demo {\n  options { enable: Bool = false }\n  enable = true\n}",
        "`emit enable = …` writes it",
    );
}

#[test]
fn a_pipe_hands_each_step_the_type_the_one_before_produced() {
    ok("let done = pipe \"a\" {\n  (n: Str) => 1\n  (count: Int) => count\n}");
    // The second step takes what the first produced, so a step written for another type is
    // reported where it is written.
    fails(
        "let wrong = pipe \"a\" {\n  (n: Str) => 1\n  (count: Str) => count\n}",
        "this step takes Str, but Int flows into it",
    );
}

#[test]
fn a_pipe_step_that_is_not_a_function_is_reported() {
    fails(
        "let wrong = pipe 1 { 2 }",
        "a pipe step is a function from Int, found Int",
    );
}

#[test]
fn a_step_may_take_the_value_through_the_placeholder() {
    // `add` takes its two numbers in order, so the placeholder says where the value goes.
    ok("let add = (a: Int, b: Int) => a + b\nlet x = pipe 2 { add(_, 3) }");
    // A step that reads the placeholder is a function of one value, and the value it
    // produces is the step's own type.
    fails(
        "let add = (a: Int, b: Int) => a + b\nlet x = pipe 2 { add(_, 3) } + \"s\"",
        "arithmetic needs numbers",
    );
}

#[test]
fn a_pipe_with_no_step_is_its_value() {
    ok("let same = pipe [ 1 ] { }");
    fails(
        "let wrong = pipe [ 1 ] { } + 1",
        "arithmetic needs numbers, not [Int] and Int",
    );
}

#[test]
fn a_name_spelled_pipe_keeps_its_meaning() {
    // The word is not reserved: a value named `pipe` sits in scope as any other name does.
    ok("let pipe = 1\nlet n = pipe + 1");
}

#[test]
fn a_nested_private_options_block_keys_its_fields_at_the_module_path() {
    // The body-level `private options` nested inside a block declares its fields where the
    // block declares its own, and marks them like the body-level form does.
    let (items, messages, _) = elaborate(
        r#"
module(config, ...) demo {
  options {
    shown: Int = 1
    private options { hidden: Str = "x" }
  }
}
"#,
    );
    assert!(messages.is_empty(), "unexpected diagnostics: {messages:#?}");
    let module = items
        .iter()
        .find_map(|item| match item {
            TopItem::Module(module) if !module.template => Some(module),
            _ => None,
        })
        .expect("a placed module");
    let declared: Vec<(String, bool)> = module
        .options
        .iter()
        .map(|option| (option.path.join("."), option.private))
        .collect();
    assert_eq!(
        declared,
        vec![
            ("demo.shown".to_string(), false),
            ("demo.hidden".to_string(), true),
        ]
    );
}

#[test]
fn an_open_record_tail_keeps_what_a_value_wrote() {
    // The declaration's tail is one row variable, and the default writes `b: Str` into it:
    // a read of the option knows the field's type instead of staying gradual.
    fails(
        "module(config, ...) demo {\n  options { s: { a: Int, ..rest } = { a = 1, b = \"x\" } }\n  let n: Int = config.demo.s.b\n}",
        "Int does not meet Str",
    );
    ok(
        "module(config, ...) demo {\n  options { s: { a: Int, ..rest } = { a = 1, b = \"x\" } }\n  let s: Str = config.demo.s.b\n}",
    );
    // Two reads of the one row see the same tail: each field keeps the type the value gave
    // it, so a read that disagrees with its own field is reported rather than ignored.
    ok(
        "module(config, ...) demo {\n  options { s: { a: Int, ..rest } = { a = 1, b = \"x\", c = 2 } }\n  let s: Str = config.demo.s.b\n  let n: Int = config.demo.s.c\n}",
    );
    fails(
        "module(config, ...) demo {\n  options { s: { a: Int, ..rest } = { a = 1, b = \"x\", c = 2 } }\n  let s: Str = config.demo.s.b\n  let n: Str = config.demo.s.c\n}",
        "Str does not meet Int",
    );
}

#[test]
fn a_returned_open_row_keeps_its_tail() {
    // A lambda whose parameter is an open record has that row as its result, so the fields a
    // call's argument wrote past the ones the row names are read through the return type
    // instead of stopping at the call.
    fails(
        "let id = (x: { ..r }) => x\nlet bad: Int = id({ a = 1, b = \"x\" }).b\n{ bad = bad }",
        "Int does not meet Str",
    );
    ok("let id = (x: { ..r }) => x\nlet ok: Str = id({ a = 1, b = \"x\" }).b\n{ ok = ok }");
    // Each read of the helper instantiates its tail apart, so the fields one call wrote say
    // nothing about another call's result: `two.b` is a field neither wrote, and the read
    // stays gradual rather than taking `one`'s `Str`.
    ok(
        "let id = (x: { ..r }) => x\nlet one = id({ a = 1, b = \"x\" })\nlet two = id({ a = 2, c = true })\nlet s: Str = one.b\nlet t: Int = two.b\nlet u: Bool = two.c\n{ one = one, two = two, t = t }\n",
    );
}

#[test]
fn a_merge_keeps_the_right_rows_tail() {
    // `&` is the target language's `//`: the labels are both sides', a label both write is
    // the right one's type, and the tail is the right one's too, so a helper that fills a
    // default and keeps the rest types the fields its caller added.
    fails(
        "let withDefaults = (spec: { system: Str, ..rest }) => ({ name = \"default\" } & spec)\nlet one = withDefaults({ system = \"a\", tag = \"x\" })\nlet n: Int = one.tag\n{ n = n }",
        "Int does not meet Str",
    );
    ok(
        "let withDefaults = (spec: { system: Str, ..rest }) => ({ name = \"default\" } & spec)\nlet one = withDefaults({ system = \"a\", tag = \"x\" })\nlet s: Str = one.tag\n{ one = one }\n",
    );
    fails(
        "let withName = (spec: { name: Int, ..rest }) => ({ name = \"default\" } & spec)\nlet m = withName({ name = 5 })\nlet s: Str = m.name\n{ s = s }",
        "Str does not meet Int",
    );
}

#[test]
fn a_merge_tail_may_not_hold_a_label_the_merge_wrote() {
    // The merged row names `name`, so the tail standing for the fields it does not name may
    // not hold one: the constraint has to travel with the variable a read of the helper
    // instantiates, or the result would type `name` from the default and read the caller's.
    fails(
        "let withDefaults = (spec: { system: Str, ..rest }) => ({ name = \"default\" } & spec)\nlet m = withDefaults({ system = \"a\", name = 5 })\n{ m = m }",
        "written in both records",
    );
}

#[test]
fn two_values_of_one_open_type_extend_its_tail() {
    // The tail is the record a value writes past the fields the row names, so a second value
    // adds its own fields instead of being refused for repeating the first. A field both
    // write is compared, which is where a real disagreement is reported.
    ok("let vs: [{ a: Int, ..rest }] = [ { a = 1, b = 2 }, { a = 2, b = 3 } ]\n{ vs = vs }");
    ok("let vs: [{ a: Int, ..rest }] = [ { a = 1, b = 2 }, { a = 2, c = 3 } ]\n{ vs = vs }");
    ok(
        "let f = (x: Bool) => {\n  let v: { a: Int, ..rest } = if x { { a = 1, b = 2 } } else { { a = 2, b = 3 } }\n  v.a\n}\n{ x = f(true) }",
    );
    fails(
        "let vs: [{ a: Int, ..rest }] = [ { a = 1, b = 2 }, { a = 2, b = \"s\" } ]\n{ vs = vs }",
        "Int does not meet Str",
    );
}

#[test]
fn a_punned_entry_reads_its_path_field_by_field() {
    // `{ r.b }` is `{ r = { b = r.b; }; }`: the read is the field of the name, not a name
    // spelled with a dot, which no caller supplies and no parameter list can hold.
    ok("let r = { b = 2 }\n{ r.b }");
    fails("{\n  a = 1\n  demo.port\n}", "`demo` is not bound here");
}

#[test]
fn self_is_bound_only_where_the_product_binds_it() {
    // A module's place in the configuration tree, a package test's derivation: those are
    // `self`. A file that is a value has neither, and a read used to leave a free variable.
    fails("self", "`self` is not bound here");
    ok("module(config, ...) demo {\n  options { a: Int = 1 }\n  emit demo.b = self.a\n}");
    ok(
        "package tool<Sys: BuildEnv> {\n  version = \"1\"\n  src = ./\n  meta { description = \"t\" }\n  tests.smoke = self\n}",
    );
}

#[test]
fn a_module_without_a_path_reads_its_options_at_the_root() {
    // The name of an option the module declares is a configuration read, whether or not the
    // module states a place: without one the place is the root.
    let (items, messages, _) =
        elaborate("module(config, ...) {\n  options { b: Int = 1 }\n  emit a = b\n}");
    assert!(messages.is_empty(), "{messages:#?}");
    let TopItem::Module(module) = &items[0] else {
        panic!("a module");
    };
    let read = module
        .statements
        .iter()
        .find_map(|statement| match statement {
            nxl_elab::core::Statement::Emit { value, .. } => Some(value),
            _ => None,
        });
    assert!(
        matches!(&read.expect("an emit").kind, nxl_elab::core::ExprKind::Option(path) if path == "b"),
        "the read is not the option"
    );
}

#[test]
fn a_body_that_binds_one_name_twice_writes_two_bindings() {
    // Both `let`s reach the product's one `let` block, so the second needs a name of its own;
    // before, both were written as `v` and the target language refused the file.
    let (items, messages, _) = elaborate(
        "package p<Sys: BuildEnv> {\n  let v = \"1\"\n  let v = \"2\"\n  version = v\n  src = ./\n  meta { description = \"d\" }\n}",
    );
    assert!(messages.is_empty(), "{messages:#?}");
    let TopItem::Package(package) = &items[0] else {
        panic!("a package");
    };
    let mut names = Vec::new();
    for entry in &package.entries {
        if let nxl_elab::core::CoreBuild::Other(nxl_elab::core::Statement::Let {
            names: bound,
            ..
        }) = entry
        {
            names.extend(bound.iter().cloned());
        }
    }
    assert_eq!(names, vec!["v".to_string(), "v__2".to_string()]);
}

#[test]
fn a_map_key_is_a_string() {
    // Selecting an entry says what the key is: the map's key type. An index of another type
    // is reported rather than accepted as a list's position.
    fails(
        "let m = { default = 1 } :: Map<Str, Int>\nm[0]",
        "expected Str, found Int",
    );
    fails(
        "let m = { default = 1 } :: Map<Str, Int>\nlet key = 0\nm.${key}",
        "expected Str, found Int",
    );
    ok("let m = { default = 1 } :: Map<Str, Int>\n{ a = m[\"default\"], b = m.${ \"default\" } }");
}

#[test]
fn a_coalesce_fallback_keeps_the_map_entry_type() {
    // The entry is `V`, so the fallback is checked against `V` and the result stays `V`
    // instead of becoming gradual.
    ok(
        "let m = { default = { port = 80 } } :: Map<Str, { port: Int }>\nlet key = \"missing\"\nlet v = m.${key} ?? { port = 8080 }\nlet port: Int = v.port\n{ port = port }",
    );
    fails(
        "let m = { default = { port = 80 } } :: Map<Str, { port: Int }>\nlet key = \"missing\"\nlet v = m.${key} ?? { port = \"x\" }\nv",
        "Int does not meet Str",
    );
}
