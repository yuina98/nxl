//! The outline an editor lists: what a file declares, and what a body declares inside it.
//!
//! Every name comes from the lowered AST, which already carries the span of the item it names.
//! A kind is chosen for what the item is, not for how it lowers: a `package` lists as a
//! package even though it becomes a function the caller applies.

use lsp_types::{DocumentSymbol, SymbolKind};
use nxl_diagnostics::Span;
use nxl_syntax::ast;

use crate::convert::View;

pub fn of(file: &ast::File, view: &View) -> Vec<DocumentSymbol> {
    file.items
        .iter()
        .filter_map(|item| symbol(item, view))
        .collect()
}

/// The path an `emit` writes to, as far as the source spells it out: the computed segment of
/// `systemd.services.${name}` stands for itself.
fn emitted(target: &ast::Expr) -> Option<String> {
    match &target.kind {
        ast::ExprKind::Name(name) => Some(name.clone()),
        ast::ExprKind::Field { base, segment } => {
            let base = emitted(base)?;
            let segment = match segment {
                ast::Segment::Name(name) | ast::Segment::Quoted(name) => name.clone(),
                ast::Segment::Dynamic(_) => "${…}".to_string(),
            };
            Some(format!("{base}.{segment}"))
        }
        ast::ExprKind::Batch { base, .. } => emitted(base),
        _ => None,
    }
}

fn symbol(item: &ast::Item, view: &View) -> Option<DocumentSymbol> {
    let (name, kind) = match &item.kind {
        ast::ItemKind::Module(module) => {
            (module_name(&module.header, view.path()), SymbolKind::MODULE)
        }
        ast::ItemKind::Package(package) => (package.name.clone(), SymbolKind::PACKAGE),
        ast::ItemKind::Interface(interface) => (interface.name.clone(), SymbolKind::INTERFACE),
        ast::ItemKind::Flake(_) => ("flake".to_string(), SymbolKind::MODULE),
        ast::ItemKind::Inputs(_) => ("inputs".to_string(), SymbolKind::NAMESPACE),
        ast::ItemKind::Export(export) => (export_name(&export.target), SymbolKind::NAMESPACE),
        ast::ItemKind::TypeAlias(alias) => (alias.name.clone(), SymbolKind::STRUCT),
        ast::ItemKind::Let(item) => (pattern_name(&item.pattern)?, SymbolKind::VARIABLE),
        ast::ItemKind::Import(import) => (
            import
                .alias
                .clone()
                .unwrap_or_else(|| import.source.clone()),
            SymbolKind::NAMESPACE,
        ),
        // A file that is one value is named after its file, the way a module that places
        // itself nowhere is.
        ast::ItemKind::Expr(_) => (stem(view.path()), SymbolKind::VARIABLE),
        ast::ItemKind::Error => return None,
    };
    let children = match &item.kind {
        ast::ItemKind::Module(module) => body(&module.body, view),
        // A package body is sections, phases and the fields the package is: the outline
        // names them below the package rather than leaving it a leaf.
        ast::ItemKind::Package(package) => body(&package.body, view),
        ast::ItemKind::Interface(interface) => interface
            .members
            .iter()
            .map(|member| match member {
                ast::InterfaceMember::Abstract { name, span, .. } => {
                    leaf(name.clone(), SymbolKind::TYPE_PARAMETER, span, view)
                }
                ast::InterfaceMember::Operation { name, span, .. } => {
                    leaf(name.clone(), SymbolKind::METHOD, span, view)
                }
            })
            .collect(),
        ast::ItemKind::Inputs(inputs) => input_symbols(inputs, view),
        // A flake block names the inputs it reads before the exports that read them.
        ast::ItemKind::Flake(flake) => flake
            .inputs
            .as_ref()
            .map(|inputs| input_symbols(inputs, view))
            .unwrap_or_default(),
        ast::ItemKind::Export(export) => export_children(&export.target, view),
        ast::ItemKind::Expr(expr) => value(expr, view),
        _ => Vec::new(),
    };
    Some(symbol_of(name, kind, &item.span, children, view))
}

/// The names one `inputs { … }` declaration binds, as the outline shows them.
fn input_symbols(inputs: &ast::InputsDecl, view: &View) -> Vec<DocumentSymbol> {
    inputs
        .entries
        .iter()
        .map(|entry| leaf(entry.name.clone(), SymbolKind::VARIABLE, &entry.span, view))
        .collect()
}

/// What a file that is one value declares: what its block binds, and what it returns.
/// `lib/values.nxl` is a lambda whose body is a block ending in the record it hands back, so
/// both halves are the outline an editor should show.
fn value(expr: &ast::Expr, view: &View) -> Vec<DocumentSymbol> {
    match &expr.kind {
        ast::ExprKind::Lambda(lambda) => value(&lambda.body, view),
        ast::ExprKind::Block(block) => {
            let mut symbols = body(&block.items, view);
            if let Some(tail) = &block.tail {
                for symbol in value(tail, view) {
                    // A key that hands back a binding the block already listed is that
                    // binding, and the outline should name it once.
                    if !symbols.iter().any(|listed| listed.name == symbol.name) {
                        symbols.push(symbol);
                    }
                }
            }
            symbols
        }
        ast::ExprKind::Record(record) => record
            .entries
            .iter()
            .filter_map(|entry| match &entry.key {
                ast::RecordKey::Path(path) => Some(leaf(
                    path_text(path),
                    SymbolKind::PROPERTY,
                    &entry.span,
                    view,
                )),
                ast::RecordKey::Type(name) => {
                    Some(leaf(name.clone(), SymbolKind::STRUCT, &entry.span, view))
                }
            })
            .collect(),
        // A file that is one package value lists what its body holds, the way a declared
        // package does.
        ast::ExprKind::Package(package) => body(&package.body, view),
        _ => Vec::new(),
    }
}

/// What a body declares, in source order. A module without `options` — a file like
/// `dir/module.nxl` — holds only `let`s and an `emit`, and an outline with no
/// children for it reads as if the server had not looked.
fn body(items: &[ast::ModuleItem], view: &View) -> Vec<DocumentSymbol> {
    let mut symbols = Vec::new();
    for item in items {
        match item {
            ast::ModuleItem::Options(block) => option_entries(&block.entries, &mut symbols, view),
            ast::ModuleItem::Let(let_item) => {
                if let Some(name) = pattern_name(&let_item.pattern) {
                    symbols.push(leaf(name, SymbolKind::VARIABLE, &let_item.span, view));
                }
            }
            // The name is what the outline names, not the statement: a jump to it lands on
            // `x` rather than on the whole `x = value`.
            ast::ModuleItem::Assign(assign) => symbols.push(leaf(
                assign.name.clone(),
                SymbolKind::VARIABLE,
                &assign.name_span,
                view,
            )),
            ast::ModuleItem::Emit(emit) => {
                if let Some(name) = emitted(&emit.target) {
                    symbols.push(leaf(name, SymbolKind::FIELD, &emit.span, view));
                }
            }
            ast::ModuleItem::TypeAlias(alias) => {
                symbols.push(leaf(
                    alias.name.clone(),
                    SymbolKind::STRUCT,
                    &alias.span,
                    view,
                ));
            }
            ast::ModuleItem::Import(import) => symbols.push(leaf(
                import
                    .alias
                    .clone()
                    .unwrap_or_else(|| import.source.clone()),
                SymbolKind::NAMESPACE,
                &import.span,
                view,
            )),
            ast::ModuleItem::Build(build) => build_symbols(build, &mut symbols, view),
            _ => {}
        }
    }
    symbols
}

/// What one build item of a body is called in the outline: a section by its word, with one
/// child per entry it states, and a phase, a builder or a `from` by what it does.
fn build_symbols(build: &ast::BuildItem, symbols: &mut Vec<DocumentSymbol>, view: &View) {
    match build {
        ast::BuildItem::Section {
            section,
            entries,
            span,
        } => {
            let entries: Vec<DocumentSymbol> = entries
                .iter()
                .filter_map(|entry| entry_symbol(entry, view))
                .collect();
            // The identity fields — `pname`, `version`, `src` — are written at the top of a
            // body with no section word around them, so they are listed where they stand
            // rather than under a name the source never says.
            if *section == ast::Section::Identity {
                symbols.extend(entries);
            } else {
                symbols.push(symbol_of(
                    section.name().to_string(),
                    SymbolKind::OBJECT,
                    span,
                    entries,
                    view,
                ));
            }
        }
        ast::BuildItem::Phase { name, body, .. } => symbols.push(leaf(
            format!("phase {}", path_text(name)),
            SymbolKind::FUNCTION,
            &body.span,
            view,
        )),
        ast::BuildItem::Builder(value) => symbols.push(leaf(
            "builder".to_string(),
            SymbolKind::PROPERTY,
            &value.span,
            view,
        )),
        ast::BuildItem::Main(value) => symbols.push(leaf(
            "main".to_string(),
            SymbolKind::PROPERTY,
            &value.span,
            view,
        )),
        ast::BuildItem::Run(value) => symbols.push(leaf(
            "run".to_string(),
            SymbolKind::PROPERTY,
            &value.span,
            view,
        )),
        ast::BuildItem::From {
            target,
            body,
            value,
            ..
        } => {
            let name = target
                .as_ref()
                .map(|target| format!("from {}", path_text(target)))
                .unwrap_or_else(|| "from".to_string());
            let span = body
                .as_ref()
                .map(|body| &body.span)
                .or_else(|| value.as_ref().map(|value| &value.span));
            if let Some(span) = span {
                symbols.push(leaf(name, SymbolKind::PROPERTY, span, view));
            }
        }
        // `before "other"` orders a phase step; it names nothing an outline can jump to.
        ast::BuildItem::Order { .. } => {}
    }
}

/// One entry of a section: the path it writes, and, when its value is a package body, what
/// that body holds. A broken entry names nothing, so the outline leaves it out rather than
/// listing a nameless symbol.
fn entry_symbol(entry: &ast::SectionEntry, view: &View) -> Option<DocumentSymbol> {
    if entry.path.is_empty() {
        return None;
    }
    let children = match &entry.value.unannotated().kind {
        ast::ExprKind::Package(package) => body(&package.body, view),
        _ => Vec::new(),
    };
    Some(symbol_of(
        entry.path.join("."),
        SymbolKind::PROPERTY,
        &entry.span,
        children,
        view,
    ))
}

/// An `options { … }` block: a field is one option, a group is the prefix its entries share.
fn option_entries(items: &[ast::OptionEntry], symbols: &mut Vec<DocumentSymbol>, view: &View) {
    for entry in items {
        match entry {
            ast::OptionEntry::Field(field) => symbols.push(leaf(
                field.name.clone(),
                SymbolKind::PROPERTY,
                &field.span,
                view,
            )),
            ast::OptionEntry::Group {
                path,
                entries: inner,
                span,
                ..
            } => {
                // `private options { … }` inside a block has no prefix of its own: its
                // entries are the block's, listed where they stand rather than under a name
                // the source never spells.
                if path.is_empty() {
                    option_entries(inner, symbols, view);
                    continue;
                }
                let mut children = Vec::new();
                option_entries(inner, &mut children, view);
                symbols.push(symbol_of(
                    path_text(path),
                    SymbolKind::OBJECT,
                    span,
                    children,
                    view,
                ));
            }
        }
    }
}

fn export_children(target: &ast::ExportTarget, view: &View) -> Vec<DocumentSymbol> {
    match target {
        ast::ExportTarget::Configs { entries, .. } => entries
            .iter()
            .map(|entry| leaf(entry.name.clone(), SymbolKind::OBJECT, &entry.span, view))
            .collect(),
        ast::ExportTarget::Packages { .. } | ast::ExportTarget::Named { .. } => Vec::new(),
    }
}

/// The name a module lists under: the path it places itself at, or for a module that sits
/// where its file was mounted, the file's own name.
fn module_name(header: &ast::ModuleHeader, file: &std::path::Path) -> String {
    match header {
        ast::ModuleHeader::Placed { path, .. } => path
            .as_ref()
            .map(|path| path_text(path))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| stem(file)),
        ast::ModuleHeader::Template { name, .. } => name.clone(),
    }
}

/// The name a file gives what it holds when nothing inside spells one.
fn stem(file: &std::path::Path) -> String {
    file.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "module".to_string())
}

fn export_name(target: &ast::ExportTarget) -> String {
    match target {
        ast::ExportTarget::Packages { .. } => "packages".to_string(),
        ast::ExportTarget::Configs { slot, .. } | ast::ExportTarget::Named { slot, .. } => {
            slot.clone()
        }
    }
}

/// The name of a pattern, which is what a `let` declares.
fn pattern_name(pattern: &ast::Pattern) -> Option<String> {
    match pattern {
        ast::Pattern::Ident { name, .. } | ast::Pattern::Applied { name, .. } => Some(name.clone()),
        ast::Pattern::Record { fields, .. } | ast::Pattern::List { fields, .. } => {
            let names: Vec<&str> = fields
                .iter()
                .filter_map(|field| field.name.as_deref())
                .collect();
            (!names.is_empty()).then(|| names.join(", "))
        }
        ast::Pattern::Error { .. } => None,
    }
}

/// An attribute path as it is listed: the segments written, with a computed one standing for
/// itself rather than for a name the outline cannot know.
fn path_text(path: &ast::AttrPath) -> String {
    path.iter()
        .map(|segment| match segment {
            ast::Segment::Name(name) | ast::Segment::Quoted(name) => name.clone(),
            ast::Segment::Dynamic(_) => "${…}".to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn leaf(name: String, kind: SymbolKind, span: &Span, view: &View) -> DocumentSymbol {
    symbol_of(name, kind, span, Vec::new(), view)
}

#[allow(deprecated)]
fn symbol_of(
    name: String,
    kind: SymbolKind,
    span: &Span,
    children: Vec<DocumentSymbol>,
    view: &View,
) -> DocumentSymbol {
    let range = view.range(span);
    DocumentSymbol {
        name,
        detail: None,
        kind,
        tags: None,
        deprecated: None,
        range,
        selection_range: range,
        children: (!children.is_empty()).then_some(children),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    fn file(text: &str) -> ast::File {
        nxl_syntax::lower(
            nxl_syntax::parse(text).syntax(),
            Arc::new(PathBuf::from("/tmp/symbols.nxl")),
        )
        .file
    }

    fn names(symbols: &[DocumentSymbol]) -> Vec<&str> {
        symbols.iter().map(|symbol| symbol.name.as_str()).collect()
    }

    #[test]
    fn a_template_lists_its_options() {
        let text = "module Example<Host: ServiceHost> {\n  options {\n    enable: Bool = false\n    port: Port = 3002\n  }\n  emit a = 1\n}\n";
        let view = View::new(Path::new("/tmp/symbols.nxl"), text);
        let symbols = of(&file(text), &view);
        assert_eq!(names(&symbols), ["Example"]);
        assert_eq!(symbols[0].kind, SymbolKind::MODULE);
        let children = symbols[0].children.as_ref().expect("the options");
        assert_eq!(names(children), ["enable", "port", "a"]);
        assert_eq!(children[0].kind, SymbolKind::PROPERTY);
        // The `emit` after the options is listed too, by the path it writes.
        assert_eq!(children[2].kind, SymbolKind::FIELD);
    }

    #[test]
    fn a_placed_module_lists_under_the_path_it_places_itself_at() {
        let text = "module(...) users.alice {\n  emit a = 1\n}\n";
        let view = View::new(Path::new("/tmp/symbols.nxl"), text);
        let symbols = of(&file(text), &view);
        assert_eq!(names(&symbols), ["users.alice"]);
        assert_eq!(
            names(symbols[0].children.as_ref().expect("the emit")),
            ["a"]
        );
    }

    #[test]
    fn a_module_body_lists_its_bindings_in_source_order() {
        // The shape `dir/module.nxl` has: no options, so the body's `let`s are
        // the whole of what an outline can show.
        let text = "module(config, lib, ...) {\n  let targetOf = host => host.lan\n  let targets = config.hosts\n  emit perSystem = [ ]\n}\n";
        let view = View::new(Path::new("/tmp/module.nxl"), text);
        let symbols = of(&file(text), &view);
        // A module with no path sits where its file was mounted, so the file names it.
        assert_eq!(names(&symbols), ["module"]);
        let children = symbols[0].children.as_ref().expect("the body");
        assert_eq!(names(children), ["targetOf", "targets", "perSystem"]);
        assert_eq!(children[0].kind, SymbolKind::VARIABLE);
        assert_eq!(children[2].kind, SymbolKind::FIELD);
    }

    #[test]
    fn a_file_that_is_one_value_lists_what_it_binds_and_what_it_returns() {
        // `lib/values.nxl`: a lambda whose body is a block ending in the record it hands
        // back. Both halves are what an editor's outline should hold.
        let text = "({ cfg }) => {\n  let mkEnv = cfg => { }\n  let mkHost = cfg => { }\n  { mkEnv = mkEnv, mkHost = mkHost, extra = 1 }\n}\n";
        let view = View::new(Path::new("/tmp/values.nxl"), text);
        let symbols = of(&file(text), &view);
        assert_eq!(names(&symbols), ["values"]);
        assert_eq!(symbols[0].kind, SymbolKind::VARIABLE);
        let children = symbols[0].children.as_ref().expect("the value");
        // The two `let`s, then the key the block does not already bind.
        assert_eq!(names(children), ["mkEnv", "mkHost", "extra"]);
        assert_eq!(children[0].kind, SymbolKind::VARIABLE);
        assert_eq!(children[2].kind, SymbolKind::PROPERTY);
    }

    #[test]
    fn a_package_lists_as_a_package() {
        let text = "package nxl<Sys: BuildEnv> {\n  meta {\n    description = \"x\"\n  }\n}\n";
        let view = View::new(Path::new("/tmp/symbols.nxl"), text);
        let symbols = of(&file(text), &view);
        assert_eq!(names(&symbols), ["nxl"]);
        assert_eq!(symbols[0].kind, SymbolKind::PACKAGE);
        let children = symbols[0].children.as_ref().expect("the body");
        assert_eq!(names(children), ["meta"]);
        assert_eq!(children[0].kind, SymbolKind::OBJECT);
        assert_eq!(
            names(children[0].children.as_ref().expect("the entry")),
            ["description"]
        );
    }

    #[test]
    fn a_package_body_lists_its_sections_its_tests_and_its_phases() {
        // The shape the compiler's own `default.nxl` has: the identity fields stand where
        // they are written, a test is a package value, and a phase is one more item.
        let text = "package tool<Sys: BuildEnv> {\n  version = \"1.0\"\n  src = ./\n  meta {\n    description = \"x\"\n  }\n  tests {\n    smoke = package {\n      build.name = \"tool-smoke\"\n    }\n  }\n  phase build {\n    run \"echo ok\"\n  }\n}\n";
        let view = View::new(Path::new("/tmp/symbols.nxl"), text);
        let symbols = of(&file(text), &view);
        let children = symbols[0].children.as_ref().expect("the body");
        assert_eq!(
            names(children),
            ["version", "src", "meta", "tests", "phase build"]
        );
        assert_eq!(children[0].kind, SymbolKind::PROPERTY);
        assert_eq!(children[2].kind, SymbolKind::OBJECT);
        assert_eq!(children[4].kind, SymbolKind::FUNCTION);
        // A test names a package value, so the outline opens the body it is written as.
        let tests = children[3].children.as_ref().expect("the tests");
        assert_eq!(names(tests), ["smoke"]);
        let smoke = tests[0].children.as_ref().expect("the value");
        assert_eq!(names(smoke), ["build"]);
        assert_eq!(
            names(smoke[0].children.as_ref().expect("the entry")),
            ["name"]
        );
    }

    #[test]
    fn a_value_file_that_hands_back_a_package_lists_its_sections() {
        let text = "({ src }) => package {\n  src = src\n  args {\n    a = 1\n  }\n}\n";
        let view = View::new(Path::new("/tmp/value.nxl"), text);
        let symbols = of(&file(text), &view);
        assert_eq!(names(&symbols), ["value"]);
        let children = symbols[0].children.as_ref().expect("the value");
        assert_eq!(names(children), ["src", "args"]);
        assert_eq!(
            names(children[1].children.as_ref().expect("the entry")),
            ["a"]
        );
    }
}
