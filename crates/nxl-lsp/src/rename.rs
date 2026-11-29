//! Rename: which names a rename may change, and the edit that changes them.
//!
//! A rename is a reference scan plus a check that every place the name is written is in this
//! file; the check is what makes the edit safe to send back whole. The word helpers live here
//! because the name under the cursor is what a rename starts from, and every position request
//! needs the same reading of one.

use std::path::Path;
use std::sync::Arc;

use lsp_types::{RenameParams, TextDocumentPositionParams, TextEdit, Url, WorkspaceEdit};
use nxl_diagnostics::Span;
use nxl_driver::Compiled;

use crate::completion::{chain_at, declared_option};
use crate::convert::View;
use crate::navigation::origin_at;
use crate::{Server, path_of};

impl Server {
    /// The names a rename may change, and the edit that changes them.
    pub(crate) fn rename(&self, params: &RenameParams) -> Result<Option<WorkspaceEdit>, String> {
        let position = &params.text_document_position;
        let path = path_of(&position.text_document.uri)
            .ok_or_else(|| "the document is not a file".to_string())?;
        let text = self
            .text_of(&path)
            .ok_or_else(|| format!("{}: cannot read", path.display()))?;
        let view = View::new(&path, &text);
        let offset = view.offset(position.position);
        let compiled = self
            .compiled
            .get(&path)
            .ok_or_else(|| "the file has not been compiled yet".to_string())?;
        let name =
            word_at(&text, offset).ok_or_else(|| "the cursor is not on a name".to_string())?;
        let (declaration, _kind) = renamable(compiled, &path, &text, offset, &name)?;
        if declaration.file() != path {
            return Err(format!(
                "`{name}` is declared in {}, which this rename would leave unchanged",
                declaration.file().display()
            ));
        }
        valid_name(&params.new_name)?;

        let ranges = self.occurrences(compiled, &path, &text, &view, &name, &declaration);
        let uri =
            Url::from_file_path(&path).map_err(|_| "the document is not a file".to_string())?;
        let edits: Vec<TextEdit> = ranges
            .into_iter()
            .map(|range| TextEdit {
                range,
                new_text: params.new_name.clone(),
            })
            .collect();
        Ok(Some(WorkspaceEdit {
            changes: Some(std::collections::HashMap::from([(uri, edits)])),
            ..WorkspaceEdit::default()
        }))
    }

    /// Where a rename would apply and what it would replace, so an editor can show the box.
    pub(crate) fn prepare_rename(
        &self,
        params: &TextDocumentPositionParams,
    ) -> Result<Option<lsp_types::PrepareRenameResponse>, String> {
        let path = path_of(&params.text_document.uri)
            .ok_or_else(|| "the document is not a file".to_string())?;
        let text = self
            .text_of(&path)
            .ok_or_else(|| format!("{}: cannot read", path.display()))?;
        let view = View::new(&path, &text);
        let offset = view.offset(params.position);
        let compiled = self
            .compiled
            .get(&path)
            .ok_or_else(|| "the file has not been compiled yet".to_string())?;
        let name =
            word_at(&text, offset).ok_or_else(|| "the cursor is not on a name".to_string())?;
        let (_declaration, _kind) = renamable(compiled, &path, &text, offset, &name)?;
        // The box stands where the cursor is: a binding's span may be the whole entry it
        // repeats, which is not a name an editor could show.
        let (start, end) =
            word_span_at(&text, offset).unwrap_or((_declaration.start, _declaration.end));
        let span = Span::new(Arc::new(path.clone()), start, end);
        Ok(Some(
            lsp_types::PrepareRenameResponse::RangeWithPlaceholder {
                range: view.range(&span),
                placeholder: name,
            },
        ))
    }
}

/// The binding a rename may change, or the reason it may not: every place a name is written
/// has to be in this file, and a parameter, a destructured field, an option and a declaration
/// are all written elsewhere too.
fn renamable(
    compiled: &Compiled,
    path: &Path,
    text: &str,
    offset: u32,
    name: &str,
) -> Result<(Span, nxl_elab::BindingKind), String> {
    // The table says where a name is declared and what kind of binding it is.
    let Some((span, kind)) = origin_at(compiled, path, offset) else {
        let chain = chain_at(text, offset).unwrap_or_else(|| name.to_string());
        if declared_option(compiled, &chain).is_some() {
            return Err(format!(
                "`{name}` is an option, which every module that reads it names"
            ));
        }
        if nxl_elab::env::injected().iter().any(|known| known == name) {
            return Err(format!(
                "`{name}` is a name the module system supplies by name"
            ));
        }
        return Err(format!("`{name}` is not declared in this file"));
    };
    if kind.renamable() {
        return Ok((span, kind));
    }
    Err(match kind {
        nxl_elab::BindingKind::ModuleParameter => {
            format!("`{name}` is a parameter the module system supplies by name")
        }
        nxl_elab::BindingKind::Field => {
            format!("`{name}` is a name a pattern destructures, which a caller writes")
        }
        nxl_elab::BindingKind::Declaration => {
            format!("`{name}` is a declaration another file may name")
        }
        nxl_elab::BindingKind::PipeStep => {
            format!(
                "`{name}` is the value a pipe step is handed, which no name in the source declares"
            )
        }
        _ => format!("`{name}` cannot be renamed here"),
    })
}

/// Whether the replacement is one name and not a keyword: the lexer decides, so the rule is
/// the language's own.
fn valid_name(name: &str) -> Result<(), String> {
    let lexed = nxl_syntax::lex(name);
    let single = lexed.errors.is_empty()
        && lexed.tokens.len() == 1
        && lexed.tokens[0].kind == nxl_syntax::SyntaxKind::IDENT
        && &name[lexed.tokens[0].start as usize..lexed.tokens[0].end as usize] == name;
    if single {
        Ok(())
    } else {
        Err(format!(
            "`{name}` is not a name: one identifier of letters, digits, `-` and `'`"
        ))
    }
}

/// The word a position is on, when it is a name rather than a keyword or punctuation.
///
/// The token stream decides first: it knows what the parser made of the word. A name inside a
/// string's `${…}` has no token of its own, because the lexer hands the parser one string atom,
/// so the text is scanned when no token covers the position.
pub(crate) fn word_at(text: &str, offset: u32) -> Option<String> {
    let (start, end) = word_span_at(text, offset)?;
    Some(text[start as usize..end as usize].to_string())
}

/// The word the position is on, with the bytes it covers.
fn word_span_at(text: &str, offset: u32) -> Option<(u32, u32)> {
    let tokens = nxl_syntax::lex(text).tokens;
    // A keyword is a word to the lexer but not a name: a position on it has no word to answer
    // for, and scanning the text would hand back `module` as if the source had named it.
    if tokens.iter().any(|token| {
        token.kind.keyword_text().is_some() && token.start <= offset && offset <= token.end
    }) {
        return None;
    }
    let token = tokens.into_iter().find(|token| {
        token.kind.is_word()
            && token.kind.keyword_text().is_none()
            && token.start <= offset
            && offset <= token.end
    });
    if let Some(token) = token {
        return Some((token.start, token.end));
    }
    let word =
        |character: char| character.is_alphanumeric() || matches!(character, '-' | '\'' | '_');
    let start = text[..floor(text, offset)]
        .char_indices()
        .rev()
        .take_while(|(_, character)| word(*character))
        .last()
        .map(|(index, _)| index)
        .unwrap_or(offset as usize);
    let end = text[floor(text, offset)..]
        .char_indices()
        .take_while(|(_, character)| word(*character))
        .last()
        .map(|(index, character)| floor(text, offset) + index + character.len_utf8())
        .unwrap_or(offset as usize);
    (start < end).then(|| (start as u32, end as u32))
}

/// The largest character boundary at or before an offset.
pub(crate) fn floor(text: &str, offset: u32) -> usize {
    let mut offset = (offset as usize).min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}
