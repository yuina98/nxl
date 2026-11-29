//! The module shell a lowered tree is wrapped in.

use std::collections::BTreeMap;

use nxl_core::unit::{Path, Priority, Segment};
use nxl_core::{Effect, Type};
use nxl_elab::core::{Binary, Binding, DeclaredOption, Failure, ParamShape, Step};
use nxl_nix::{Bind, NixExpr, Op, Param, Selector};

use super::expression;
use super::globals::{
    collect_expression_globals, collect_globals, reads_option, reads_option_where, tree_writes_lib,
    uses_options,
};
use super::{LinkMode, Lowering};
use crate::Tree;
use crate::rebase::OutputTarget;

impl Lowering<'_> {
    /// The `options` attribute set: one `mkOption` per declaration.
    fn options(&self, declared: &[DeclaredOption]) -> NixExpr {
        let mut root = Node::default();
        for option in declared {
            root.insert(&option.path, option);
        }
        root.lower(self)
    }

    fn option_definition(&self, option: &DeclaredOption) -> NixExpr {
        // `@nixType(…)` is the target type written out; without it the type the checker derived
        // is the one rendered.
        let declared_type = match &option.nix_type {
            Some(written) => self.expression(written),
            None => self.nix_option_type(&option.ty, &option.field_defaults),
        };
        let mut bindings = vec![Bind::Named {
            name: "type".into(),
            value: declared_type,
            docs: Vec::new(),
        }];
        if let Some(default) = &option.default {
            bindings.push(Bind::Named {
                name: "default".into(),
                value: self.expression(default),
                docs: Vec::new(),
            });
        }
        if !option.docs.is_empty() {
            bindings.push(Bind::Named {
                name: "description".into(),
                value: NixExpr::string(option.docs.join("\n")),
                docs: Vec::new(),
            });
        }
        // `@defaultText(…)`: what the documentation shows where the default's value cannot be
        // read, which is the case for a derivation.
        if let Some(text) = &option.default_text {
            bindings.push(Bind::Named {
                name: "defaultText".into(),
                value: self.expression(text),
                docs: Vec::new(),
            });
        }
        // `@example(…)`: what the documentation shows as a value.
        if let Some(example) = &option.example {
            bindings.push(Bind::Named {
                name: "example".into(),
                value: self.expression(example),
                docs: Vec::new(),
            });
        }
        // `private options { … }` and `@internal`: the module reads the option, a reader does not.
        if option.private || option.internal {
            bindings.push(Bind::Named {
                name: "internal".into(),
                value: NixExpr::Bool(true),
                docs: Vec::new(),
            });
        }
        // `port: Port where 1..65535`: the condition is the option's `apply`, with `self` bound
        // to the value it checks — a read of the option itself is `self`, and a read of another
        // option is still the configuration's.
        if !option.asserts.is_empty() {
            // Every condition has to hold, so the chain reads `and`, and the first one that fails
            // is the one the message names. A read of this option is `self` in every position,
            // so the condition is lowered with that name bound to the option's own path.
            let lowering = self.with_option_self(option.path.join("."));
            let mut body: Option<NixExpr> = None;
            for (condition, failure) in &option.asserts {
                let checked = lowering.expression(condition);
                let failure = self.contract_failure(option, failure);
                // `if <cond> then <previous or self> else throw <msg>`: conditions are checked
                // inside out, so the first written one is the last to be tested.
                let test = NixExpr::if_then_else(
                    checked,
                    body.unwrap_or_else(|| NixExpr::ident("self")),
                    NixExpr::apply(NixExpr::ident("throw"), vec![failure]),
                );
                body = Some(test);
            }
            bindings.push(Bind::Named {
                name: "apply".into(),
                value: NixExpr::Lambda {
                    param: Param::Name("self".into()),
                    body: Box::new(body.unwrap_or_else(|| NixExpr::ident("self"))),
                },
                docs: Vec::new(),
            });
        }
        NixExpr::apply(
            NixExpr::ident("lib.mkOption"),
            vec![NixExpr::attrs(bindings)],
        )
    }

    /// The text a failing contract throws. A sentence the compiler wrote leads with the
    /// position of the declaration, so a failure at evaluation time names the line a reader can
    /// open; the words the source wrote are thrown as they stand.
    fn contract_failure(&self, option: &DeclaredOption, failure: &Failure) -> NixExpr {
        let description = match failure {
            Failure::Written(text) => return self.expression(text),
            Failure::Composed(wording) => wording.clone(),
            Failure::Bare => format!(
                "{}: the value does not satisfy the condition",
                option.path.join(".")
            ),
        };
        NixExpr::string(match self.position(&option.span) {
            Some(position) => format!("{position}: {description}"),
            None => description,
        })
    }
}

/// A module as the target language reads it: a function from the module arguments to the
/// attribute set it contributes.
pub struct Module {
    /// The file the module's path literals are written from.
    pub source: String,
    /// How the module names itself in `_file`: the path a reader sees, relative to the tree
    /// the compile was run from.
    pub display: String,
    pub line: u32,
    /// The module's own file, which is where its declarations stand; the text is what the
    /// line a contract names is counted in.
    pub file: std::path::PathBuf,
    pub text: String,
    pub options: Vec<DeclaredOption>,
    /// The path the module places itself at; an option it declares is read through it.
    pub self_path: Option<String>,
    /// The module arguments the body reads, which the generated function takes.
    pub params: Vec<String>,
    /// Where the generated file goes, which is what its path literals are written from.
    pub target: OutputTarget,
    /// How a reference to another module is written: a path of its own, or a select into the
    /// bundle this file is part of.
    pub link: LinkMode,
    /// The names the framework the module is mounted into binds, which it may read without
    /// declaring them. `@std/flake` states them as a context type, so no framework is named
    /// in the compiler.
    pub context: Vec<String>,
    /// The library's values, which a body that imports `@std/x` for its value inlines.
    pub library: Option<std::rc::Rc<dyn super::LibraryValues>>,
    pub tree: Tree,
}

impl Module {
    /// The module as the target language reads it: a function from the module arguments to
    /// the attribute set it contributes.
    pub fn lower(&self) -> NixExpr {
        let mut lowering =
            Lowering::with(self.target.clone(), self.link.clone(), self.source.clone());
        lowering.library = self.library.clone();
        // A failing contract says which line declared it, so the lowering holds the source the
        // line is counted in.
        lowering.origin = Some(std::rc::Rc::new(super::Origin {
            file: self.file.clone(),
            display: self.display.clone(),
            lines: nxl_diagnostics::LineIndex::new(&self.text),
        }));
        let mut bindings = Vec::new();
        bindings.push(Bind::Named {
            name: "_file".into(),
            value: NixExpr::string(format!("{}:{}", self.display, self.line)),
            docs: Vec::new(),
        });
        if !self.options.is_empty() {
            bindings.push(Bind::Named {
                name: "options".into(),
                value: lowering.options(&self.options),
                docs: Vec::new(),
            });
        }
        // `imports` is a key of the module itself, not of the configuration it produces,
        // so the cell that holds it is lifted out and written beside `config`. A guarded
        // import is not something the module system can express, so only a plain one moves.
        let import = Path::new(vec![nxl_core::unit::Segment::Name("imports".into())]);
        let mut tree = self.tree.clone();
        if let Some(cell) = tree.cells.remove(&import)
            && let NixExpr::Attrs(entries) = lowering.configuration(&crate::Tree {
                lets: Vec::new(),
                dynamic: BTreeMap::new(),
                cells: BTreeMap::from([(import, cell)]),
                guards: BTreeMap::new(),
                ordered: BTreeMap::new(),
            })
            && let Some(binding) = entries.into_iter().next()
        {
            bindings.push(binding);
        }
        bindings.push(Bind::Named {
            name: "config".into(),
            value: lowering.configuration(&tree),
            docs: Vec::new(),
        });
        let body = NixExpr::attrs(bindings);
        // `cfg` names the module's own place in the configuration tree, so an option it
        // declares is read from `cfg` both in its defaults and in its body. It has to wrap
        // the options as well as the configuration, which is why it sits here rather than
        // around `config`.
        let mut lets = Vec::new();
        if self.needs_cfg() {
            // A module written without a place is the root of the tree, so its own options
            // are the configuration's: `cfg` is `config` itself rather than a selection of it.
            let place = match &self.self_path {
                Some(path) => NixExpr::select(
                    NixExpr::ident("config"),
                    path.split('.').map(selector_of).collect::<Vec<_>>(),
                ),
                None => NixExpr::ident("config"),
            };
            lets.push(Bind::Named {
                name: "cfg".into(),
                value: place,
                docs: Vec::new(),
            });
        }
        for (names, value) in &self.tree.lets {
            if let Some(name) = names.first() {
                lets.push(Bind::Named {
                    name: name.clone(),
                    value: lowering.expression(value),
                    docs: Vec::new(),
                });
            }
        }
        let body = if lets.is_empty() {
            body
        } else {
            NixExpr::Let {
                bindings: lets,
                body: Box::new(body),
            }
        };
        // `.nxl` spelling is kept here: it is what tells a module reference from a path a
        // caller reads, and the bundle links those references before the spelling is
        // compiled away. A writer that is not the bundle compiles it itself.
        NixExpr::Lambda {
            param: Param::Record {
                fields: self.pattern_fields(),
                rest: true,
            },
            body: Box::new(body),
        }
    }

    /// Whether the module reads one of its own options, which is what needs `cfg`. A module
    /// without a place reads them at the root, so the answer does not depend on having one.
    fn needs_cfg(&self) -> bool {
        uses_options(&self.tree) || self.options_use_names()
    }

    /// Whether an option default or an option's assertion reads one of this module's options,
    /// which needs the `cfg` binding as well. A read of the option being defined is the
    /// `apply`'s own parameter, so it does not count.
    fn options_use_names(&self) -> bool {
        self.options.iter().any(|option| {
            if option.default.as_ref().is_some_and(reads_option) {
                return true;
            }
            let own: Vec<&str> = option.path.iter().map(String::as_str).collect();
            option.asserts.iter().any(|(condition, _)| {
                reads_option_where(condition, &|path| {
                    let read: Vec<&str> = path.split('.').collect();
                    !own.ends_with(&read)
                })
            })
        })
    }

    /// The parameters the generated function takes: the ones the module written declares,
    /// then every injected name its body actually reads. A name the body uses and the pattern
    /// omits would be a free variable in the output, so the pattern is computed from the body
    /// rather than trusted to the declaration.
    fn pattern_fields(&self) -> Vec<(String, Option<NixExpr>)> {
        let injected = &self.context;
        let mut names: Vec<String> = self
            .params
            .iter()
            .filter(|name| nxl_nix::is_identifier(name) && !injected.contains(name))
            .cloned()
            .collect();
        let mut used = Vec::new();
        if self.needs_cfg() {
            // `cfg = config.<path>` is written by the lowering, so its base is a parameter.
            used.push("config".to_string());
        }
        // `mkOption` and the `lib.types` constructors are written by the lowering rather
        // than by the source, so `lib` is needed as soon as the module declares an option.
        if !self.options.is_empty() {
            used.push("lib".to_string());
        }
        // `mkIf`, `mkDefault` and `mkForce` are written by the lowering, and a priority or a
        // guard is where they appear.
        if !self.tree.guards.is_empty()
            || self
                .tree
                .cells
                .values()
                .any(|cell| cell.priority != Priority::Normal)
        {
            used.push("lib".to_string());
        }
        // `lib.pipe` is written by the lowering, so a body that holds a pipe needs `lib` the
        // same way one that writes `mkIf` does.
        if tree_writes_lib(&self.tree) {
            used.push("lib".to_string());
        }
        collect_globals(&self.tree, &mut used);
        // An option's default and an option-level `assert` are expressions the lowering moves
        // into `mkOption`, so a name they read is read by the product too: leaving it out of
        // the pattern would make it a free variable there.
        for option in &self.options {
            if let Some(default) = &option.default {
                collect_expression_globals(default, &mut used);
            }
            for (condition, failure) in &option.asserts {
                collect_expression_globals(condition, &mut used);
                if let nxl_elab::core::Failure::Written(message) = failure {
                    collect_expression_globals(message, &mut used);
                }
            }
        }
        // Every name the body reads but does not bind becomes a parameter, injected or not:
        // a free variable in the product is a file the target language refuses by name.
        for name in used {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        // The framework's own arguments first, in the order the framework lists them, so a
        // generated pattern reads the same way whichever module wrote it.
        names.sort_by_key(|name| {
            injected
                .iter()
                .position(|known| known == name)
                .unwrap_or(injected.len())
        });
        names.into_iter().map(|name| (name, None)).collect()
    }
}

#[derive(Default)]
struct Node<'a> {
    children: BTreeMap<String, Node<'a>>,
    /// A path can be both a group and an option; the option wins.
    option: Option<&'a DeclaredOption>,
}

impl<'a> Node<'a> {
    fn insert(&mut self, path: &[String], option: &'a DeclaredOption) {
        match path.split_first() {
            None => self.option = Some(option),
            Some((name, rest)) => self
                .children
                .entry(name.clone())
                .or_default()
                .insert(rest, option),
        }
    }

    /// The value at this point: an `mkOption` where the path ends, an attribute set where it
    /// continues. The caller names the node, so the name is not written twice.
    fn lower(&self, lowering: &Lowering) -> NixExpr {
        if let Some(option) = self.option {
            return lowering.option_definition(option);
        }
        NixExpr::attrs(
            self.children
                .iter()
                .map(|(name, child)| Bind::Named {
                    name: name.clone(),
                    value: child.lower(lowering),
                    docs: Vec::new(),
                })
                .collect(),
        )
    }
}

/// `lib.types.<name> <argument>`.
pub(super) fn construct(name: &str, argument: NixExpr) -> NixExpr {
    NixExpr::apply(NixExpr::ident(format!("lib.types.{name}")), vec![argument])
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SegmentKey(pub(super) Segment);

pub(super) fn is_simple(name: &str) -> bool {
    nxl_nix::is_identifier(name)
}

/// A pattern as the parameter of the lambda a `for` maps with: the element an expression
/// binds, not a written parameter, so it carries no record or list shape of its own.
pub(super) fn pattern_param(bindings: &[Binding]) -> ParamShape {
    ParamShape {
        bindings: bindings.to_vec(),
        ty: Type::Any,
        record: false,
        rest: false,
        list: false,
    }
}

/// A record parameter: one field per name, each carrying its default, and the `...` that
/// lets a caller pass more than the pattern names.
pub(super) fn record_param(param: &ParamShape) -> Param {
    let fields: Vec<(String, Option<NixExpr>)> = param
        .bindings
        .iter()
        .map(|binding| {
            (
                binding.name.clone(),
                binding.default.as_deref().map(expression),
            )
        })
        .collect();
    Param::Record {
        fields,
        rest: param.rest || param.record,
    }
}

/// A read through the path a pattern bound a name to, with the fallback its field wrote:
/// `subject.a.b` for fields, `builtins.elemAt` for positions.
pub fn read_path(base: NixExpr, path: &[Step], fallback: Option<NixExpr>) -> NixExpr {
    let mut current = base;
    for (index, step) in path.iter().enumerate() {
        let last = index + 1 == path.len();
        current = match step {
            Step::Field(name) => NixExpr::Select {
                base: Box::new(current),
                path: vec![selector_of(name)],
                fallback: if last {
                    fallback.clone().map(Box::new)
                } else {
                    None
                },
            },
            Step::Index(at) => NixExpr::apply(
                NixExpr::select(
                    NixExpr::ident("builtins"),
                    [Selector::Name("elemAt".into())],
                ),
                vec![current, NixExpr::Int(*at)],
            ),
        };
    }
    current
}

/// A path segment as a selector, quoted when it is not an identifier.
pub(super) fn selector_of(segment: &str) -> Selector {
    if nxl_nix::is_identifier(segment) {
        Selector::Name(segment.to_string())
    } else {
        Selector::Quoted(segment.to_string())
    }
}

/// The target language has no `mod`, so the remainder is written as the division that leaves
/// it: `a - (a / b) * b`. `/` between two integers truncates toward zero, so the result has
/// the sign of the left operand — `-5 mod 2` is `-1` — and a divisor of zero is that
/// division's own division by zero, reported when the product is evaluated.
///
/// Each operand is read twice in that arithmetic, so both are bound: the product evaluates a
/// written operand once, which is what a `let` is for.
pub(super) fn modulo(left: NixExpr, right: NixExpr) -> NixExpr {
    let remainder = NixExpr::ident("__mod");
    let divisor = NixExpr::ident("__mod_by");
    let bind = |name: &str, value: NixExpr| Bind::Named {
        name: name.into(),
        value,
        docs: Vec::new(),
    };
    NixExpr::Let {
        bindings: vec![bind("__mod", left), bind("__mod_by", right)],
        body: Box::new(NixExpr::op(
            Op::Sub,
            remainder.clone(),
            NixExpr::op(
                Op::Mul,
                NixExpr::op(Op::Div, remainder, divisor.clone()),
                divisor,
            ),
        )),
    }
}

pub(super) fn operator(op: Binary) -> Op {
    match op {
        Binary::Range => Op::Concat,
        Binary::Or => Op::Or,
        Binary::And => Op::And,
        Binary::Eq => Op::Eq,
        Binary::Ne => Op::Ne,
        Binary::Lt => Op::Lt,
        Binary::Le => Op::Le,
        Binary::Gt => Op::Gt,
        Binary::Ge => Op::Ge,
        Binary::Add => Op::Add,
        Binary::Sub => Op::Sub,
        Binary::Concat => Op::Concat,
        Binary::Merge => Op::Update,
        Binary::Mul => Op::Mul,
        Binary::Div => Op::Div,
        // `mod` is written as arithmetic before this point, so it never reaches here; see
        // [`modulo`].
        Binary::Mod => Op::Concat,
        Binary::Coalesce => Op::Coalesce,
        Binary::Pipe => Op::Concat,
        Binary::HasAttr => Op::HasAttr,
    }
}

/// The names an arm binds; a wildcard arm that names the whole value binds one at an empty
/// path.
pub(super) fn arm_bindings(arm: &nxl_elab::core::Arm) -> &[Binding] {
    match &arm.pattern {
        nxl_elab::core::PatternShape::Variant { bindings, .. }
        | nxl_elab::core::PatternShape::Wildcard { bindings } => bindings,
        nxl_elab::core::PatternShape::Error => &[],
    }
}

/// Whether a body's effects are all handled by a module wrapper. A package body needs the
/// builder, which this pass does not lower yet.
pub fn handles_module(effects: &nxl_core::EffectRow) -> bool {
    effects
        .effects()
        .iter()
        .all(|effect| matches!(effect, Effect::Config | Effect::Fail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxl_diagnostics::Span;
    use nxl_elab::core::{ExprKind, TypedExpr};
    use std::sync::Arc;

    /// An option whose one condition fails, with the text a failure throws.
    fn option(name: &str, failure: Failure, line_start: u32) -> DeclaredOption {
        DeclaredOption {
            path: vec!["demo".into(), name.into()],
            ty: Type::Int,
            field_defaults: BTreeMap::new(),
            default: None,
            docs: Vec::new(),
            private: false,
            asserts: vec![(
                TypedExpr {
                    ty: Type::Bool,
                    kind: ExprKind::Bool(true),
                    effects: nxl_core::EffectRow::empty(),
                    span: Span::builtin(),
                },
                failure,
            )],
            nix_type: None,
            internal: false,
            example: None,
            default_text: None,
            span: Span::new(Arc::new("demo.nxl".into()), line_start, line_start + 1),
        }
    }

    fn printed(options: Vec<DeclaredOption>) -> String {
        // Three lines, so a contract can point at the one that declared it.
        let text = "module(lib, ...) demo {\n  options { p: Int where 1..10 = 5 }\n}\n";
        let module = Module {
            source: "demo.nxl".into(),
            display: "demo.nxl".into(),
            line: 1,
            file: "demo.nxl".into(),
            text: text.to_string(),
            options,
            self_path: Some("demo".into()),
            params: Vec::new(),
            target: OutputTarget::BesideSource,
            link: LinkMode::Standalone,
            context: Vec::new(),
            library: None,
            tree: Tree::default(),
        };
        nxl_nix::printer::print(&module.lower())
    }

    #[test]
    fn a_composed_contract_names_the_line_it_came_from() {
        let printed = printed(vec![option(
            "p",
            Failure::Composed("demo.p is not within 1 .. 10".into()),
            30,
        )]);
        assert!(
            printed.contains("throw \"nxl: demo.nxl:2: demo.p is not within 1 .. 10\""),
            "{printed}"
        );
    }

    #[test]
    fn a_written_contract_message_stands_as_it_was_written() {
        let printed = printed(vec![option(
            "p",
            Failure::Written(TypedExpr {
                ty: Type::Str,
                kind: ExprKind::Str(vec![nxl_elab::core::Part {
                    text: Some("a port is positive".into()),
                    value: None,
                }]),
                effects: nxl_core::EffectRow::empty(),
                span: Span::builtin(),
            }),
            30,
        )]);
        assert!(
            printed.contains("throw \"a port is positive\""),
            "{printed}"
        );
    }

    #[test]
    fn a_contract_declared_in_a_template_names_the_template() {
        // A `use` brings a template's options into the module that uses it, and they are
        // declared in the template's file: the sentence names the file a reader opens, and
        // the line is counted there rather than in the module.
        let directory = std::env::temp_dir().join(format!("nxl-blame-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("a directory");
        let template = directory.join("template.nxl");
        let text = "module App<Host> {\n  options {\n    port: Int where 1..10 = 5\n  }\n}\n";
        std::fs::write(&template, text).expect("a template");
        let offset = text.find("port: Int").expect("the declaration") as u32;
        let mut declared = option(
            "port",
            Failure::Composed("demo.port is not within 1 .. 10".into()),
            0,
        );
        declared.span = Span::new(Arc::new(template.clone()), offset, offset + 4);
        let printed = printed(vec![declared]);
        assert!(
            printed.contains("template.nxl:3: demo.port is not within 1 .. 10"),
            "{printed}"
        );
    }

    #[test]
    fn a_bare_assertion_states_the_option_and_the_line() {
        let printed = printed(vec![option("p", Failure::Bare, 30)]);
        assert!(
            printed.contains("nxl: demo.nxl:2: demo.p: the value does not satisfy the condition"),
            "{printed}"
        );
    }
}
