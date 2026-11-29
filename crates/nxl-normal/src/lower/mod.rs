//! Lowering Core to the Nix expression IR.
//!
//! Every file here writes into one output, so the pieces share `Lowering`: `statement` turns
//! the tree's cells and the expressions inside them into `NixExpr`, `module` wraps a tree in
//! the shell the module system reads, `types` describes a core type as a `lib.types`
//! constructor, and `globals` finds the names the surroundings have to supply.

use std::rc::Rc;

use nxl_elab::core::{ModuleId, TypedExpr};
use nxl_nix::{NixExpr, Selector};

use crate::Tree;
use crate::rebase::OutputTarget;

mod globals;
mod module;
mod statement;
mod types;

pub use globals::in_expression_public;
pub(crate) use globals::{collect_tree_globals, expression_globals, writes_lib};
pub use module::{Module, handles_module, read_path};
pub use types::nix_type;

/// How a reference to another module of the tree is written.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum LinkMode {
    /// A file of its own: the reference is the path of the module's generated `.nix`.
    #[default]
    Standalone,
    /// A bundle holds every module, so the reference selects the entry it keeps: `self` inside
    /// the bundle, `(import ./bundle.nix)` in the flake that reads it.
    Bundled { base: NixExpr },
}

/// A rule a caller adds for a node, before the default one: a lowering with a vocabulary of
/// its own — a package body — answers with what the node means to it, and the default rule
/// never sees it.
pub trait Rules {
    fn node(&self, expr: &TypedExpr, lowering: &Lowering<'_>) -> Option<NixExpr>;
}

/// The values the library files write, read on demand.
///
/// A bundle holds every library file under its id, so a reference selects that entry. A file
/// written beside its source has no bundle to select from and `@std/x` is not a path the
/// target language can read, so the value the file writes is written where the import stands.
pub trait LibraryValues {
    fn value(&self, id: &str) -> Option<NixExpr>;
}

/// One lowering: every expression it builds is written into the same file, so the path
/// literals it holds are resolved here, against the file that wrote them, and a module
/// reference is written the way that file can read it.
pub struct Lowering<'rules> {
    target: OutputTarget,
    link: LinkMode,
    /// The caller's own rules, applied to each node before the default one.
    rules: Option<&'rules dyn Rules>,
    /// The library's values, for a product written beside its source.
    library: Option<Rc<dyn LibraryValues>>,
    /// The file being lowered, which a module's path is written from when the output is a
    /// tree of its own.
    source: std::path::PathBuf,
    /// The name `self` is written as, when the value it means is bound somewhere else: a
    /// host's `checks` read `self` as the configuration that host builds.
    self_as: Option<String>,
    /// Where a generated contract's sentence came from. Only a module has an answer: its
    /// `_file` already names the source, and the lines are counted in that source.
    origin: Option<Rc<Origin>>,
    /// The option whose `apply` is being written. A read of it is `self`, the value the
    /// `apply` receives, and not a selection out of `cfg`.
    option_self: Option<String>,
}

/// The source a generated contract's sentence names: the file as a reader knows it, and the
/// lines of its text, so the position of a declaration is the one the reader sees.
struct Origin {
    /// The module's own file, which is where most of its declarations stand.
    file: std::path::PathBuf,
    display: String,
    lines: nxl_diagnostics::LineIndex,
}

impl<'rules> Lowering<'rules> {
    pub fn new(target: OutputTarget, source: impl Into<std::path::PathBuf>) -> Lowering<'static> {
        Lowering {
            target,
            link: LinkMode::Standalone,
            rules: None,
            library: None,
            source: source.into(),
            self_as: None,
            origin: None,
            option_self: None,
        }
    }

    /// The same lowering, with `self` written as `name`.
    pub fn with_self(&self, name: Option<String>) -> Lowering<'static> {
        Lowering {
            target: self.target.clone(),
            link: self.link.clone(),
            rules: None,
            library: self.library.clone(),
            source: self.source.clone(),
            self_as: name,
            origin: None,
            option_self: None,
        }
    }

    /// A lowering whose output goes inside a bundle, so a module reference is a select into
    /// the set `base` names.
    pub fn bundled(
        target: OutputTarget,
        source: impl Into<std::path::PathBuf>,
        base: NixExpr,
    ) -> Lowering<'static> {
        Lowering {
            target,
            link: LinkMode::Bundled { base },
            rules: None,
            library: None,
            source: source.into(),
            self_as: None,
            origin: None,
            option_self: None,
        }
    }

    /// The same, with the caller's rules applied to every node first.
    pub fn with_rules<'r>(&self, rules: &'r dyn Rules) -> Lowering<'r> {
        Lowering {
            target: self.target.clone(),
            link: self.link.clone(),
            rules: Some(rules),
            library: self.library.clone(),
            source: self.source.clone(),
            self_as: self.self_as.clone(),
            origin: None,
            option_self: None,
        }
    }

    /// The same lowering with one option named: while its `apply` is written, a read of that
    /// option is `self`, wherever the condition puts it. Every other read is still the
    /// configuration's.
    pub fn with_option_self(&self, path: String) -> Lowering<'rules> {
        Lowering {
            target: self.target.clone(),
            link: self.link.clone(),
            rules: self.rules,
            library: self.library.clone(),
            source: self.source.clone(),
            self_as: self.self_as.clone(),
            origin: self.origin.clone(),
            option_self: Some(path),
        }
    }

    pub fn with(
        target: OutputTarget,
        link: LinkMode,
        source: impl Into<std::path::PathBuf>,
    ) -> Lowering<'static> {
        Lowering {
            target,
            link,
            rules: None,
            library: None,
            source: source.into(),
            self_as: None,
            origin: None,
            option_self: None,
        }
    }

    /// The same lowering, reading `@std/x` through `library` where the output stands alone.
    pub fn with_library(&mut self, library: Rc<dyn LibraryValues>) -> &mut Self {
        self.library = Some(library);
        self
    }

    /// Whether a read names the option whose `apply` is being written. The read may be the
    /// option's full path (what `self` stands for) or the relative one the module body writes
    /// (`port`, `settings.port`), so the own path is what the read has to end with.
    pub(super) fn reads_the_option_under_check(&self, path: &str) -> bool {
        if path.is_empty() {
            return false;
        }
        let Some(own) = &self.option_self else {
            return false;
        };
        let own: Vec<&str> = own.split('.').collect();
        let read: Vec<&str> = path.split('.').collect();
        own.ends_with(&read)
    }

    /// The position a contract's sentence names, when this lowering writes a module: the file
    /// a reader knows, then the line the offset sits on. A `use` brings a template's options
    /// into the module that uses it, and they are declared in the template's file, so the
    /// sentence names the file a reader opens rather than the one being written.
    fn position(&self, span: &nxl_diagnostics::Span) -> Option<String> {
        let origin = self.origin.as_ref()?;
        let (display, line) = if span.file() == origin.file.as_path() {
            (origin.display.clone(), origin.lines.line_of(span.start))
        } else {
            let text = std::fs::read_to_string(span.file()).ok()?;
            (
                nxl_core::path::display(span.file()),
                nxl_diagnostics::LineIndex::new(&text).line_of(span.start),
            )
        };
        Some(format!("nxl: {display}:{line}"))
    }

    /// The file this lowering writes into.
    pub fn target(&self) -> &OutputTarget {
        &self.target
    }

    /// The name a lexical binding is written with.
    ///
    /// Two bindings of one spelling are already apart where it matters: the elaborator gives a
    /// `let` that rebinds a name a symbol of its own, and a body-bound name is a `Local` while
    /// a name the surroundings supply is an `Ambient`, so the pattern a package takes can
    /// never capture one. What remains is deliberate shadowing — a lambda parameter over an
    /// outer `let` — which the target language scopes the same way the source does. The
    /// identity travels with the node so a rule that has to tell two bindings apart can.
    fn local_name(&self, _id: nxl_core::SymbolId, name: &str) -> String {
        name.to_string()
    }

    /// How a module reference is written here.
    pub fn link(&self) -> &LinkMode {
        &self.link
    }

    /// The file being lowered, which a package written as a value names as its source too.
    pub fn source(&self) -> &std::path::Path {
        &self.source
    }

    /// A module the tree holds, written so this output can read it.
    fn module_reference(&self, target: &ModuleId, target_file: &std::path::Path) -> NixExpr {
        match &self.link {
            LinkMode::Standalone => NixExpr::Path(crate::rebase::literal_for(
                &target_file.with_extension("nix"),
                &self.source,
                &self.target,
            )),
            LinkMode::Bundled { base } => {
                NixExpr::select(base.clone(), [Selector::Quoted(target.0.clone())])
            }
        }
    }

    /// A tree as a plain Nix expression, for a caller that only wants to see it.
    fn tree_expression(&self, tree: &Tree) -> NixExpr {
        self.configuration(tree)
    }
}

/// A typed expression as a Nix expression, for a caller that writes no file of its own.
pub fn expression(expr: &TypedExpr) -> NixExpr {
    Lowering::new(OutputTarget::Unchanged, "").expression(expr)
}

/// The configuration tree as an attribute set, for a caller that writes no file of its own.
pub fn configuration(tree: &Tree) -> NixExpr {
    Lowering::new(OutputTarget::Unchanged, "").configuration(tree)
}

/// A normalized tree as a Nix expression, for a caller that writes no file of its own.
pub fn tree_expression(tree: &Tree) -> NixExpr {
    Lowering::new(OutputTarget::Unchanged, "").tree_expression(tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;
    use nxl_core::EffectRow;
    use nxl_core::Type;
    use nxl_core::unit::Segment;
    use nxl_diagnostics::Span;
    use nxl_elab::core::{ExprKind, ModuleId, Statement, TypedBlock};

    use std::sync::Arc;

    fn module_reference(written_in: &str, target: &str) -> TypedExpr {
        TypedExpr {
            ty: Type::Path,
            kind: ExprKind::ImportModule {
                target: ModuleId(target.to_string()),
                target_file: Arc::new(std::path::PathBuf::from(format!("{target}.nxl"))),
            },
            effects: EffectRow::empty(),
            span: Span::new(Arc::new(std::path::PathBuf::from(written_in)), 0, 0),
        }
    }

    /// A library file answers with the value its text holds: `@std/nix` is a record of
    /// helpers, and nothing in it reads the tree.
    struct Fixture;

    impl LibraryValues for Fixture {
        fn value(&self, id: &str) -> Option<NixExpr> {
            (id == "@std/nix").then(|| {
                NixExpr::attrs(vec![nxl_nix::Bind::Named {
                    name: "optional".into(),
                    value: NixExpr::ident("helper"),
                    docs: Vec::new(),
                }])
            })
        }
    }

    fn import_call(target: &str) -> TypedExpr {
        TypedExpr {
            ty: Type::Any,
            kind: ExprKind::Call {
                callee: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Ambient("import".into()),
                    effects: EffectRow::empty(),
                    span: Span::builtin(),
                }),
                arguments: vec![module_reference("demo.nxl", target)],
            },
            effects: EffectRow::empty(),
            span: Span::builtin(),
        }
    }

    #[test]
    fn a_library_value_beside_its_source_is_the_value_the_file_writes() {
        // `@std/nix` is a bundle entry, and a file written beside its source has no bundle to
        // select from: the value stands where the import does.
        let mut lowering = Lowering::new(OutputTarget::BesideSource, "demo.nxl");
        lowering.with_library(std::rc::Rc::new(Fixture));
        let value = lowering.expression(&import_call("@std/nix"));
        assert_eq!(nxl_nix::printer::print(&value), "{ optional = helper; }\n");
    }

    #[test]
    fn a_library_value_a_lowering_does_not_know_stays_a_read() {
        let value = Lowering::new(OutputTarget::BesideSource, "demo.nxl")
            .expression(&import_call("@std/nix"));
        assert_eq!(nxl_nix::printer::print(&value), "import @std/nix.nix\n");
    }

    #[test]
    fn a_module_reference_beside_its_source_is_the_generated_file_next_to_it() {
        let value = Lowering::new(OutputTarget::BesideSource, "modules/default.nxl")
            .expression(&module_reference("modules/default.nxl", "modules/checks"));
        assert_eq!(nxl_nix::printer::print(&value), "./checks.nix\n");
    }

    #[test]
    fn a_module_reference_in_a_bundle_selects_the_entry() {
        let value = Lowering::bundled(
            OutputTarget::At(std::path::PathBuf::from("bundle.nix")),
            "modules/default.nxl",
            NixExpr::ident("self"),
        )
        .expression(&module_reference("modules/default.nxl", "modules/checks"));
        assert_eq!(nxl_nix::printer::print(&value), "self.\"modules/checks\"\n");
    }

    #[test]
    fn an_import_of_a_module_is_the_select_its_argument_stands_for() {
        let call = TypedExpr {
            ty: Type::Any,
            kind: ExprKind::Call {
                callee: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Ambient("import".into()),
                    effects: EffectRow::empty(),
                    span: Span::builtin(),
                }),
                arguments: vec![module_reference("flake.nxl", "lib/values")],
            },
            effects: EffectRow::empty(),
            span: Span::builtin(),
        };
        let value = Lowering::bundled(
            OutputTarget::At(std::path::PathBuf::from("bundle.nix")),
            "flake.nxl",
            NixExpr::ident("self"),
        )
        .expression(&call);
        assert_eq!(nxl_nix::printer::print(&value), "self.\"lib/values\"\n");
    }

    fn int(value: i64) -> TypedExpr {
        TypedExpr {
            ty: Type::Int,
            kind: ExprKind::Int(value),
            effects: EffectRow::empty(),
            span: Span::builtin(),
        }
    }

    #[test]
    fn a_single_cell_becomes_one_binding() {
        let normalized = crate::normalize(
            &[Statement::Emit {
                dynamic: Vec::new(),
                path: vec![Segment::Name("a".into())],
                value: int(1),
                span: Span::builtin(),
                append: false,
                order: None,
            }],
            &Span::builtin(),
        );
        let printed = nxl_nix::printer::print(&configuration(&normalized.tree));
        assert_eq!(printed, "{ a = 1; }\n");
    }

    #[test]
    fn nested_paths_become_nested_sets() {
        let normalized = crate::normalize(
            &[Statement::Emit {
                dynamic: Vec::new(),
                path: vec![
                    Segment::Name("services".into()),
                    Segment::Name("forgejo".into()),
                    Segment::Name("port".into()),
                ],
                value: int(3002),
                span: Span::builtin(),
                append: false,
                order: None,
            }],
            &Span::builtin(),
        );
        let printed = nxl_nix::printer::print(&configuration(&normalized.tree));
        // A set whose entries each fit on one line stays on one line.
        assert_eq!(printed, "{ services = { forgejo = { port = 3002; }; }; }\n");
    }

    #[test]
    fn a_guard_becomes_mk_if() {
        let block = TypedExpr {
            ty: Type::Unit,
            kind: ExprKind::Block {
                body: Box::new(TypedBlock {
                    statements: vec![Statement::Emit {
                        dynamic: Vec::new(),
                        path: vec![Segment::Name("x".into())],
                        value: int(1),
                        span: Span::builtin(),
                        append: false,
                        order: None,
                    }],
                    value: None,
                }),
            },
            effects: EffectRow::empty(),
            span: Span::builtin(),
        };
        let conditional = TypedExpr {
            ty: Type::Unit,
            kind: ExprKind::If {
                condition: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Ambient("cfg.enable".into()),
                    effects: EffectRow::empty(),
                    span: Span::builtin(),
                }),
                then_branch: Box::new(block),
                else_branch: None,
            },
            effects: EffectRow::empty(),
            span: Span::builtin(),
        };
        let normalized = crate::normalize(&[Statement::Expr(conditional)], &Span::builtin());
        let printed = nxl_nix::printer::print(&configuration(&normalized.tree));
        assert!(printed.contains("lib.mkIf cfg.enable"), "{printed}");
        assert!(printed.contains("x = 1;"), "{printed}");
        let _ = Value {
            expr: int(1),
            append: false,
        };
    }

    #[test]
    fn a_priority_carries_into_the_output() {
        let normalized = crate::normalize(
            &[Statement::Emit {
                append: false,
                order: None,
                dynamic: Vec::new(),
                path: vec![Segment::Name("x".into())],
                value: TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Call {
                        callee: Box::new(TypedExpr {
                            ty: Type::Any,
                            kind: ExprKind::Field {
                                base: Box::new(TypedExpr {
                                    ty: Type::Any,
                                    kind: ExprKind::Ambient("lib".into()),
                                    effects: EffectRow::empty(),
                                    span: Span::builtin(),
                                }),
                                name: "mkForce".into(),
                                dynamic: None,
                            },
                            effects: EffectRow::empty(),
                            span: Span::builtin(),
                        }),
                        arguments: vec![int(1)],
                    },
                    effects: EffectRow::empty(),
                    span: Span::builtin(),
                },
                span: Span::builtin(),
            }],
            &Span::builtin(),
        );
        let printed = nxl_nix::printer::print(&configuration(&normalized.tree));
        assert!(printed.contains("lib.mkForce"), "{printed}");
    }

    #[test]
    fn a_scalar_check_compares_the_two_writes_where_the_product_runs() {
        let dynamic = TypedExpr {
            ty: Type::Int,
            kind: ExprKind::Ambient("n".into()),
            effects: EffectRow::empty(),
            span: Span::builtin(),
        };
        let write = |value: TypedExpr| Statement::Emit {
            dynamic: Vec::new(),
            path: vec![Segment::Name("x".into())],
            value,
            span: Span::builtin(),
            append: false,
            order: None,
        };
        let normalized = crate::normalize(&[write(int(1)), write(dynamic)], &Span::builtin());
        let printed = nxl_nix::printer::print(&configuration(&normalized.tree));
        assert!(printed.contains("__join0 == __join1"), "{printed}");
        assert!(printed.contains("throw"), "{printed}");
    }

    #[test]
    fn a_type_maps_to_its_lib_types_constructor() {
        let printed = nxl_nix::printer::print(&nix_type(&Type::Optional(Box::new(Type::Path))));
        assert_eq!(printed, "lib.types.nullOr lib.types.path\n");
        let printed = nxl_nix::printer::print(&nix_type(&Type::List(Box::new(Type::Str))));
        assert_eq!(printed, "lib.types.listOf lib.types.str\n");
    }
}
