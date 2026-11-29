//! The owned syntax tree the later passes read.
//!
//! Lowering produces this from the CST. It carries no trivia and no parentheses, so an
//! elaborator never has to skip a comment or unwrap a group. Spans are byte offsets into
//! the file the item came from; the file identity travels with the parse, not with every
//! node, because a node is always read in the context of the file it belongs to.

use nxl_diagnostics::Span;

mod expr;
mod item;
mod pattern;
mod ty;

pub use expr::*;
pub use item::*;
pub use pattern::*;
pub use ty::*;

pub type Text = String;

/// One name in an attribute path: `port`, `"org/gnome"`, or `${name}`.
#[derive(Debug, Clone, PartialEq)]
pub enum Segment {
    Name(Text),
    Quoted(Text),
    Dynamic(Box<Expr>),
}

pub type AttrPath = Vec<Segment>;

#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    pub name: Text,
    pub args: Vec<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Docs {
    /// The text of each `///` line, with the marker and one leading space removed.
    pub lines: Vec<Text>,
}

impl Docs {
    /// One line of `///`, with the marker and one leading space removed.
    pub fn push(&mut self, line: Text) {
        self.lines.push(line);
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

// ---------------------------------------------------------------- files and items

#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub items: Vec<Item>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: ItemKind,
    pub docs: Docs,
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    Import(ImportItem),
    Interface(InterfaceDecl),
    Module(ModuleDecl),
    Package(PackageDecl),
    /// `flake { description = …; inputs = { … }; outputs = <expr> }`
    Flake(FlakeDecl),
    /// `inputs { shared nixpkgs = flake("github:…") }`
    Inputs(InputsDecl),
    /// `export packages from ./packages/** { env = MainEnv }`
    Export(ExportDecl),
    TypeAlias(TypeAlias),
    Let(LetItem),
    /// A file that is one value.
    Expr(Expr),
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportItem {
    /// The written path, as in `import "./x.nxl" as X`.
    pub source: Text,
    pub alias: Option<Text>,
    pub span: Span,
}

// ---------------------------------------------------------------- inspection

/// The spans of the nodes lowering could not build. A file whose parse reported no error
/// must produce none, which is the invariant lowering promises.
pub fn error_spans(file: &File) -> Vec<nxl_diagnostics::Span> {
    let mut spans = Vec::new();
    for item in &file.items {
        item_kind(&item.kind, item.span.clone(), &mut spans);
    }
    spans
}

pub fn error_count(file: &File) -> usize {
    error_spans(file).len()
}

fn item_kind(item: &ItemKind, span: nxl_diagnostics::Span, spans: &mut Vec<nxl_diagnostics::Span>) {
    match item {
        ItemKind::Error => spans.push(span),
        ItemKind::Import(_) | ItemKind::Interface(_) => {}
        ItemKind::Module(module) => body(&module.body, spans),
        ItemKind::Package(package) => body(&package.body, spans),
        ItemKind::Flake(flake) => {
            if let Some(outputs) = &flake.outputs {
                expr(outputs, spans);
            }
            if let Some(inputs) = &flake.inputs {
                inputs_kind(inputs, spans);
            }
            for export in &flake.exports {
                export_kind(export, spans);
            }
            for binding in &flake.bindings {
                expr(&binding.value, spans);
            }
        }
        ItemKind::Inputs(inputs) => inputs_kind(inputs, spans),
        ItemKind::Export(export) => export_kind(export, spans),
        ItemKind::TypeAlias(alias) => ty(&alias.ty, spans),
        ItemKind::Let(item) => {
            pattern(&item.pattern, spans);
            if let Some(declared) = &item.ty {
                ty(declared, spans);
            }
            expr(&item.value, spans);
        }
        ItemKind::Expr(value) => expr(value, spans),
    }
}

/// The expressions one `inputs { … }` entry names, so a span inside them is reported.
fn inputs_kind(inputs: &InputsDecl, spans: &mut Vec<nxl_diagnostics::Span>) {
    for entry in &inputs.entries {
        expr(&entry.source, spans);
        if let Some(extra) = &entry.extra {
            for field in &extra.entries {
                record_value(&field.value, spans);
            }
        }
    }
}

/// The expressions one export names, so a span inside them is still reported.
fn export_kind(export: &ExportDecl, spans: &mut Vec<nxl_diagnostics::Span>) {
    match &export.target {
        ExportTarget::Packages { from, options } => {
            expr(from, spans);
            for option in options {
                if let Some(value) = &option.value {
                    expr(value, spans);
                }
                if let Some(record) = &option.record {
                    for field in &record.entries {
                        record_value(&field.value, spans);
                    }
                }
            }
        }
        ExportTarget::Configs { entries, .. } => {
            for entry in entries {
                for item in &entry.items {
                    if let Some(value) = &item.value {
                        expr(value, spans);
                    }
                    if let Some(record) = &item.record {
                        for field in &record.entries {
                            record_value(&field.value, spans);
                        }
                    }
                }
            }
        }
        ExportTarget::Named { value, .. } => expr(value, spans),
    }
}

fn body(items: &[ModuleItem], spans: &mut Vec<nxl_diagnostics::Span>) {
    for item in items {
        match item {
            ModuleItem::Let(item) => {
                pattern(&item.pattern, spans);
                expr(&item.value, spans);
            }
            ModuleItem::Assign(item) => expr(&item.value, spans),
            ModuleItem::Options(block) => options(&block.entries, spans),
            ModuleItem::Mount(item) => spans.push(item.span.clone()),
            ModuleItem::Imports { modules, .. } => {
                for module in modules {
                    expr(module, spans);
                }
            }
            ModuleItem::Emit(emit) => {
                expr(&emit.target, spans);
                if let Some(value) = &emit.value {
                    expr(value, spans);
                }
            }
            ModuleItem::Use(use_item) => {
                for part in &use_item.target {
                    segment(part, spans);
                }
                if let Some(arguments) = &use_item.arguments {
                    for entry in &arguments.entries {
                        record_value(&entry.value, spans);
                    }
                }
            }
            ModuleItem::Assert(assert) => {
                expr(&assert.condition, spans);
                if let Some(message) = &assert.message {
                    expr(message, spans);
                }
            }
            ModuleItem::Build(build) => build_item(build, spans),
            ModuleItem::Import(_) | ModuleItem::TypeAlias(_) => {}
            ModuleItem::Expr(value) => expr(value, spans),
            ModuleItem::Error { span } => spans.push(span.clone()),
        }
    }
}

fn options(entries: &[OptionEntry], spans: &mut Vec<nxl_diagnostics::Span>) {
    for entry in entries {
        match entry {
            OptionEntry::Field(field) => {
                ty(&field.ty, spans);
                if let Some(default) = &field.default {
                    expr(default, spans);
                }
                for clause in &field.asserts {
                    expr(&clause.condition, spans);
                }
            }
            OptionEntry::Group { entries, .. } => options(entries, spans),
        }
    }
}

fn build_item(build: &BuildItem, spans: &mut Vec<nxl_diagnostics::Span>) {
    match build {
        BuildItem::Section { entries, .. } => {
            for entry in entries {
                expr(&entry.value, spans);
            }
        }
        BuildItem::Builder(value) => expr(value, spans),
        BuildItem::Phase { body: block, .. } => {
            body(&block.items, spans);
            if let Some(tail) = &block.tail {
                expr(tail, spans);
            }
        }
        BuildItem::Run(value) | BuildItem::Main(value) => expr(value, spans),
        BuildItem::From {
            body: block, value, ..
        } => {
            if let Some(block) = block {
                body(&block.items, spans);
            }
            if let Some(value) = value {
                expr(value, spans);
            }
        }
        BuildItem::Order { target, .. } => expr(target, spans),
    }
}

fn record_value(value: &RecordValue, spans: &mut Vec<nxl_diagnostics::Span>) {
    match value {
        RecordValue::Expr(value) => expr(value, spans),
        RecordValue::Type(declared) => ty(declared, spans),
        RecordValue::Punned(_) => {}
    }
}

fn ty(declared: &Type, spans: &mut Vec<nxl_diagnostics::Span>) {
    match &declared.kind {
        // A literal type and a union hold no expression of their own.
        TypeKind::Literal(_) => {}
        TypeKind::Union(parts) => {
            for part in parts {
                ty(part, spans);
            }
        }
        TypeKind::Error => spans.push(declared.span.clone()),
        TypeKind::Optional(inner)
        | TypeKind::List(inner)
        | TypeKind::Static(inner)
        | TypeKind::Secret(inner) => ty(inner, spans),
        TypeKind::Named { arguments, .. } => {
            for argument in arguments {
                match argument {
                    TypeArgument::Type(inner) => ty(inner, spans),
                    TypeArgument::Value(value) => expr(value, spans),
                }
            }
        }
        TypeKind::Record { fields, .. } => {
            for field in fields {
                if let RecordTypeField::Field {
                    ty: inner, default, ..
                } = field
                {
                    ty(inner, spans);
                    if let Some(default) = default {
                        expr(default, spans);
                    }
                }
            }
        }
        TypeKind::Variant(members) => {
            for member in members {
                if let Some(payload) = &member.payload {
                    ty(payload, spans);
                }
            }
        }
        TypeKind::Arrow { params, result, .. } => {
            for (_, param) in params {
                ty(param, spans);
            }
            ty(result, spans);
        }
        TypeKind::Refined { base, refinement } => {
            ty(base, spans);
            expr(refinement, spans);
        }
        TypeKind::Dynamic => {}
    }
}

fn pattern(matched: &Pattern, spans: &mut Vec<nxl_diagnostics::Span>) {
    match matched {
        Pattern::Error { span } => spans.push(span.clone()),
        Pattern::Record { fields, .. } | Pattern::List { fields, .. } => {
            for field in fields {
                if let Some(sub) = &field.sub {
                    pattern(sub, spans);
                }
                if let Some(default) = &field.default {
                    expr(default, spans);
                }
            }
        }
        Pattern::Applied { payload, .. } => pattern(payload, spans),
        Pattern::Ident { .. } => {}
    }
}

fn segment(segment: &Segment, spans: &mut Vec<nxl_diagnostics::Span>) {
    if let Segment::Dynamic(value) = segment {
        expr(value, spans);
    }
}

fn expr(value: &Expr, spans: &mut Vec<nxl_diagnostics::Span>) {
    match &value.kind {
        ExprKind::Error => spans.push(value.span.clone()),
        ExprKind::Env(env) => {
            for item in &env.items {
                if let Some(value) = &item.value {
                    expr(value, spans);
                }
                if let Some(record) = &item.record {
                    for field in &record.entries {
                        record_value(&field.value, spans);
                    }
                }
            }
        }
        ExprKind::Host(host) => {
            for item in &host.items {
                if let Some(value) = &item.value {
                    expr(value, spans);
                }
                if let Some(record) = &item.record {
                    for field in &record.entries {
                        record_value(&field.value, spans);
                    }
                }
            }
        }
        ExprKind::Package(package) => body(&package.body, spans),
        ExprKind::Record(record) => {
            for entry in &record.entries {
                record_value(&entry.value, spans);
            }
        }
        ExprKind::List(items) => {
            for item in items {
                expr(item, spans);
            }
        }
        ExprKind::Lambda(lambda) => {
            for param in &lambda.params {
                pattern(&param.pattern, spans);
                if let Some(declared) = &param.ty {
                    ty(declared, spans);
                }
            }
            expr(&lambda.body, spans);
        }
        ExprKind::Match(matched) => {
            expr(&matched.scrutinee, spans);
            for arm in &matched.arms {
                pattern(&arm.pattern, spans);
                expr(&arm.body, spans);
            }
        }
        ExprKind::If(branch) => {
            expr(&branch.condition, spans);
            expr(&branch.then_branch, spans);
            if let Some(otherwise) = &branch.else_branch {
                expr(otherwise, spans);
            }
        }
        ExprKind::For(loop_expr) => {
            pattern(&loop_expr.pattern, spans);
            expr(&loop_expr.iterable, spans);
            expr(&loop_expr.body, spans);
        }
        ExprKind::Block(block) => {
            body(&block.items, spans);
            if let Some(tail) = &block.tail {
                expr(tail, spans);
            }
        }
        ExprKind::Quote(inner) => expr(inner, spans),
        ExprKind::Using { scope, body: inner } => {
            expr(scope, spans);
            expr(inner, spans);
        }
        ExprKind::Pipe { head, steps } => {
            expr(head, spans);
            for step in steps {
                expr(step, spans);
            }
        }
        ExprKind::Field {
            base,
            segment: field,
        } => {
            expr(base, spans);
            segment(field, spans);
        }
        ExprKind::Batch { base, fields } => {
            expr(base, spans);
            for field in fields {
                segment(field, spans);
            }
        }
        ExprKind::Index { base, index } => {
            expr(base, spans);
            expr(index, spans);
        }
        ExprKind::Call { callee, arguments } => {
            expr(callee, spans);
            for argument in arguments {
                expr(argument, spans);
            }
        }
        ExprKind::HasAttr { base, path } => {
            expr(base, spans);
            for part in path {
                segment(part, spans);
            }
        }
        ExprKind::Binary { left, right, .. } => {
            expr(left, spans);
            expr(right, spans);
        }
        ExprKind::Unary { operand, .. } => expr(operand, spans),
        ExprKind::Ascribe {
            value: inner,
            ty: declared,
        } => {
            expr(inner, spans);
            ty(declared, spans);
        }
        ExprKind::Attributed { value: inner, .. } => expr(inner, spans),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Str(_)
        | ExprKind::Path(_)
        | ExprKind::Name(_) => {}
    }
}
