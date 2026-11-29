//! `module` declarations: the body statements, the `emit` target path and `use` templates.
//!
//! The body is a list of statements in source order, and a template's options arrive at the
//! path the container names, so instantiation is the same walk with a different prefix.

use super::pattern::{label_of, pattern_names, pattern_names_at, projected, with_default};
use super::string_path::render_string;
use super::*;

/// The word a build entry was written with, and where it sits, for a diagnostic that names it.
fn build_entry_name(item: &ast::BuildItem) -> (&'static str, nxl_diagnostics::Span) {
    match item {
        ast::BuildItem::Section { section, span, .. } => (
            match section {
                ast::Section::Identity => "pname/version/src",
                ast::Section::Meta => "meta",
                ast::Section::Args => "args",
                ast::Section::Deps => "deps",
                ast::Section::Build => "build",
                ast::Section::Tests => "tests",
                ast::Section::Passthru => "passthru",
            },
            span.clone(),
        ),
        ast::BuildItem::Builder(value) => ("builder", value.span.clone()),
        ast::BuildItem::Phase { body, .. } => ("phase", body.span.clone()),
        ast::BuildItem::From {
            value,
            body,
            target,
        } => (
            "from",
            value
                .as_ref()
                .map(|value| value.span.clone())
                .or_else(|| body.as_ref().map(|body| body.span.clone()))
                .or_else(|| {
                    target
                        .as_ref()
                        .and_then(|path| path.first())
                        .map(|_| nxl_diagnostics::Span::builtin())
                })
                .unwrap_or_else(nxl_diagnostics::Span::builtin),
        ),
        ast::BuildItem::Run(value) => ("run", value.span.clone()),
        ast::BuildItem::Order { target, .. } => ("before/after", target.span.clone()),
        ast::BuildItem::Main(value) => ("main", value.span.clone()),
    }
}

/// Renders an attribute path for a key or a message.
pub fn render_path(path: &ast::AttrPath) -> String {
    let mut parts = Vec::new();
    for segment in path {
        match segment {
            ast::Segment::Name(name) | ast::Segment::Quoted(name) => parts.push(name.clone()),
            ast::Segment::Dynamic(_) => parts.push("${…}".to_string()),
        }
    }
    parts.join(".")
}

/// Whether a key holds a module list: `imports` is the module system's own, and `modules` is
/// the list a host record and a flake's `evalModules` call name. A path written there names a
/// module, whatever its spelling.
pub(crate) fn is_module_list_name(name: &str) -> bool {
    matches!(name, "imports" | "modules")
}

/// Whether a write lands at such a key.
pub(crate) fn is_module_list(path: &[nxl_core::unit::Segment]) -> bool {
    match path {
        [nxl_core::unit::Segment::Name(name)] => is_module_list_name(name),
        _ => false,
    }
}

/// Whether a branch of an `if` is a list of items rather than a value: a block with no tail.
/// Only such an `if` acts on the body it is written in.
fn runs_items(expr: &ast::Expr) -> bool {
    matches!(&expr.kind, ast::ExprKind::Block(block) if block.tail.is_none())
}

/// Whether a branch of an `if` in statement position runs items of the body holding it: a
/// tail-less block, or an `else if` that does the same in turn.
fn runs_items_or_else_if(expr: &ast::Expr) -> bool {
    match &expr.kind {
        ast::ExprKind::Block(block) => block.tail.is_none(),
        ast::ExprKind::If(inner) => joins_frames(inner),
        _ => false,
    }
}

/// Whether an `if` in statement position replaces a local of the body holding it, so that the
/// versions its two exits leave have to be joined. A nested `if` counts: what it leaves is
/// this body's to join in turn.
fn joins_frames(branch: &ast::IfExpr) -> bool {
    if !runs_items(&branch.then_branch) {
        return false;
    }
    if let Some(other) = &branch.else_branch
        && !runs_items_or_else_if(other)
    {
        return false;
    }
    reassigns(&branch.then_branch)
        || branch
            .else_branch
            .as_ref()
            .is_some_and(|other| reassigns(other) || matches!(other.kind, ast::ExprKind::If(_)))
}

fn reassigns(expr: &ast::Expr) -> bool {
    match &expr.kind {
        ast::ExprKind::Block(block) => block.items.iter().any(reassigns_item),
        ast::ExprKind::If(branch) => {
            runs_items(&branch.then_branch)
                && (reassigns(&branch.then_branch)
                    || branch
                        .else_branch
                        .as_ref()
                        .is_some_and(|other| reassigns(other)))
        }
        _ => false,
    }
}

fn reassigns_item(item: &ast::ModuleItem) -> bool {
    match item {
        ast::ModuleItem::Assign(_) => true,
        ast::ModuleItem::Expr(expr) => reassigns(expr),
        _ => false,
    }
}

/// One local an `if` joins: the version each exit left, and the version the join is given.
struct Joined {
    name: String,
    ty: Type,
    then_written: String,
    else_written: String,
    version: u32,
}

/// The statements of a branch that define a value: the `let`s it declares and the versions it
/// binds. What it writes into the tree is left out, because that belongs under the guard and
/// not inside a value.
fn definitions(branch: &TypedExpr) -> Vec<Statement> {
    match &branch.kind {
        ExprKind::Block { body } => body
            .statements
            .iter()
            .filter(|statement| matches!(statement, Statement::Let { .. } | Statement::Bind { .. }))
            .cloned()
            .collect(),
        _ => Vec::new(),
    }
}

/// A read of a local by the name the product writes it as: how a branch ends in the version
/// it left.
fn read_local(name: &str, ty: &Type) -> TypedExpr {
    TypedExpr {
        ty: ty.clone(),
        kind: ExprKind::Local {
            id: nxl_core::SymbolId(0),
            name: name.to_string(),
        },
        effects: nxl_core::EffectRow::empty(),
        span: Span::builtin(),
    }
}

/// The value a branch of a one-local join has: the definitions it needs, then the version it
/// left.
fn ending(definitions: &[Statement], ty: &Type, written: &str) -> TypedExpr {
    let span = Span::builtin();
    TypedExpr {
        ty: ty.clone(),
        kind: ExprKind::Block {
            body: Box::new(TypedBlock {
                statements: definitions.to_vec(),
                value: Some(Box::new(read_local(written, ty))),
            }),
        },
        effects: nxl_core::EffectRow::empty(),
        span,
    }
}

/// The value a branch of a several-local join has: the definitions it needs, then every
/// joined local at the version that branch left.
fn record_of(definitions: &[Statement], joined: &[Joined], ty: &Type, then: bool) -> TypedExpr {
    let fields = joined
        .iter()
        .map(|entry| Field {
            name: entry.name.clone(),
            dynamic_name: None,
            value: read_local(
                if then {
                    &entry.then_written
                } else {
                    &entry.else_written
                },
                &entry.ty,
            ),
            punned: false,
        })
        .collect();
    let span = Span::builtin();
    TypedExpr {
        ty: ty.clone(),
        kind: ExprKind::Block {
            body: Box::new(TypedBlock {
                statements: definitions.to_vec(),
                value: Some(Box::new(TypedExpr {
                    ty: ty.clone(),
                    kind: ExprKind::Record(fields),
                    effects: nxl_core::EffectRow::empty(),
                    span: span.clone(),
                })),
            }),
        },
        effects: nxl_core::EffectRow::empty(),
        span,
    }
}

impl Elaborator<'_> {
    pub(crate) fn module_item(&mut self, module: &ast::ModuleDecl) -> CoreModule {
        self.env.push_at(Some(&module.span));
        // The parameters of a placed module are the values the module system passes;
        // anything the file does not declare is `Any`.
        if let ast::ModuleHeader::Placed { params, .. } = &module.header {
            for param in params {
                let ty = param.ty.as_ref().map(|ty| self.ty(ty));
                for (name, span) in pattern_names_at(&param.pattern) {
                    self.env.bind_parameter_at(
                        name,
                        ty.clone().unwrap_or(Type::Any),
                        &span,
                        crate::core::BindingKind::ModuleParameter,
                    );
                }
            }
        }
        self.in_template = matches!(module.header, ast::ModuleHeader::Template { .. });
        // `self` names the module's own place, so this is the one body it is bound in.
        // Nothing outside a module body binds it, and a read there is a name error.
        let outside = std::mem::replace(&mut self.in_module_body, true);
        if let ast::ModuleHeader::Template {
            generics, params, ..
        } = &module.header
        {
            // A template is parameterised by the generic arguments its `use` site supplies.
            // A configuration template reads nothing else that it does not declare, so an
            // unknown name there is a mistake. A package mixin is different: its body reads
            // the builder's names (`rustPlatform`, a lock witness), which the using package
            // supplies as callPackage arguments.
            let builds = module
                .body
                .iter()
                .any(|item| matches!(item, ast::ModuleItem::Build(_)));
            self.strict_names = !builds;
            for generic in generics {
                self.env.bind(generic.name.clone(), Type::Any);
            }
            for param in params {
                let ty = param.ty.as_ref().map(|ty| self.ty(ty));
                for (name, span) in pattern_names_at(&param.pattern) {
                    self.env.bind_parameter_at(
                        name,
                        ty.clone().unwrap_or(Type::Any),
                        &span,
                        crate::core::BindingKind::ModuleParameter,
                    );
                }
            }
        }
        // `emit port = …` inside `module() gallery` writes `gallery.port`: the
        // first segment names an option of this module, so it is relative unless the path is
        // written out or marked `@root`.
        self.self_path = match &module.header {
            ast::ModuleHeader::Placed { path, .. } => path.as_ref().map(render_path),
            ast::ModuleHeader::Template { name, .. } => Some(name.clone()),
        };
        let self_path = self.self_path.clone();
        let params: Vec<String> = match &module.header {
            ast::ModuleHeader::Placed { params, .. } => params
                .iter()
                .flat_map(|p| pattern_names(&p.pattern))
                .collect(),
            // The product of a template takes its generic arguments too: `Sys.foo` in the body
            // is a read of `Sys`, so leaving it out would print a free variable.
            ast::ModuleHeader::Template {
                generics, params, ..
            } => {
                let mut names: Vec<String> = generics.iter().map(|g| g.name.clone()).collect();
                for name in params.iter().flat_map(|p| pattern_names(&p.pattern)) {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                names
            }
        };
        // Options are declared before anything is elaborated: a `let` written above an
        // `options` block may read one of them, and a name should not depend on the order the
        // two blocks happen to be written in.
        self.predeclare_options(&module.body);
        let mut statements = Vec::new();
        let options_before = self.declared_options.len();
        self.body(&module.body, &mut statements);
        let options = self.declared_options.split_off(options_before);
        // `module Impl implements I { … }`: the interface names the members the module has to
        // provide, so a missing one is reported here rather than found by a caller.
        if let ast::ModuleHeader::Template { implements, .. } = &module.header {
            // The `type` members the module itself states, so a signature written in terms
            // of them is compared with what they stand for rather than with an opaque name.
            let mut module_types = std::collections::BTreeMap::new();
            for item in &module.body {
                if let ast::ModuleItem::TypeAlias(alias) = item
                    && alias.generics.is_empty()
                {
                    module_types.insert(alias.name.clone(), alias.ty.clone());
                }
            }
            for wanted in implements {
                let ast::TypeKind::Named { name, .. } = &wanted.kind else {
                    continue;
                };
                let Some(interface) = self.world.interface(name).cloned() else {
                    let message = format!("`{name}` is not an interface in scope");
                    self.error(Code::Name, wanted.span.clone(), message);
                    continue;
                };
                // An option's path carries the module's own place (`demo.run`); the member it
                // provides is what follows it.
                let place: Vec<String> = self_path
                    .as_deref()
                    .map(|path| path.split('.').map(str::to_string).collect())
                    .unwrap_or_default();
                let provided: Vec<(String, Type, Span)> = options
                    .iter()
                    .filter_map(|option| {
                        option
                            .path
                            .strip_prefix(place.as_slice())
                            .and_then(|rest| rest.first())
                            .or_else(|| option.path.first())
                            .map(|member| (member.clone(), option.ty.clone(), option.span.clone()))
                    })
                    .chain(statements.iter().filter_map(|statement| match statement {
                        Statement::Emit {
                            path, value, span, ..
                        } => path.first().map(|segment| match segment {
                            nxl_core::unit::Segment::Name(name) => {
                                (name.clone(), value.ty.clone(), span.clone())
                            }
                            nxl_core::unit::Segment::Dynamic(_) => {
                                (String::new(), Type::Any, span.clone())
                            }
                        }),
                        _ => None,
                    }))
                    .collect();
                for (operation, signature) in &interface.operations {
                    let members: Vec<&(String, Type, Span)> = provided
                        .iter()
                        .filter(|(member, _, _)| member == operation)
                        .collect();
                    if members.is_empty() {
                        self.error_rule(
                            Code::Structure,
                            "E0435",
                            module.span.clone(),
                            format!(
                                "`{name}` declares `{operation}`, and this module does not provide it"
                            ),
                        );
                        continue;
                    }
                    // The signature is checked where it can be read: an abstract member the
                    // module does not name leaves the expected shape unknown.
                    let Some(expected) = self.substituted_type(signature, &module_types) else {
                        continue;
                    };
                    for (_, found, span) in members {
                        if found.is_any() || found.is_error() {
                            continue;
                        }
                        if let Err(reason) = nxl_core::unify::unify(&expected, found) {
                            let message = format!(
                                "`{name}` declares `{operation}` as {expected}, and this module \
                                 provides it as {found} ({})",
                                describe(&reason)
                            );
                            self.error_rule(Code::Type, "E0419", span.clone(), message);
                        }
                    }
                }
            }
        }
        self.self_path = None;
        self.in_module_body = outside;
        self.env.pop();
        CoreModule {
            statements,
            options,
            self_path,
            params,
            span: module.span.clone(),
            head: module.head.clone(),
            template: matches!(module.header, ast::ModuleHeader::Template { .. }),
            effects: EffectRow::of([Effect::Config]),
        }
    }

    /// The names this body declares as options, relative to its own path. A write whose
    /// first name is one of these is meant for this module; any other spelling of a written
    /// path is the name a rename left behind.
    fn own_option_names(&self) -> Vec<String> {
        let place: Vec<&str> = self
            .self_path
            .as_deref()
            .map(|path| path.split('.').collect())
            .unwrap_or_default();
        let mut names: Vec<String> = Vec::new();
        for option in &self.declared_options {
            let relative = !place.is_empty()
                && option.path.len() >= place.len()
                && option
                    .path
                    .iter()
                    .zip(&place)
                    .all(|(written, name)| written == name);
            let rest = if relative {
                &option.path[place.len()..]
            } else {
                &option.path[..]
            };
            if let Some(first) = rest.first()
                && !names.iter().any(|name| name == first)
            {
                names.push(first.clone());
            }
        }
        names
    }

    /// A write whose first name is not one this module declares is how an option that was
    /// renamed goes on being written as a top-level path. A name one or two edits away from
    /// a declared one is reported; a name that is nothing like an option is the target
    /// language's namespace and is left alone.
    fn warn_unknown_emit_name(&mut self, path: &[nxl_core::unit::Segment], span: &Span) {
        use nxl_core::unit::Segment;
        let place: Vec<&str> = self
            .self_path
            .as_deref()
            .map(|place| place.split('.').collect())
            .unwrap_or_default();
        let relative = !place.is_empty()
            && path.len() > place.len()
            && path.iter().zip(&place).all(
                |(segment, name)| matches!(segment, Segment::Name(written) if written == name),
            );
        if !relative && path.len() != 1 {
            return;
        }
        let first = if relative { place.len() } else { 0 };
        let Some(Segment::Name(written)) = path.get(first) else {
            return;
        };
        let names = self.own_option_names();
        if names.iter().any(|name| name == written) {
            return;
        }
        let best = names
            .iter()
            .map(|name| (edit_distance(written, name), name))
            .filter(|(distance, name)| {
                written.len() >= 3 && name.len() >= 3 && *distance <= misspellings(&written)
            })
            .min_by_key(|(distance, _)| *distance);
        if let Some((_, suggestion)) = best {
            let message = format!(
                "`{written}` is not an option this module declares; did you mean `{suggestion}`? \
                 A name that is nothing like one of them is read as a top-level path."
            );
            self.warn_rule(Code::Name, "W101", span.clone(), message);
        }
    }

    /// An attribute path read as an expression: `Sys.gnomeExtensions."x"` is a selection
    /// chain, and `inner` is a name.
    pub(crate) fn expression_path(&mut self, path: &[ast::Segment]) -> Option<TypedExpr> {
        let mut segments = path.iter().filter_map(|segment| match segment {
            ast::Segment::Name(name) | ast::Segment::Quoted(name) => Some(name.clone()),
            ast::Segment::Dynamic(_) => None,
        });
        let first = segments.next()?;
        let mut expression = TypedExpr {
            ty: Type::Any,
            kind: ExprKind::Ambient(first),
            effects: EffectRow::empty(),
            span: Span::builtin(),
        };
        for name in segments {
            expression = TypedExpr {
                ty: Type::Any,
                kind: ExprKind::Field {
                    base: Box::new(expression),
                    name,
                    dynamic: None,
                },
                effects: EffectRow::empty(),
                span: Span::builtin(),
            };
        }
        Some(expression)
    }

    /// Walks one statement list, which is a frame of its own: the `let`s it declares are what
    /// a reassignment in it may replace.
    pub(crate) fn body(&mut self, items: &[ast::ModuleItem], out: &mut Vec<Statement>) {
        self.frames.push(Frame::new(self.env.depth()));
        self.body_in_frame(items, out);
        self.frames.pop();
    }

    /// Walks a statement list in the frame already open, which is what a branch of an `if` in
    /// statement position is: its reassignments act on the body that holds the `if`.
    pub(crate) fn body_in_frame(&mut self, items: &[ast::ModuleItem], out: &mut Vec<Statement>) {
        self.body_symbols.push(Default::default());
        self.prebind_lets(items);
        for item in items {
            self.one_body_item(item, out);
        }
        self.body_symbols.pop();
    }

    /// Binds every `let` a statement list declares before any of its values is read, and
    /// records the symbol each of them writes.
    ///
    /// A `let` is recursive and its names are visible everywhere in the body, including above
    /// their own definition, so they are all bound before any value is elaborated. The symbol
    /// each of them writes is decided here, once: a body that rebinds a name writes a second
    /// binding with a name of its own. The caller owns the `body_symbols` entry this fills.
    pub(crate) fn prebind_lets(&mut self, items: &[ast::ModuleItem]) {
        for item in items {
            if let ast::ModuleItem::Let(let_item) = item {
                // The placeholder is `Any`: a recursive use inside the value cannot be
                // checked until the value's own type is known, and a placeholder variable
                // would leak into operators as an unknown shape.
                let mut written = Vec::new();
                for (name, span) in pattern_names_at(&let_item.pattern) {
                    let symbol = self.env.bind_parameter_at(
                        name.clone(),
                        Type::Any,
                        &span,
                        crate::core::BindingKind::Let,
                    );
                    written.push((name, symbol));
                }
                if let Some(symbols) = self.body_symbols.last_mut() {
                    symbols.insert(let_item.span.start, written);
                }
            }
        }
    }

    pub(crate) fn one_body_item(&mut self, item: &ast::ModuleItem, out: &mut Vec<Statement>) {
        match item {
            // `mount` is expanded where it stands, in the lowering: by the time a statement
            // exists, it is an `imports` list.
            ast::ModuleItem::Mount(_) => {}
            ast::ModuleItem::Let(let_item) => self.let_statement(let_item, out),
            ast::ModuleItem::Assign(assign) => self.assign_statement(assign, out),
            ast::ModuleItem::Options(block) => self.options_block(block),
            ast::ModuleItem::Emit(emit) => self.emit_statement(emit, out),
            ast::ModuleItem::Assert(assert) => self.assert_statement(assert, out),
            ast::ModuleItem::Use(use_item) => self.use_item(use_item, out),
            ast::ModuleItem::Imports { modules, span } => {
                self.imports_statement(modules, span, out)
            }
            ast::ModuleItem::Build(build) => {
                // A build entry is a statement of a body that handles Build. A module body
                // does not, and dropping the entry in silence is how `deps` written in the
                // wrong body disappears from the product.
                // A mixin is written as a template and its body is a package's: `build`,
                // `deps` and `builder` are the entries it contributes. A placed module's body
                // is a configuration, and there they are a mistake.
                if !self.in_template && !self.handled.contains(nxl_core::Effect::Build) {
                    let (name, span) = build_entry_name(build);
                    let message = format!(
                        "`{name}` is a package entry, and this body handles Config, not Build: move it into a `package` or a mixin a package uses"
                    );
                    self.error(Code::Effect, span, message);
                    return;
                }
                out.push(Statement::Expr(self.build_item_expr(build)));
            }
            ast::ModuleItem::Expr(expr) => {
                // An `if` whose branches are statement lists is a conditional run of items
                // rather than a value, so a reassignment inside one is a reassignment of this
                // body and its two exits are joined here. An adapter operation is inlined
                // here, because this statement list is what its body writes into.
                let value = match &expr.kind {
                    ast::ExprKind::If(branch) if joins_frames(branch) => {
                        let (value, joins) = self.if_expr_joining(branch, true);
                        out.extend(joins);
                        value
                    }
                    _ => match self.inline_operation(expr, out) {
                        Some(value) => value,
                        None => self.infer(expr),
                    },
                };
                out.push(Statement::Expr(value));
            }
            ast::ModuleItem::TypeAlias(alias) => {
                let ty = self.ty(&alias.ty);
                self.env.bind(alias.name.clone(), ty);
                self.type_sources.insert(
                    alias.name.clone(),
                    AliasSource {
                        generics: alias.generics.iter().map(|g| g.name.clone()).collect(),
                        body: alias.ty.clone(),
                    },
                );
            }
            ast::ModuleItem::Import(_) | ast::ModuleItem::Error { .. } => {}
        }
    }
    /// `let` in a module body: the value is checked once, then each name the pattern binds is a
    /// statement reading its own path out of it.
    ///
    /// A `let` is recursive, as it is in the target language: `merge` calls itself through the
    /// name it binds. The name is bound to a variable first, then to the type the value turned out
    /// to have, and it is a lexical binding, so it wins over an option or a template substitution
    /// of the same name.
    fn let_statement(&mut self, let_item: &ast::LetItem, out: &mut Vec<Statement>) {
        let names = pattern_names(&let_item.pattern);
        // A `let` is recursive, as it is in the target language: `merge` calls itself
        // through the name it binds. The name is bound to a variable first, then to
        // the type the value turned out to have. It is a lexical binding, so it wins
        // over an option or a template substitution of the same name.
        // The value is read with this item's symbols in force, so a later binding of
        // the same name does not capture an earlier read.
        if let Some(written) = self
            .body_symbols
            .last()
            .and_then(|symbols| symbols.get(&let_item.span.start))
            .cloned()
        {
            for (source, symbol) in written {
                self.env.set_symbol(&source, symbol);
            }
        }
        let expected = let_item.ty.as_ref().map(|ty| self.ty(ty));
        // An adapter annotation declares compile-time operations, which are inlined at the
        // call sites; the record itself has no value in the product, so no binding is
        // written for it.
        let adapter = self.adapter_let(let_item);
        let previous = self.in_let_value;
        self.in_let_value = true;
        // A call on an adapter operation writes into this statement list, so it is inlined
        // here rather than read as a value the product would have to name. Its value is
        // what an annotation asks for, the same way a written value is.
        let mut value = match self.inline_operation(&let_item.value, out) {
            Some(value) => match expected.as_ref() {
                Some(expected) => self.coerce(value, expected, &let_item.value),
                None => value,
            },
            None => self.check(&let_item.value, expected.as_ref()),
        };
        self.in_let_value = previous;
        if let Some(ty) = adapter {
            for name in pattern_names(&let_item.pattern) {
                self.env.bind(name, ty.clone());
            }
            return;
        }
        // A package's fetch is named by its binding (`let source = fetchGitHub { … }`),
        // and the tree's hash is what the lock records under that name.
        if let Some(name) = names.first() {
            let witness = let_item.value.witness_id();
            self.fill_fetch_fields(
                witness.as_deref(),
                name,
                &mut value,
                &let_item.value,
                &let_item.span,
            );
        }
        // `let { combinators } = jail` binds the field, not the record: every name
        // the pattern binds reads its own path out of the value, and a plain name
        // keeps the value itself.
        let bindings = self.pattern_bindings(&let_item.pattern, &value.ty);
        // Generalize before any of the names is bound: a name's own type is not part of the
        // environment it is generalized against, or nothing would ever be quantified.
        let schemes: Vec<crate::env::Scheme> = bindings
            .iter()
            .map(|binding| self.generalize(&binding.ty))
            .collect();
        for (binding, scheme) in bindings.iter().zip(schemes) {
            // The value's type is what the placeholder becomes; the symbol stays the
            // one the pre-bind chose.
            self.env.bind(binding.name.clone(), binding.ty.clone());
            self.env.set_scheme(binding.name.clone(), scheme);
            // A name bound to a function that writes configuration is inlined where it is
            // called: the writes are the statements it was written for, and the function is
            // not one the product has a value for, so no binding is written either.
            let writer = binding.path.is_empty()
                && self.bind_writer(&binding.name, &binding.ty, &let_item.value);
            let written = self
                .body_symbols
                .last()
                .and_then(|symbols| symbols.get(&let_item.span.start))
                .and_then(|written| {
                    written
                        .iter()
                        .find(|(source, _)| *source == binding.name)
                        .map(|(_, symbol)| symbol.clone())
                })
                .unwrap_or_else(|| binding.name.clone());
            if writer {
                continue;
            }
            out.push(Statement::Let {
                names: vec![written.clone()],
                ty: binding.ty.clone(),
                value: with_default(projected(&value, &binding.path), binding.default.as_deref()),
                span: let_item.span.clone(),
            });
            // From here on the name is a local of this statement list, which is what a
            // reassignment below it replaces.
            let depth = self.env.depth();
            if let Some(frame) = self.frames.last_mut() {
                frame.declare(&binding.name, binding.ty.clone(), written, depth);
            }
        }
    }

    /// `x = value`: the local takes a new value.
    ///
    /// The right side is read in the version in force, so `x = x + 1` names the old `x`; the
    /// replacement is written under a name of its own, which is what the reads after it name.
    /// The target has to be a local this frame declared: a parameter, a `for` variable, or a
    /// `let` of an enclosing body is not something a value can be put into.
    fn assign_statement(&mut self, assign: &ast::AssignItem, out: &mut Vec<Statement>) {
        let name = assign.name.as_str();
        let Some(slot) = self
            .frames
            .last()
            .and_then(|frame| frame.slot(name))
            .cloned()
        else {
            let undeclared = self.unassignable(name, &assign.span);
            // The value is still read, so a mistake inside it is reported too.
            let value = self.infer(&assign.value);
            if undeclared {
                // Nothing declares the name, so the statement was meant as a declaration.
                // One diagnostic is enough: binding it anyway is what keeps the rest of the
                // body resolvable instead of answering every read with a name error.
                let written = self.env.bind_parameter_at(
                    name.to_string(),
                    value.ty.clone(),
                    &assign.span,
                    crate::core::BindingKind::Let,
                );
                let depth = self.env.depth();
                if let Some(frame) = self.frames.last_mut() {
                    frame.declare(name, value.ty.clone(), written.clone(), depth);
                }
                out.push(Statement::Let {
                    names: vec![written],
                    ty: value.ty.clone(),
                    value,
                    span: assign.span.clone(),
                });
            }
            return;
        };
        let value = match self.inline_operation(&assign.value, out) {
            Some(value) => self.coerce(value, &slot.ty, &assign.value),
            None => self.check(&assign.value, Some(&slot.ty)),
        };
        // The name is a read of the local for an editor's sake: the declaration it resolves to
        // is the `let` the assignment replaces, so a definition request on it answers there.
        if let Some((origin, kind)) = self.env.origin(name).cloned() {
            self.resolutions
                .push((assign.name_span.clone(), origin, kind));
        }
        let written = self.env.fresh_written(name);
        self.env.set_symbol(name, written.clone());
        if let Some(frame) = self.frames.last_mut() {
            frame.reassign(name, written.clone());
        }
        out.push(Statement::Bind {
            target: written,
            ty: slot.ty,
            value,
            span: assign.span.clone(),
        });
    }

    /// Why a name cannot be assigned, said as the fix the reader needs: declare it, move the
    /// declaration above the assignment, or write the `emit` the name was meant for.
    ///
    /// `true` when nothing bound the name at all, which is the case the caller recovers from
    /// by declaring it.
    fn unassignable(&mut self, name: &str, span: &Span) -> bool {
        let declares_below = self.body_symbols.last().is_some_and(|symbols| {
            symbols
                .values()
                .any(|written| written.iter().any(|(source, _)| source == name))
        });
        if declares_below {
            self.error_rule(
                Code::Name,
                "E0424",
                span.clone(),
                format!(
                    "`{name} = …` replaces the value of a local, and the `let {name}` that declares it comes below: move the declaration above the assignment"
                ),
            );
        } else if let Some(option) = self.own_option(name) {
            self.error_rule(
                Code::Name,
                "E0422",
                span.clone(),
                format!(
                    "`{option}` is an option of this body, not a local a value can be put into: `emit {option} = …` writes it"
                ),
            );
        } else if self.env.binds_a_let(name) {
            self.error_rule(
                Code::Name,
                "E0421",
                span.clone(),
                format!(
                    "`{name}` is declared by a body this one is nested in, and a value is only reassigned in the body that declares it: fold the value into an expression, or declare a `let {name}` here"
                ),
            );
        } else if self.env.lookup(name).is_some() {
            self.error_rule(
                Code::Name,
                "E0422",
                span.clone(),
                format!(
                    "`{name}` is not a local this body may reassign: a parameter, a `for` variable and a name the surroundings supply are read-only"
                ),
            );
        } else {
            // The name was meant to be declared, so the fix writes the `let` the statement
            // lacks: an empty span at the name is where the keyword goes.
            let insert = Span::new(span.file.clone(), span.start, span.start);
            self.diagnostics.push(
                Diagnostic::error(
                    Code::Name,
                    span.clone(),
                    format!(
                        "`{name} = …` replaces the value of a local, and no `let {name}` is in scope: write `let {name} = …` to declare one"
                    ),
                )
                .with_rule("E0424")
                .with_fix(insert, "let "),
            );
            return true;
        }
        false
    }

    /// Joins the versions the two exits of an `if` left.
    ///
    /// A local either branch replaced comes out of the `if` at a version of its own, written
    /// as the value the branch would have had: `x__3 = if cond then x__1 else x__2`. One such
    /// local is an `if` of its own; several are one record that each of them is read out of,
    /// so the condition and the branch bodies are written once. A `let` the branch itself
    /// declared is not a version of anything and is left out; the branch keeps its own copy
    /// of the definitions it needs, because the product has no scope that spans both ends.
    pub(crate) fn join_versions(
        &mut self,
        condition: &TypedExpr,
        pre: &Frame,
        then_frame: &Frame,
        else_frame: &Frame,
        then_branch: &TypedExpr,
        else_branch: Option<&TypedExpr>,
    ) -> Vec<Statement> {
        // The walk of the `else` side left its own bindings in the frame; the body continues
        // from where the `if` started, with the joins applied on top.
        if let Some(frame) = self.frames.last_mut() {
            *frame = pre.clone();
        }
        let mut joined: Vec<Joined> = Vec::new();
        for name in pre.names() {
            let Some(before) = pre.local(name) else {
                continue;
            };
            let then_written = then_frame
                .local(name)
                .map(|slot| slot.written.clone())
                .unwrap_or_else(|| before.written.clone());
            let else_written = else_frame
                .local(name)
                .map(|slot| slot.written.clone())
                .unwrap_or_else(|| before.written.clone());
            if then_written == before.written && else_written == before.written {
                continue;
            }
            let version = then_frame
                .local(name)
                .map_or(before.version, |slot| slot.version)
                .max(
                    else_frame
                        .local(name)
                        .map_or(before.version, |slot| slot.version),
                )
                + 1;
            joined.push(Joined {
                name: name.clone(),
                ty: before.ty.clone(),
                then_written,
                else_written,
                version,
            });
        }
        if joined.is_empty() {
            return Vec::new();
        }
        let then_definitions = definitions(then_branch);
        let else_definitions = else_branch.map(definitions).unwrap_or_default();
        let span = Span::builtin();
        let mut out = Vec::new();
        if joined.len() == 1 {
            let entry = &joined[0];
            let target = self.env.fresh_written(&entry.name);
            let value = TypedExpr {
                ty: entry.ty.clone(),
                kind: ExprKind::If {
                    condition: Box::new(condition.clone()),
                    then_branch: Box::new(ending(
                        &then_definitions,
                        &entry.ty,
                        &entry.then_written,
                    )),
                    else_branch: Some(Box::new(ending(
                        &else_definitions,
                        &entry.ty,
                        &entry.else_written,
                    ))),
                },
                effects: EffectRow::empty(),
                span: span.clone(),
            };
            self.env.set_symbol(&entry.name, target.clone());
            if let Some(frame) = self.frames.last_mut() {
                frame.set_version(&entry.name, target.clone(), entry.version);
            }
            out.push(Statement::Bind {
                target,
                ty: entry.ty.clone(),
                value,
                span,
            });
            return out;
        }
        // Several locals come out together: one record carries them, and each is read back
        // out of it. Nix evaluates an attribute on demand, so a joined local nothing reads
        // afterwards costs nothing.
        let phi = format!("__phi{}", self.next_join);
        self.next_join += 1;
        let mut row = nxl_core::Row::default();
        for entry in &joined {
            row.fields
                .insert(nxl_core::Label::new(entry.name.clone()), entry.ty.clone());
        }
        let ty = Type::Record(row);
        let value = TypedExpr {
            ty: ty.clone(),
            kind: ExprKind::If {
                condition: Box::new(condition.clone()),
                then_branch: Box::new(record_of(&then_definitions, &joined, &ty, true)),
                else_branch: Some(Box::new(record_of(&else_definitions, &joined, &ty, false))),
            },
            effects: EffectRow::empty(),
            span: span.clone(),
        };
        out.push(Statement::Bind {
            target: phi.clone(),
            ty: ty.clone(),
            value,
            span: span.clone(),
        });
        for entry in &joined {
            let target = self.env.fresh_written(&entry.name);
            let value = TypedExpr {
                ty: entry.ty.clone(),
                kind: ExprKind::Field {
                    base: Box::new(read_local(&phi, &ty)),
                    name: entry.name.clone(),
                    dynamic: None,
                },
                effects: EffectRow::empty(),
                span: span.clone(),
            };
            self.env.set_symbol(&entry.name, target.clone());
            if let Some(frame) = self.frames.last_mut() {
                frame.set_version(&entry.name, target.clone(), entry.version);
            }
            out.push(Statement::Bind {
                target,
                ty: entry.ty.clone(),
                value,
                span: span.clone(),
            });
        }
        out
    }

    /// The entries of an `options` block. `private options` says the options it declares stay out
    /// of the documented interface, so the flag is set for the walk and restored after it.
    fn options_block(&mut self, block: &ast::OptionsBlock) {
        let enclosing = self.options_private;
        self.options_private = block.private;
        for entry in &block.entries {
            self.option_entry(entry, &mut Vec::new());
        }
        self.options_private = enclosing;
    }

    /// One `emit`, in the four shapes it has: an operation on an adapter, a record spread over the
    /// module's own path, a poset entry, and a single write.
    fn emit_statement(&mut self, emit: &ast::EmitItem, out: &mut Vec<Statement>) {
        // `emit Host.unit(…)`: an operation on an adapter is inlined here, so the
        // writes its body performs join this module's unit. v1 evaluated the same
        // thing at compile time; the inline is the typed form of that.
        if self.inline_operation(&emit.target, out).is_some() {
            return;
        }
        // `emit { a = 1 b = 2 }` writes each field at the module's own path, which
        // is how a run of emissions is written without repeating `emit`. The keys
        // are read as the same paths `emit a.b = 1` would name, so a dynamic key is
        // out of scope here.
        // `emit { … }` writes its fields at the module's path; `emit path { … }`
        // names one target and writes the record there.
        let spread = match (&emit.op, &emit.target.kind) {
            (ast::EmitOp::Record, ast::ExprKind::Record(_)) => {
                emit.value.as_ref().and_then(|value| match &value.kind {
                    ast::ExprKind::Record(record) => Some(record),
                    _ => None,
                })
            }
            (ast::EmitOp::Set, ast::ExprKind::Record(record)) if emit.value.is_none() => {
                Some(record)
            }
            _ => None,
        };
        if let Some(record) = spread {
            for entry in &record.entries {
                let ast::RecordKey::Path(names) = &entry.key else {
                    continue;
                };
                let path: Vec<nxl_core::unit::Segment> = names
                    .iter()
                    .filter_map(|segment| match segment {
                        ast::Segment::Name(name) | ast::Segment::Quoted(name) => {
                            Some(nxl_core::unit::Segment::Name(name.clone()))
                        }
                        ast::Segment::Dynamic(_) => None,
                    })
                    .collect();
                if path.len() != names.len() {
                    self.error(
                        Code::Structure,
                        entry.span.clone(),
                        "an `emit { … }` block holds static names",
                    );
                    continue;
                }
                self.warn_unknown_emit_name(&path, &entry.span);
                let imports = is_module_list(&path);
                let value = match &entry.value {
                    ast::RecordValue::Expr(value) if imports => self.module_list_item(value),
                    ast::RecordValue::Expr(value) => self.check_emit_at(&path, value),
                    ast::RecordValue::Punned(name) if imports => {
                        self.module_list_item(&ast::Expr {
                            kind: ast::ExprKind::Name(name.clone()),
                            span: entry.span.clone(),
                        })
                    }
                    ast::RecordValue::Punned(name) => {
                        let value = ast::Expr {
                            kind: ast::ExprKind::Name(name.clone()),
                            span: entry.span.clone(),
                        };
                        self.check_emit_at(&path, &value)
                    }
                    ast::RecordValue::Type(_) => continue,
                };
                out.push(Statement::Emit {
                    path,
                    dynamic: Vec::new(),
                    value,
                    append: false,
                    order: None,
                    span: entry.span.clone(),
                });
            }
            return;
        }
        // `emit xs += { value = "b", id = "b", after = ["c"] }`: one entry of a list
        // whose order is a partial order over the ids, which are written literals
        // because the target language has no such construct.
        if let Some(poset) = &emit.poset {
            let (path, dynamic) = self.emit_path(&emit.target, emit.root);
            self.warn_unknown_emit_name(&path, &emit.span);
            let value = if is_module_list(&path) {
                self.module_list_item(&poset.value)
            } else {
                self.infer(&poset.value)
            };
            let literal = |expr: &ast::Expr| match &expr.kind {
                ast::ExprKind::Str(text) => Some(
                    text.raw
                        .trim_start_matches('"')
                        .trim_end_matches('"')
                        .to_string(),
                ),
                _ => None,
            };
            let ids = |exprs: &[ast::Expr]| -> Option<Vec<String>> {
                let mut ids = Vec::new();
                for expr in exprs {
                    // `after ["a", "b"]` names several; `after "a"` one.
                    match &expr.kind {
                        ast::ExprKind::List(items) => {
                            for item in items {
                                ids.push(literal(item)?);
                            }
                        }
                        _ => ids.push(literal(expr)?),
                    }
                }
                Some(ids)
            };
            let id = poset.id.as_ref().and_then(literal);
            let before = ids(&poset.before);
            let after = ids(&poset.after);
            let (Some(id), Some(before), Some(after)) = (id, before, after) else {
                self.error_rule(
                    Code::Structure,
                    "E0437",
                    poset.span.clone(),
                    "a poset entry's `id`, `before` and `after` are written strings: the compiler sorts them",
                );
                return;
            };
            out.push(Statement::Emit {
                path,
                dynamic,
                value,
                append: true,
                order: Some(Order { id, before, after }),
                span: emit.span.clone(),
            });
            return;
        }
        let (path, dynamic) = self.emit_path(&emit.target, emit.root);
        self.warn_unknown_emit_name(&path, &emit.span);
        let expected = self.expected_for(&path);
        let imports = is_module_list(&path);
        let value = match &emit.value {
            Some(value) if imports => self.module_list_item(value),
            Some(value) => match self.inline_operation(value, out) {
                Some(inlined) => match expected.as_ref() {
                    Some(expected) => self.coerce(inlined, expected, value),
                    None => inlined,
                },
                // `+=` appends to a list, which a group is not: it keeps the one-write
                // check against a declared option and writes a group path through.
                None if emit.op == ast::EmitOp::Append => self.check(value, expected.as_ref()),
                None => self.check_emit_at(&path, value),
            },
            None => self.call_target(&emit.target),
        };
        out.push(Statement::Emit {
            path,
            dynamic,
            value,
            append: emit.op == ast::EmitOp::Append,
            order: None,
            span: emit.span.clone(),
        });
    }

    /// `assert condition: "message"` is checked here and rendered by the lowering.
    fn assert_statement(&mut self, assert: &ast::AssertItem, out: &mut Vec<Statement>) {
        let condition = self.check(&assert.condition, Some(&Type::Bool));
        let message = assert
            .message
            .as_ref()
            .map(|message| self.check(message, Some(&Type::Str)));
        out.push(Statement::Assert {
            condition,
            message,
            span: assert.span.clone(),
        });
    }

    /// `imports` is a configuration attribute, so it is written where the rest of the configuration
    /// goes; dropping it would lose the imported modules.
    fn imports_statement(&mut self, modules: &[ast::Expr], span: &Span, out: &mut Vec<Statement>) {
        // `imports` is a configuration attribute, so it is written where the rest of
        // the configuration goes; dropping it would lose the imported modules.
        let mut items = Vec::new();
        for module in modules {
            // `imports [ … ]` is one list expression in the source, so its members
            // are the modules; a bare expression is one import.
            match &module.kind {
                ast::ExprKind::List(members) => {
                    for member in members {
                        items.push(self.module_list_item(member));
                    }
                }
                _ => items.push(self.module_list_item(module)),
            }
        }
        let value = TypedExpr {
            ty: Type::List(Box::new(Type::Any)),
            kind: ExprKind::List(items),
            effects: EffectRow::of([Effect::Config]),
            span: span.clone(),
        };
        out.push(Statement::Emit {
            path: vec![nxl_core::unit::Segment::Name("imports".into())],
            dynamic: Vec::new(),
            value,
            append: false,
            order: None,
            span: span.clone(),
        });
    }

    /// `use Mixin { … }` inside a package: the template's items are entries of the package,
    /// so a mixin can name the builder and add attributes.
    /// The template a `use` names: through the file it points at, or through the name it
    /// writes. A file that declares several modules is ambiguous.
    pub(crate) fn template_of(&mut self, use_item: &ast::UseItem) -> Option<String> {
        let Some(path) = &use_item.source else {
            return Some(render_path(&use_item.target));
        };
        let declared = self
            .world
            .used_paths
            .get(&path.raw)
            .cloned()
            .unwrap_or_default();
        match declared.as_slice() {
            [only] => Some(only.clone()),
            [] => {
                let message = format!("`{}` declares no module", path.raw);
                self.error_rule(Code::Name, "E113", use_item.span.clone(), message);
                None
            }
            several => {
                let message = format!(
                    "`{}` declares {} modules ({}); name one",
                    path.raw,
                    several.len(),
                    several.join(", ")
                );
                self.error_rule(Code::Name, "E114", use_item.span.clone(), message);
                None
            }
        }
    }

    /// `use Shape<Sys> { field = value }`: brings a template's body into this body.
    ///
    /// The template's options become options of this module (under its own path), the record
    /// supplies them, and the body is elaborated where the `use` sits. A template whose
    /// effects this body does not handle is refused, which is how a package-only mixin is
    /// kept out of a configuration module.
    pub(crate) fn use_item(&mut self, use_item: &ast::UseItem, out: &mut Vec<Statement>) {
        let Some(name) = self.template_of(use_item) else {
            return;
        };
        let Some(template) = self.world.template(&name).cloned() else {
            let message = format!("`{name}` is not a module in scope");
            self.error_rule(Code::Name, "E113", use_item.span.clone(), message);
            return;
        };
        if self.instantiating.iter().any(|seen| *seen == name) {
            let message = format!("`{name}` uses itself");
            self.error_rule(Code::Structure, "E112", use_item.span.clone(), message);
            return;
        }
        let effects = crate::resolve::template_effects(&template);
        let unhandled: Vec<&str> = effects
            .effects()
            .iter()
            .filter(|effect| !self.handled.contains(**effect))
            .map(|effect| effect.as_str())
            .collect();
        if !unhandled.is_empty() {
            let message = format!(
                "`{name}` needs {}, which this body does not handle",
                unhandled.join(", ")
            );
            self.error(Code::Effect, use_item.span.clone(), message);
            return;
        }

        // A template that declares options is a configuration unit: the record fills a closed
        // row, so an unknown key is a mistake and so is leaving out a required option. A
        // template that declares none is a build recipe parameterised by its record, and
        // every field it is given is a binding.
        let declared = crate::resolve::template_options(&template);
        let parameterised = declared.fields.is_empty();
        let mut provided: Vec<(String, TypedExpr)> = Vec::new();
        if let Some(arguments) = &use_item.arguments {
            for entry in &arguments.entries {
                let ast::RecordKey::Path(path) = &entry.key else {
                    continue;
                };
                let key = render_path(path);
                let value = match &entry.value {
                    ast::RecordValue::Expr(value) => self.infer(value),
                    ast::RecordValue::Punned(name) => self.name(name, &entry.span),
                    ast::RecordValue::Type(_) => continue,
                };
                match declared.get(&nxl_core::Label::new(key.clone())) {
                    Some(expected) => {
                        let expected = expected.clone();
                        let value = match &entry.value {
                            ast::RecordValue::Expr(expr) => self.coerce(value, &expected, expr),
                            _ => value,
                        };
                        provided.push((key, value));
                    }
                    None if parameterised => provided.push((key, value)),
                    None => {
                        let message = format!("`{name}` has no option `{key}`");
                        self.error_rule(Code::Name, "E114", entry.span.clone(), message);
                    }
                }
            }
        }
        for (path, declared_ty) in declared.fields.iter() {
            let supplied = provided.iter().any(|(key, _)| key == &path.0);
            // An optional option is satisfied by its absence; only a value with no default
            // and no `?` has to be written at the use site.
            let optional = matches!(declared_ty, Type::Optional(_));
            if !supplied
                && !optional
                && template
                    .find_option(&path.0)
                    .is_some_and(|field| field.default.is_none())
            {
                let message = format!("`{name}` needs a value for `{}`", path.0);
                self.error_rule(Code::Structure, "E115", use_item.span.clone(), message);
            }
        }

        self.instantiating.push(name.clone());
        self.env.push();
        // The template's generics: `use Shape<Build>` binds `Sys` to what the use site names.
        if let ast::ModuleHeader::Template { generics, .. } = &template.decl.header {
            for (index, generic) in generics.iter().enumerate() {
                // A generic argument is a *value*: a package set, or an adapter record. The
                // corpus writes it as a name, so a name is resolved as one and an unknown
                // name stays gradual.
                let ty = match use_item.generics.get(index) {
                    Some(ast::Type {
                        kind: ast::TypeKind::Named { name, arguments },
                        ..
                    }) if arguments.is_empty() => {
                        self.bind_adapter(&generic.name, name);
                        self.env.lookup(name).cloned().unwrap_or(Type::Any)
                    }
                    Some(_) => Type::Any,
                    None => Type::Any,
                };
                self.env.bind(generic.name.clone(), ty);
            }
        }
        // Its options are this module's options, with the supplied values winning over the
        // declarations.
        let options = crate::resolve::template_options(&template);
        let prefix = self.self_path.clone().unwrap_or_default();
        for (path, declared_ty) in &options.fields {
            let full = if prefix.is_empty() {
                path.0.clone()
            } else {
                format!("{prefix}.{}", path.0)
            };
            let supplied = provided
                .iter()
                .find(|(key, _)| key == &path.0)
                .map(|(_, value)| value.ty.clone());
            let ty = match supplied {
                Some(value) => nxl_core::join_types(declared_ty, &value),
                None => declared_ty.clone(),
            };
            self.env.declare_option(&full, ty.clone());
            self.env.bind(path.0.clone(), ty);
        }
        if parameterised {
            // A template that declares no options is a build recipe, and the record it is
            // given binds its free names.
            for (name, value) in &provided {
                self.env.bind(name.clone(), value.ty.clone());
            }
        } else {
            // A template that declares options is a configuration unit: the values the use
            // site supplies are written to those options, which is how a host's module list
            // gets from the file that names it to the option other code reads.
            for (key, value) in &provided {
                // The template's options sit at this module's own path, so the write goes
                // there too: `use HostTemplate { users = [ … ] }` sets `hosts.<name>.users`.
                let mut path: Vec<nxl_core::unit::Segment> = self
                    .self_path
                    .iter()
                    .flat_map(|part| part.split('.'))
                    .map(|segment| nxl_core::unit::Segment::Name(segment.to_string()))
                    .collect();
                path.extend(
                    key.split('.')
                        .map(|segment| nxl_core::unit::Segment::Name(segment.to_string())),
                );
                out.push(Statement::Emit {
                    path,
                    dynamic: Vec::new(),
                    value: value.clone(),
                    append: false,
                    order: None,
                    span: use_item.span.clone(),
                });
            }
        }
        // The body runs in the current path, as if it were written here.
        self.body(&template.decl.body, out);
        self.env.pop();
        self.instantiating.pop();
    }

    /// The path an `emit` writes, with `@root` telling it not to hang the target under the
    /// module's own place.
    pub(crate) fn emit_path(
        &mut self,
        target: &ast::Expr,
        root: bool,
    ) -> (Vec<nxl_core::unit::Segment>, Vec<(String, TypedExpr)>) {
        let mut names = Vec::new();
        let mut dynamic = Vec::new();
        if !self.flatten_path(target, &mut names, &mut dynamic) {
            // The target is a call, such as `emit Host.unit(…)`, which the caller handles.
            let _ = self.infer(target);
            return (Vec::new(), Vec::new());
        }
        // A path whose first segment names an option of this module is relative to it,
        // however long it is: `emit extraConfig.outbounds = …` writes this module's option,
        // while `emit networking.hostName = …` is a path in the tree. `@root` says so
        // outright, so the target never hangs under the module.
        if let (false, Some(prefix), Some(nxl_core::unit::Segment::Name(first))) =
            (root, self.self_path.clone(), names.first())
        {
            let declared = format!("{prefix}.{first}");
            let relative = self
                .env
                .is_option(&declared.split('.').map(str::to_string).collect::<Vec<_>>())
                || self.env.option_prefix(&format!(
                    "{prefix}.{}",
                    names
                        .iter()
                        .map(|segment| match segment {
                            nxl_core::unit::Segment::Name(name) => name.clone(),
                            nxl_core::unit::Segment::Dynamic(_) => String::new(),
                        })
                        .collect::<Vec<_>>()
                        .join(".")
                ));
            if relative {
                let mut path: Vec<nxl_core::unit::Segment> = prefix
                    .split('.')
                    .map(|segment| nxl_core::unit::Segment::Name(segment.to_string()))
                    .collect();
                path.extend(names);
                return (path, dynamic);
            }
        }
        (names, dynamic)
    }

    /// Reads `a.b.${c}` into segments. Returns false when the expression is not a path, which
    /// is the case for `emit Host.unit(…)`.
    pub(crate) fn flatten_path(
        &mut self,
        expr: &ast::Expr,
        out: &mut Vec<nxl_core::unit::Segment>,
        dynamic: &mut Vec<(String, TypedExpr)>,
    ) -> bool {
        match &expr.kind {
            ast::ExprKind::Name(name) => {
                out.push(nxl_core::unit::Segment::Name(name.clone()));
                true
            }
            ast::ExprKind::Field { base, segment } => {
                if !self.flatten_path(base, out, dynamic) {
                    return false;
                }
                match segment {
                    // A quoted segment with an interpolation is a key computed from values:
                    // the segment carries the expression, and the path keeps a label for it.
                    ast::Segment::Quoted(name) if name.contains("${") => {
                        let raw = format!("\"{name}\"");
                        let (parts, _) = self.string(&raw, &expr.span, None);
                        let label = render_string(&parts);
                        dynamic.push((
                            label.clone(),
                            TypedExpr {
                                ty: Type::Dynamic(Box::new(Type::Str)),
                                kind: ExprKind::Str(parts),
                                effects: EffectRow::empty(),
                                span: expr.span.clone(),
                            },
                        ));
                        out.push(nxl_core::unit::Segment::Dynamic(label));
                    }
                    ast::Segment::Name(name) | ast::Segment::Quoted(name) => {
                        out.push(nxl_core::unit::Segment::Name(name.clone()));
                    }
                    ast::Segment::Dynamic(value) => {
                        // The label is what tells one computed key from another, so it is
                        // read from the expression rather than from where it is written: two
                        // writes under the same key then name the same cell.
                        let typed = self.infer(value);
                        let label = label_of(&typed);
                        dynamic.push((label.clone(), typed));
                        out.push(nxl_core::unit::Segment::Dynamic(label));
                    }
                }
                true
            }
            _ => false,
        }
    }
}

/// How many edits turn one name into the other, counting insertions, deletions and
/// substitutions. Both strings are short (an option name), so the table is two rows.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, left) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, right) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(left != right);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// How many edits a name of this length may be off by before it is no longer a misspelling
/// of a declared option. Names of three characters allow one; longer ones allow two, which
/// covers a swapped pair (`prot` for `port`) as well as a dropped letter.
fn misspellings(name: &str) -> usize {
    if name.chars().count() <= 3 { 1 } else { 2 }
}
