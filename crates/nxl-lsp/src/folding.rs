//! Where an editor can fold: the items a file holds, the items a body holds, and the strings
//! that run over several lines.
//!
//! A range is only worth offering when it covers more than one line; a one-line block folded
//! away hides what the reader was looking at.

use lsp_types::{FoldingRange, FoldingRangeKind};
use nxl_syntax::ast;

use crate::convert::View;

pub fn of(file: &ast::File, text: &str, view: &View) -> Vec<FoldingRange> {
    let mut ranges = Vec::new();
    for item in &file.items {
        push(&item.span, None, view, &mut ranges);
        let body = match &item.kind {
            ast::ItemKind::Module(module) => Some(&module.body),
            ast::ItemKind::Package(package) => Some(&package.body),
            _ => None,
        };
        if let Some(body) = body {
            body_regions(body, view, &mut ranges);
        }
        // A file that is one value binds its names in the block the lambda ends with.
        if let ast::ItemKind::Expr(expr) = &item.kind {
            value_regions(expr, view, &mut ranges);
        }
        // A flake declaration is a body of its own: its inputs, its `let`s, its exports and
        // the constructor calls inside them are all regions a reader folds.
        if let ast::ItemKind::Flake(flake) = &item.kind {
            flake_regions(flake, view, &mut ranges);
        }
    }
    // A raw string or a triple-quoted one is a region of its own, which is how a shell script
    // inside a module stays out of the way.
    for token in nxl_syntax::lex(text).tokens {
        if token.kind == nxl_syntax::SyntaxKind::STRING {
            let span = nxl_diagnostics::Span::new(
                std::sync::Arc::new(view.path().to_path_buf()),
                token.start,
                token.end,
            );
            push(&span, Some(FoldingRangeKind::Region), view, &mut ranges);
        }
    }
    // A `let` whose value is a multi-line string covers the same lines as the string; one
    // range is enough.
    ranges.sort_by_key(|range| (range.start_line, range.end_line));
    ranges.dedup_by_key(|range| (range.start_line, range.end_line));
    ranges
}

/// The bodies a value holds: a block's items, a configuration's option list, a loop and the
/// arm of a match. A `host(…) { … }` body is a common shape, and it was the part an editor
/// could not fold.
fn value_regions(expr: &ast::Expr, view: &View, ranges: &mut Vec<FoldingRange>) {
    match &expr.kind {
        ast::ExprKind::Lambda(lambda) => value_regions(&lambda.body, view, ranges),
        ast::ExprKind::Block(block) => block_regions(block, view, ranges),
        ast::ExprKind::Host(host) => {
            push(&host.span, None, view, ranges);
            if let Some(system) = host.system.as_deref() {
                value_regions(system, view, ranges);
            }
            export_regions(&host.items, view, ranges);
        }
        ast::ExprKind::Env(env) => {
            push(&env.span, None, view, ranges);
            export_regions(&env.items, view, ranges);
        }
        // `package { … }` is a body of items, the way a module's is.
        ast::ExprKind::Package(package) => {
            push(&package.span, None, view, ranges);
            body_regions(&package.body, view, ranges);
        }
        ast::ExprKind::For(loop_) => {
            push(&expr.span, None, view, ranges);
            value_regions(&loop_.iterable, view, ranges);
            value_regions(&loop_.body, view, ranges);
        }
        ast::ExprKind::If(if_) => {
            push(&expr.span, None, view, ranges);
            value_regions(&if_.condition, view, ranges);
            value_regions(&if_.then_branch, view, ranges);
            if let Some(other) = &if_.else_branch {
                value_regions(other, view, ranges);
            }
        }
        ast::ExprKind::Match(match_) => {
            value_regions(&match_.scrutinee, view, ranges);
            for arm in &match_.arms {
                push(&arm.span, None, view, ranges);
                value_regions(&arm.body, view, ranges);
            }
        }
        // `pipe value { … }`: the block of steps is the region a reader folds, and each step
        // is an expression that may hold a region of its own.
        ast::ExprKind::Pipe { head, steps } => {
            push(&expr.span, None, view, ranges);
            value_regions(head, view, ranges);
            for step in steps {
                value_regions(step, view, ranges);
            }
        }
        // A record and a list are a region of their own once they run over several lines.
        ast::ExprKind::Record(record) => {
            push(&record.span, None, view, ranges);
            for child in children(expr) {
                value_regions(child, view, ranges);
            }
        }
        ast::ExprKind::List(_) => {
            push(&expr.span, None, view, ranges);
            for child in children(expr) {
                value_regions(child, view, ranges);
            }
        }
        _ => {
            for child in children(expr) {
                value_regions(child, view, ranges);
            }
        }
    }
}

/// What a `flake { … }` block holds: the inputs, the bindings, each export and the value it
/// names, and the declaration's own `description`, `systems` and `outputs`.
fn flake_regions(flake: &ast::FlakeDecl, view: &View, ranges: &mut Vec<FoldingRange>) {
    if let Some(inputs) = &flake.inputs {
        push(&inputs.span, None, view, ranges);
        for entry in &inputs.entries {
            push(&entry.span, None, view, ranges);
            if let Some(extra) = &entry.extra {
                push(&extra.span, None, view, ranges);
            }
        }
    }
    for binding in &flake.bindings {
        push(&binding.span, None, view, ranges);
        value_regions(&binding.value, view, ranges);
    }
    for export in &flake.exports {
        push(&export.span, None, view, ranges);
        export_target_regions(&export.target, view, ranges);
    }
    value_regions_opt(&flake.description, view, ranges);
    value_regions_opt(&flake.systems, view, ranges);
    value_regions_opt(&flake.outputs, view, ranges);
}

/// The value one export names: a package source, a record of entries, or the configuration
/// a constructor call builds. Each entry's value is walked, so a `host(…) { … }` body and the
/// options it writes are regions like any other.
fn export_target_regions(target: &ast::ExportTarget, view: &View, ranges: &mut Vec<FoldingRange>) {
    match target {
        ast::ExportTarget::Packages { from, options } => {
            value_regions(from, view, ranges);
            export_regions(options, view, ranges);
        }
        ast::ExportTarget::Configs { entries, .. } => {
            for entry in entries {
                push(&entry.span, None, view, ranges);
                value_regions_opt(&entry.value, view, ranges);
                export_regions(&entry.items, view, ranges);
            }
        }
        ast::ExportTarget::Named { value, .. } => value_regions(value, view, ranges),
    }
}

/// The options of a configuration or an export: each is a piece of the body, and one that
/// carries a record or a user's body has a region of its own inside it.
fn export_regions(options: &[ast::ExportOption], view: &View, ranges: &mut Vec<FoldingRange>) {
    for option in options {
        push(&option.span, None, view, ranges);
        if let Some(record) = &option.record {
            push(&record.span, None, view, ranges);
        }
        if let Some(options) = &option.options {
            push(&options.span, None, view, ranges);
        }
        value_regions_opt(&option.value, view, ranges);
        value_regions_opt(&option.condition, view, ranges);
        for (_, body) in &option.users {
            export_regions(body, view, ranges);
        }
        export_regions(&option.branch, view, ranges);
    }
}

fn value_regions_opt(value: &Option<ast::Expr>, view: &View, ranges: &mut Vec<FoldingRange>) {
    if let Some(value) = value {
        value_regions(value, view, ranges);
    }
}

/// The expressions directly inside one, in source order. `host(…)` and `env { … }` are walked
/// by `value_regions`, which knows their option lists.
fn children(expr: &ast::Expr) -> Vec<&ast::Expr> {
    let mut children: Vec<&ast::Expr> = Vec::new();
    match &expr.kind {
        ast::ExprKind::Record(record) => {
            for entry in &record.entries {
                if let ast::RecordValue::Expr(value) = &entry.value {
                    children.push(value);
                }
            }
        }
        ast::ExprKind::List(items) => children.extend(items),
        ast::ExprKind::Pipe { head, steps } => {
            children.push(head);
            children.extend(steps);
        }
        ast::ExprKind::Quote(inner) => children.push(inner),
        ast::ExprKind::Using { scope, body } => {
            children.push(scope);
            children.push(body);
        }
        ast::ExprKind::Field { base, .. } | ast::ExprKind::Batch { base, .. } => {
            children.push(base)
        }
        ast::ExprKind::Index { base, index } => {
            children.push(base);
            children.push(index);
        }
        ast::ExprKind::Call { callee, arguments } => {
            children.push(callee);
            children.extend(arguments);
        }
        ast::ExprKind::Binary { left, right, .. } => {
            children.push(left);
            children.push(right);
        }
        ast::ExprKind::Unary { operand, .. } => children.push(operand),
        ast::ExprKind::HasAttr { base, .. } => children.push(base),
        ast::ExprKind::Ascribe { value, .. } | ast::ExprKind::Attributed { value, .. } => {
            children.push(value)
        }
        _ => {}
    }
    children
}

fn body_regions(items: &[ast::ModuleItem], view: &View, ranges: &mut Vec<FoldingRange>) {
    for item in items {
        if let Some(span) = item_span(item) {
            push(span, None, view, ranges);
        }
        // What the item holds can be a body of its own: a `host(…) { … }` value, a block, a
        // loop.
        match item {
            ast::ModuleItem::Let(let_item) => value_regions(&let_item.value, view, ranges),
            ast::ModuleItem::Assign(assign) => value_regions(&assign.value, view, ranges),
            ast::ModuleItem::Options(block) => option_regions(&block.entries, view, ranges),
            ast::ModuleItem::Emit(emit) => {
                value_regions(&emit.target, view, ranges);
                if let Some(value) = &emit.value {
                    value_regions(value, view, ranges);
                }
            }
            ast::ModuleItem::Expr(expr) => value_regions(expr, view, ranges),
            ast::ModuleItem::Assert(assert) => value_regions(&assert.condition, view, ranges),
            ast::ModuleItem::Imports { modules, .. } => {
                for module in modules {
                    value_regions(module, view, ranges);
                }
            }
            // A package body is written as build items, and a section's value may be a
            // package of its own: `tests { smoke = package { … } }` is reached here, not
            // through the item's span.
            ast::ModuleItem::Build(build) => build_regions(build, view, ranges),
            _ => {}
        }
    }
}

/// The groups an `options { … }` block holds: a group is a body of its own, and one written
/// inside another is folded too.
fn option_regions(entries: &[ast::OptionEntry], view: &View, ranges: &mut Vec<FoldingRange>) {
    for entry in entries {
        if let ast::OptionEntry::Group { span, entries, .. } = entry {
            push(span, None, view, ranges);
            option_regions(entries, view, ranges);
        }
    }
}

/// The values a build item holds: what a section entry states, the block a phase or a `from`
/// runs, and the expression `builder`, `main`, `run` and `before`/`after` name.
fn build_regions(build: &ast::BuildItem, view: &View, ranges: &mut Vec<FoldingRange>) {
    match build {
        ast::BuildItem::Section { entries, .. } => {
            for entry in entries {
                value_regions(&entry.value, view, ranges);
            }
        }
        ast::BuildItem::Phase { body, .. } => block_regions(body, view, ranges),
        ast::BuildItem::Builder(value)
        | ast::BuildItem::Run(value)
        | ast::BuildItem::Main(value)
        | ast::BuildItem::Order { target: value, .. } => value_regions(value, view, ranges),
        ast::BuildItem::From { body, value, .. } => {
            if let Some(body) = body {
                block_regions(body, view, ranges);
            }
            if let Some(value) = value {
                value_regions(value, view, ranges);
            }
        }
    }
}

/// A block's items and the value it ends with, which a phase and a `from` body both are.
fn block_regions(body: &ast::BlockExpr, view: &View, ranges: &mut Vec<FoldingRange>) {
    body_regions(&body.items, view, ranges);
    if let Some(tail) = &body.tail {
        value_regions(tail, view, ranges);
    }
}

/// The span an item occupies, which its variant carries rather than the enum.
fn item_span(item: &ast::ModuleItem) -> Option<&nxl_diagnostics::Span> {
    Some(match item {
        ast::ModuleItem::Let(item) => &item.span,
        ast::ModuleItem::Assign(item) => &item.span,
        ast::ModuleItem::Options(block) => &block.span,
        ast::ModuleItem::Imports { span, .. } => span,
        ast::ModuleItem::Mount(item) => &item.span,
        ast::ModuleItem::Emit(item) => &item.span,
        ast::ModuleItem::Use(item) => &item.span,
        ast::ModuleItem::Assert(item) => &item.span,
        ast::ModuleItem::Import(item) => &item.span,
        ast::ModuleItem::TypeAlias(item) => &item.span,
        ast::ModuleItem::Expr(item) => &item.span,
        ast::ModuleItem::Error { span } => span,
        // A build item is a keyword and a record; the record's span is the part a position
        // can fall inside.
        ast::ModuleItem::Build(build) => match build {
            ast::BuildItem::Section { span, .. } => span,
            ast::BuildItem::Builder(expression)
            | ast::BuildItem::Run(expression)
            | ast::BuildItem::Main(expression) => &expression.span,
            ast::BuildItem::Phase { body, .. } => &body.span,
            ast::BuildItem::From { body, value, .. } => {
                if let Some(body) = body {
                    &body.span
                } else if let Some(value) = value {
                    &value.span
                } else {
                    return None;
                }
            }
            ast::BuildItem::Order { target, .. } => &target.span,
        },
    })
}

/// One range, when what it covers runs over more than one line: a block folded onto a single
/// line would hide what the reader was looking at.
fn push(
    span: &nxl_diagnostics::Span,
    kind: Option<FoldingRangeKind>,
    view: &View,
    ranges: &mut Vec<FoldingRange>,
) {
    let start = view.position(span.start);
    let end = view.position(span.end);
    if end.line > start.line {
        ranges.push(FoldingRange {
            start_line: start.line,
            end_line: end.line,
            kind,
            ..FoldingRange::default()
        });
    }
}
