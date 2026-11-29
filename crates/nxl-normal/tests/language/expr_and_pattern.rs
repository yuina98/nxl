//! Expressions and patterns: the values the language writes and the names they bind.

use super::*;

#[test]
fn literals_keep_their_value() {
    let output = value(
        r#"{
  int = 42
  float = 1.5
  bool = true
  null = null
  list = [ 1 "two" ]
}"#,
    );
    assert!(output.contains("int = 42;"), "{output}");
    assert!(output.contains("float = 1.5;"), "{output}");
    assert!(output.contains("bool = true;"), "{output}");
    assert!(output.contains("null = null;"), "{output}");
    assert!(output.contains("[ 1 \"two\" ]"), "{output}");
}

#[test]
fn a_string_interpolates_and_escapes() {
    let output = value(
        r#"let name = "alice"
{ greeting = "hi ${name}" }"#,
    );
    assert!(output.contains("\"hi ${name}\""), "{output}");
}

#[test]
fn a_path_is_a_path_and_an_anchor_resolves() {
    let output = value(
        r#"{
  relative = ./a/b.nix
  parent = ../c.nix
  absolute = /etc/notes.md
  anchored = @/modules/x.nxl
}"#,
    );
    assert!(output.contains("./a/b.nix"), "{output}");
    assert!(output.contains("../c.nix"), "{output}");
    assert!(output.contains("/etc/notes.md"), "{output}");
    assert!(
        output.contains("@/modules/x.nxl") || output.contains("/modules/x"),
        "{output}"
    );
}

#[test]
fn an_index_is_an_elem_at_and_a_batch_selects_fields() {
    let output = value(
        r#"let xs = [ "a" "b" ]
let r = { a = 1 b = 2 }
{ first = xs[1] pair = r.[a b] }"#,
    );
    assert!(output.contains("builtins.elemAt xs 1"), "{output}");
    assert!(output.contains("a = r.a;"), "{output}");
    assert!(output.contains("b = r.b;"), "{output}");
}

#[test]
fn plus_takes_a_text_operand_the_way_concat_does() {
    // `+` concatenates two strings and joins a path to a string; an operand nothing has
    // constrained yet takes the other side's type, so a helper written that way is not
    // arithmetic.
    let output = value(
        r#"let label = s => s + "!"
let pathOf = p => p + "/file"
{ out = label("a") }"#,
    );
    assert!(output.contains("label = s: s + \"!\""), "{output}");
    assert!(output.contains("pathOf = p: p + \"/file\""), "{output}");
    // `-` has no text reading, so the same shape on `-` stays a type error.
    fails(
        r#"let bad = n => n - "x"
{ }"#,
        "arithmetic needs numbers",
    );
}

#[test]
fn operators_lower_to_their_nix_spelling() {
    let output = value(
        r#"let a = 1
let b = 2
{
  sum = a + b
  merge = { x = 1 } & { y = 2 }
  coalesce = { v = 1 }.v ?? 0
  piped = [ 2 3 ] |> builtins.length
}"#,
    );
    assert!(output.contains("a + b"), "{output}");
    assert!(output.contains("{ x = 1; } // { y = 2; }"), "{output}");
    // A field read with a fallback is the target language's own `or`.
    assert!(output.contains(".v or 0"), "{output}");
    // `|>` is a pipe of one step, and the target language applies the steps for it.
    assert!(
        output.contains("lib.pipe [ 2 3 ] [ builtins.length ]"),
        "{output}"
    );
}

#[test]
fn a_pipe_hands_the_value_through_every_step() {
    let output = value(
        r#"let hosts = { host1 = { enable = true, name = "host1" } }
{ names = pipe hosts {
    lib.attrValues
    builtins.filter(h => h.enable)
    map(h => h.name)
  }
}"#,
    );
    // The steps are one list, in the order they are applied.
    let steps = output.find("lib.attrValues").expect("the first step");
    let filter = output
        .find("builtins.filter (h: h.enable)")
        .expect("the second");
    let map = output.find("map (h: h.name)").expect("the third");
    assert!(output.contains("lib.pipe"), "{output}");
    assert!(steps < filter && filter < map, "{output}");
}

#[test]
fn a_step_may_take_the_value_through_the_placeholder() {
    let output = value(
        r#"let allowed = [ "host1" ]
{ member = pipe "host1" { builtins.elem(_, allowed) } }"#,
    );
    assert!(
        output.contains("lib.pipe \"host1\" [ (_: builtins.elem _ allowed) ]"),
        "{output}"
    );
}

#[test]
fn a_chain_and_a_block_are_one_pipe_and_an_empty_one_is_its_value() {
    let output = value(
        r#"let listed = [ 1, 2 ] |> builtins.length |> toString
let empty = pipe [ 1 ] { }
{ listed, empty }"#,
    );
    assert!(
        output.contains("lib.pipe [ 1 2 ] [ builtins.length toString ]"),
        "{output}"
    );
    // A pipe with no step is the value itself: there is nothing for `lib.pipe` to apply.
    assert!(output.contains("empty = [ 1 ];"), "{output}");
}

#[test]
fn a_coalesce_evaluates_its_left_side_once() {
    let output = value(r#"{ v = { a = 1 } ?? "default" }"#);
    // The value is bound, and the condition tests the binding rather than repeating it.
    assert_eq!(output.matches("{ a = 1; }").count(), 1, "{output}");
}

#[test]
fn a_body_that_binds_one_name_twice_writes_two_names() {
    // One `let` has one namespace in the target language, so the second binding of a name is
    // written with a symbol of its own; a read names the binding in force where it sits.
    let output = value(
        r#"let x = 1
let y = x
let x = 2
{ a = y, b = x }"#,
    );
    assert!(output.contains("x = 1;"), "{output}");
    assert!(output.contains("y = x;"), "{output}");
    assert!(output.contains("x__2 = 2;"), "{output}");
    assert!(output.contains("a = y; b = x__2;"), "{output}");

    let output = module(
        r#"module(lib, ...) demo {
  options { v: Int = 0 }
  let a = 1
  let b = a
  let a = 2
  emit v = a + b
}"#,
    );
    assert!(output.contains("a = 1;"), "{output}");
    assert!(output.contains("b = a;"), "{output}");
    assert!(output.contains("a__2 = 2;"), "{output}");
    assert!(output.contains("v = a__2 + b;"), "{output}");
}

#[test]
fn a_let_pattern_binds_by_position_and_by_field() {
    let output = value(
        r#"let { a b } = { a = 1 b = 2 }
let [ p q ] = [ 3 4 ]
{ a = a b = b p = p q = q }"#,
    );
    assert!(output.contains("a = { a = 1; b = 2; }.a;"), "{output}");
    assert!(output.contains("b = { a = 1; b = 2; }.b;"), "{output}");
    assert!(output.contains("builtins.elemAt [ 3 4 ] 0"), "{output}");
    assert!(output.contains("builtins.elemAt [ 3 4 ] 1"), "{output}");
}

#[test]
fn a_let_pattern_reaches_a_nested_field_and_a_default() {
    let output = value(
        r#"let { a: { b } } = { a = { b = 1 } }
let { c ? 2 } = { }
{ b = b c = c }"#,
    );
    assert!(output.contains("b = { a = { b = 1; }; }.a.b;"), "{output}");
    assert!(output.contains("c = { }.c or 2;"), "{output}");
}

#[test]
fn a_module_body_list_pattern_binds_by_position() {
    let output = module(
        r#"module(lib, ...) demo {
  options { v: Dynamic = 0 }
  let [p, q] = [ 3, 4 ]
  emit v = p
}"#,
    );
    assert!(
        output.contains("p = builtins.elemAt [ 3 4 ] 0;"),
        "{output}"
    );
    assert!(
        output.contains("q = builtins.elemAt [ 3 4 ] 1;"),
        "{output}"
    );
    assert!(!output.contains(").p"), "{output}");
}

#[test]
fn a_for_pattern_binds_every_name_it_writes() {
    let output = value(
        r#"let xs = [ { a = 1, b = 2 } ]
let records = for { a, b } in xs { a + b }
let pairs = for [ c, d ] in [ [ 1, 2 ] ] { d }
{ records = records pairs = pairs }"#,
    );
    assert!(output.contains("a = __arg.a;"), "{output}");
    assert!(output.contains("b = __arg.b;"), "{output}");
    assert!(output.contains("d = builtins.elemAt __arg 1;"), "{output}");
}

#[test]
fn a_match_arm_binds_the_value_it_does_not_name_a_member_of() {
    let output = value(
        r#"type B = variant { one, two }
let v: B = one
match v { x => x }"#,
    );
    assert!(output.contains("x = __match;"), "{output}");
}

#[test]
fn a_lambda_binds_a_renamed_or_nested_field() {
    let output = value(
        r#"{
  renamed = ({ x: y }) => y
  nested = ({ p: { q } }) => q
}"#,
    );
    assert!(output.contains("y = __arg.x;"), "{output}");
    assert!(output.contains("q = __arg.p.q;"), "{output}");
}

#[test]
fn a_lambda_destructures_a_record_list_or_nothing() {
    let output = value(
        r#"{
  record = ({ a, b ? 2, ... }) => a + b
  list = ([ a b ]) => a + b
  curried = a => b => a + b
}"#,
    );
    assert!(output.contains("{ a, b ? 2, ... }"), "{output}");
    assert!(output.contains("builtins.elemAt __list 0"), "{output}");
    assert!(output.contains("a: b: a + b"), "{output}");
}

#[test]
fn a_match_tests_the_tag_and_binds_the_payload() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    dsn: Str = ""
    backend: variant { sqlite, postgres { host: Str } } = sqlite
  }
  emit dsn = match backend {
    sqlite => "sqlite3"
    postgres({ host }) => "postgres://${host}"
  }
}"#,
    );
    assert!(output.contains("\"sqlite3\""), "{output}");
    assert!(output.contains("host = __match.host;"), "{output}");
}

#[test]
fn a_using_scope_qualifies_the_free_names_of_one_expression() {
    // `using pkgs [ sshfs ]` evaluates the list with every free name qualified by `pkgs`.
    let output = value(
        r#"let pkgs = { sshfs = "sshfs" }
let tools = using pkgs [ sshfs ]
{ tool = builtins.head tools }"#,
    );
    assert!(output.contains("pkgs.sshfs"), "{output}");
}

// ---------------------------------------------------------------- types

#[test]
fn a_positional_payload_is_written_at_payload() {
    let output = module(
        r#"module(lib, ...) demo {
  options { backend: variant { sqlite, mysql(Str) } = mysql("x") }
  emit name = match backend {
    sqlite => "lite"
    mysql(s) => s
  }
}"#,
    );
    assert!(output.contains("payload = \"x\""), "{output}");
    assert!(output.contains("s = __match.payload;"), "{output}");
}

#[test]
fn a_name_a_match_arm_binds_shadows_an_option() {
    let output = module(
        r#"module(lib, ...) demo {
  options {
    port: Port = 3002
    backend: variant { sqlite, postgres { port: Port } } = sqlite
  }
  emit dsn = match backend {
    sqlite => "sqlite3"
    postgres({ port }) => "postgres://${toString(port)}"
  }
}"#,
    );
    assert!(output.contains("port = __match.port;"), "{output}");
    assert!(output.contains("toString port"), "{output}");
    assert!(!output.contains("cfg.port"), "{output}");
}

#[test]
fn a_record_after_a_type_annotation_is_its_own_statement() {
    // `Str {` used to read as an inline record type, eating the record on the next line.
    let output = value(
        r#"let name: Str = "a"
{ value = name }"#,
    );
    assert!(output.contains("value = name;"), "{output}");
}

#[test]
fn a_hash_string_keeps_its_lines_and_escapes() {
    let output = value(
        r#"let text = """
  hi ${"there"}
  no escape: \n
"""
{ text = text }"#,
    );
    assert!(output.contains("hi ${"), "{output}");
}

#[test]
fn a_range_and_an_existence_check_survive() {
    let output = value(
        r#"let r = 1..3
let has = { a = 1 } ? a
{ r = r has = has }"#,
    );
    // `1..3` has no operator in the target language, and `? a` is its own form.
    assert!(output.contains("builtins.genList"), "{output}");
    assert!(output.contains("? a"), "{output}");
}

#[test]
fn a_record_key_may_be_computed() {
    let output = value(
        r#"let key = "name"
{ "${key}" = 1 }"#,
    );
    assert!(output.contains("${key}"), "{output}");
}

// ---------------------------------------------------------------- more modules

#[test]
fn a_second_top_level_value_is_reported_instead_of_dropped() {
    // A file is its declarations and one value. Keeping only the last expression would read
    // as a working file while the earlier one went nowhere.
    let messages = messages(
        r#"let a = 1
{ x = a }
{ y = 2 }"#,
    );
    assert!(
        messages.iter().any(|message| message.contains("E0461")),
        "{messages:#?}"
    );
}

#[test]
fn a_value_file_reads_another_one_through_an_alias() {
    let output = value(
        r#"import "./a.nxl" as A
{ got = A.answer }"#,
    );
    assert!(output.contains("A = import ./a.nxl;"), "{output}");
    assert!(output.contains("got = A.answer;"), "{output}");
}

// ---------------------------------------------------------------- the flake surface

#[test]
fn a_pipe_in_a_value_takes_the_names_it_reads_as_parameters() {
    // The product calls `lib.pipe`, and a name the file reads but does not bind is a
    // parameter: a free variable in the product is a file the target language refuses.
    let output = value(
        r#"let hosts = { host1 = { enable = true } }
pipe hosts { builtins.attrValues }"#,
    );
    assert!(output.starts_with("{ lib, ... }:"), "{output}");
    assert!(
        output.contains("lib.pipe hosts [ builtins.attrValues ]"),
        "{output}"
    );
}

#[test]
fn a_global_the_target_language_binds_is_not_a_parameter() {
    // `1..3` is written as `builtins.genList` while lowering, and the file is still the list
    // itself: `builtins` is a name the target language has, so no caller supplies it, and a
    // parameter would make the file a function nothing can call without it.
    let output = value("let r = 1..3\nr");
    assert!(!output.starts_with("{"), "{output}");
    assert!(output.contains("builtins.genList"), "{output}");
}
