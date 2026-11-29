//! Completion at a position: a body's own names, then the options a module declares, then the
//! names the module system injects.
//!
//! An option is completed by the chain that names it, so the reader of a written dotted name
//! lives here, together with the option it resolves to: the requests that turn a name into a
//! declaration all read the segments under the cursor, not only the one it is on.

use std::path::Path;

use lsp_types::{CompletionItem, CompletionItemKind, CompletionParams, CompletionResponse};
use nxl_diagnostics::Span;
use nxl_driver::Compiled;
use nxl_elab::{DeclaredOption, TopItem};

use crate::convert::View;
use crate::rename::floor;
use crate::{Server, path_of};

impl Server {
    pub(crate) fn completions(&self, params: &CompletionParams) -> CompletionResponse {
        let Some(path) = path_of(&params.text_document_position.text_document.uri) else {
            return CompletionResponse::Array(Vec::new());
        };
        let Some(text) = self.text_of(&path) else {
            return CompletionResponse::Array(Vec::new());
        };
        let view = View::new(&path, &text);
        let offset = view.offset(params.text_document_position.position);
        let mut items: Vec<CompletionItem> = Vec::new();
        if let Some(compiled) = self.compiled.get(&path) {
            // A body's own names come first: they are what a reader means most of the time.
            for name in visible_names(compiled, &path, offset) {
                items.push(completion(name, CompletionItemKind::VARIABLE, None));
            }
            for option in declared_options(compiled) {
                let detail = Some(option.ty.to_string());
                items.push(completion(
                    option.path.join("."),
                    CompletionItemKind::PROPERTY,
                    detail,
                ));
            }
        }
        // The names the module system injects are not listed anywhere in the file, so they
        // come from the environment the elaborator starts from.
        for name in nxl_elab::Env::new().names() {
            items.push(completion(
                name.clone(),
                CompletionItemKind::VARIABLE,
                Some("injected".to_string()),
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        items.retain(|item| seen.insert(item.label.clone()));
        CompletionResponse::Array(items)
    }
}

/// The names a position can write, innermost scope first: the regions the elaborator recorded
/// say where each declared name is visible, and a name declared in an inner region wins over
/// the same name outside it.
fn visible_names(compiled: &Compiled, path: &Path, offset: u32) -> Vec<String> {
    let mut visible: Vec<(u32, &str)> = compiled
        .bindings
        .iter()
        .filter_map(|binding| {
            let region = binding.region.as_ref()?;
            let here = region.file() == path && region.start <= offset && offset <= region.end;
            here.then(|| {
                (
                    region.end.saturating_sub(region.start),
                    binding.name.as_str(),
                )
            })
        })
        .collect();
    visible.sort_by_key(|(size, _)| *size);
    let mut names: Vec<String> = Vec::new();
    for (_, name) in visible {
        if !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// The dotted name a position sits in: `imageViewer.enable` when the cursor is on either
/// half. A declared option's path carries the module's own placement, so the written chain
/// is matched against its tail rather than against one segment.
pub(crate) fn chain_at(text: &str, offset: u32) -> Option<String> {
    let name =
        |character: char| character.is_alphanumeric() || matches!(character, '-' | '\'' | '_');
    let offset = floor(text, offset);
    let mut start = offset;
    for (index, character) in text[..offset].char_indices().rev() {
        if name(character) || character == '.' {
            start = index;
        } else {
            break;
        }
    }
    let mut end = offset;
    for (index, character) in text[offset..].char_indices() {
        if name(character) || character == '.' {
            end = offset + index + character.len_utf8();
        } else {
            break;
        }
    }
    let chain = text[start..end].trim_matches('.');
    (!chain.is_empty()).then(|| chain.to_string())
}

fn declared_options(compiled: &Compiled) -> impl Iterator<Item = &DeclaredOption> {
    compiled
        .items
        .iter()
        .filter_map(|item| match item {
            TopItem::Module(module) => Some(module.options.iter()),
            _ => None,
        })
        .flatten()
}

/// The option a written chain names: `imageViewer.enable` is the tail of
/// `programs.mpv.imageViewer.enable`. A single name is enough for the last segment, which is
/// what a use of one field writes.
pub(crate) fn declared_option(compiled: &Compiled, chain: &str) -> Option<Span> {
    let tail = format!(".{chain}");
    declared_options(compiled)
        .find(|option| {
            let path = option.path.join(".");
            path == chain || path.ends_with(&tail)
        })
        .map(|option| option.span.clone())
}

fn completion(label: String, kind: CompletionItemKind, detail: Option<String>) -> CompletionItem {
    CompletionItem {
        label,
        kind: Some(kind),
        detail,
        ..CompletionItem::default()
    }
}
