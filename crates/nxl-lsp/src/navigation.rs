//! The requests that ask where a name is declared and where else it is written: go to
//! definition, references and document highlight.
//!
//! All three read the same answer, so the resolution lives here once: a position resolves to
//! the declaration elaboration recorded, and the candidates that resolve to that same
//! declaration are the occurrences a reference list or a rename is built from.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lsp_types::{
    DocumentHighlight, DocumentHighlightKind, GotoDefinitionParams, GotoDefinitionResponse,
    Location, Range, ReferenceParams, Url,
};
use nxl_diagnostics::Span;
use nxl_driver::Compiled;

use crate::completion::{chain_at, declared_option};
use crate::convert::{View, absolute};
use crate::hover;
use crate::rename::word_at;
use crate::{Server, path_of, symbols};

impl Server {
    pub(crate) fn definition(
        &self,
        params: &GotoDefinitionParams,
    ) -> Option<GotoDefinitionResponse> {
        let position = &params.text_document_position_params;
        let path = path_of(&position.text_document.uri)?;
        let text = self.text_of(&path)?;
        let view = View::new(&path, &text);
        let offset = view.offset(position.position);
        let compiled = self.compiled.get(&path)?;
        let Some(name) = word_at(&text, offset) else {
            // A path names another file, which is where a definition request on it goes.
            return self.definition_in_file(&path, &view, offset);
        };
        let Some(span) = resolve(compiled, &path, &text, offset, &name) else {
            return self.definition_in_file(&path, &view, offset);
        };
        Some(GotoDefinitionResponse::Scalar(self.location_of(&span)?))
    }

    /// A definition request on a path: `use ./x.nxl`, `import "…" as L`, `imports [ ./y.nix ]`.
    /// The answer is the first thing the target declares, or its first line when it declares
    /// nothing the outline knows.
    pub(crate) fn definition_in_file(
        &self,
        from: &Path,
        view: &View,
        offset: u32,
    ) -> Option<GotoDefinitionResponse> {
        let target = self.module_at(from, offset).or_else(|| {
            let written = written_at(view.text(), offset)?;
            // An editor answers for its own buffers first, and for the disk where it has none.
            let exists =
                |candidate: &Path| self.documents.text(candidate).is_some() || candidate.exists();
            target_of(from, &written, &exists)
        })?;
        let target = absolute(&target);
        let text = self.text_of(&target)?;
        let uri = Url::from_file_path(&target).ok()?;
        let target_view = View::new(&target, &text);
        let range = if target.extension().is_some_and(|kind| kind == "nxl") {
            let parsed = nxl_syntax::parse(&text);
            let file = nxl_syntax::lower(parsed.syntax(), Arc::new(target.clone())).file;
            let symbols = symbols::of(&file, &target_view);
            match symbols.first() {
                Some(symbol) => symbol.range,
                None => target_view.range(&file.span),
            }
        } else {
            // A Nix file has no declaration this server reads, so its first line is the
            // answer — which is what an editor needs to open it.
            target_view.range(&Span::new(Arc::new(target.clone()), 0, 0))
        };
        Some(GotoDefinitionResponse::Scalar(Location { uri, range }))
    }

    /// Every place the name under the cursor is written, which is what a reference list and a
    /// rename both need. A word token is a candidate, and so is a name the elaborator found
    /// inside a string's `${…}`, where the lexer produced one atom and no words; both are
    /// resolved the way a definition request resolves them.
    pub(crate) fn occurrences(
        &self,
        compiled: &Compiled,
        path: &Path,
        text: &str,
        view: &View,
        name: &str,
        declaration: &Span,
    ) -> Vec<Range> {
        let mut candidates: Vec<(u32, u32)> = nxl_syntax::lex(text)
            .tokens
            .into_iter()
            .filter(|token| token.kind.is_word() && token.kind.keyword_text().is_none())
            .map(|token| (token.start, token.end))
            .collect();
        candidates.extend(
            hover::holes(compiled)
                .into_iter()
                .map(|span| (span.start, span.end)),
        );
        candidates.sort_unstable();
        candidates.dedup();

        let mut ranges: Vec<Range> = Vec::new();
        for (start, end) in candidates {
            if word_at(text, start).as_deref() != Some(name) {
                continue;
            }
            if resolve(compiled, path, text, start, name).as_ref() != Some(declaration) {
                continue;
            }
            let span = Span::new(Arc::new(path.to_path_buf()), start, end);
            let range = view.range(&span);
            if !ranges.contains(&range) {
                ranges.push(range);
            }
        }
        ranges
    }

    /// Every place the name under the cursor is read, and the declaration when the client
    /// asks for it.
    pub(crate) fn references(&self, params: &ReferenceParams) -> Option<Vec<Location>> {
        let position = &params.text_document_position;
        let path = path_of(&position.text_document.uri)?;
        let text = self.text_of(&path)?;
        let view = View::new(&path, &text);
        let offset = view.offset(position.position);
        let compiled = self.compiled.get(&path)?;
        let name = word_at(&text, offset)?;
        let declaration = resolve(compiled, &path, &text, offset, &name)?;
        let uri = Url::from_file_path(&path).ok()?;
        let declaration_location = self.location_of(&declaration)?;
        let declaration_range = declaration_location.range;
        let mut ranges = self.occurrences(compiled, &path, &text, &view, &name, &declaration);
        // The declaration's own name resolves to itself; it is an answer only when the client
        // asked for it.
        if !params.context.include_declaration {
            ranges.retain(|range| *range != declaration_range);
        } else if !ranges
            .iter()
            .any(|range| range.start == declaration_range.start)
        {
            // A declaration whose own name is not a token that resolves to it — a loop's
            // entry, which stands for the whole `for` — is added here.
            ranges.push(declaration_range);
        }
        Some(
            ranges
                .into_iter()
                .map(|range| Location {
                    uri: uri.clone(),
                    range,
                })
                .collect(),
        )
    }

    /// Every place the name under the cursor is written, which is what an editor highlights;
    /// the declaration is marked as the write.
    pub(crate) fn highlights(
        &self,
        params: &lsp_types::DocumentHighlightParams,
    ) -> Option<Vec<DocumentHighlight>> {
        let position = &params.text_document_position_params;
        let path = path_of(&position.text_document.uri)?;
        let text = self.text_of(&path)?;
        let view = View::new(&path, &text);
        let offset = view.offset(position.position);
        let compiled = self.compiled.get(&path)?;
        let name = word_at(&text, offset)?;
        let declaration = resolve(compiled, &path, &text, offset, &name)?;
        let declaration_range = self.location_of(&declaration)?.range;
        let mut ranges = self.occurrences(compiled, &path, &text, &view, &name, &declaration);
        // A declaration in another file has no place in this document's highlight list.
        if declaration.file() == path
            && !ranges
                .iter()
                .any(|range| range.start == declaration_range.start)
        {
            ranges.push(declaration_range.clone());
        }
        Some(
            ranges
                .into_iter()
                .map(|range| DocumentHighlight {
                    kind: Some(if range == declaration_range {
                        DocumentHighlightKind::WRITE
                    } else {
                        DocumentHighlightKind::READ
                    }),
                    range,
                })
                .collect(),
        )
    }

    /// A span as an editor reads it: the file it names and the range inside that file.
    pub(crate) fn location_of(&self, span: &Span) -> Option<Location> {
        let target = absolute(span.file());
        let text = self.text_of(&target)?;
        let view = View::new(&target, &text);
        Some(Location {
            uri: Url::from_file_path(&target).ok()?,
            range: view.range(span),
        })
    }

    /// The file a module reference under the cursor names, read off the typed node rather than
    /// from the spelling: the elaborator already decided which path is a module.
    fn module_at(&self, from: &Path, offset: u32) -> Option<PathBuf> {
        let compiled = self.compiled.get(from)?;
        let mut found: Option<PathBuf> = None;
        for item in &compiled.items {
            let mut visit = |expr: &nxl_elab::TypedExpr| -> bool {
                if expr.span.start <= offset
                    && offset <= expr.span.end
                    && let nxl_elab::core::ExprKind::ImportModule { target_file, .. } = &expr.kind
                {
                    found = Some(target_file.as_ref().clone());
                    return true;
                }
                false
            };
            let hit = match item {
                nxl_elab::TopItem::Value(expr) => nxl_elab::core::visit(expr, &mut visit),
                nxl_elab::TopItem::Let { value, .. } => nxl_elab::core::visit(value, &mut visit),
                nxl_elab::TopItem::Module(module) => {
                    module.statements.iter().any(|statement| match statement {
                        nxl_elab::Statement::Emit { value, .. }
                        | nxl_elab::Statement::Expr(value)
                        | nxl_elab::Statement::Let { value, .. } => {
                            nxl_elab::core::visit(value, &mut visit)
                        }
                        _ => false,
                    })
                }
                _ => false,
            };
            if hit {
                break;
            }
        }
        found
    }
}

/// The path a position is on, as the source wrote it: a path literal, or a string that names
/// one of the two extensions the compiler reads.
fn written_at(text: &str, offset: u32) -> Option<String> {
    let token = nxl_syntax::lex(text)
        .tokens
        .into_iter()
        .find(|token| token.start <= offset && offset <= token.end && !token.kind.is_trivia())?;
    let written = &text[token.start as usize..token.end as usize];
    match token.kind {
        nxl_syntax::SyntaxKind::PATH_LIT => Some(written.to_string()),
        nxl_syntax::SyntaxKind::STRING => {
            let inner = written.trim_matches('"');
            let named = inner.ends_with(".nxl") || inner.ends_with(".nix");
            named.then(|| inner.to_string())
        }
        _ => None,
    }
}

/// The file a written path names. The rules are the elab's — `@/…` is read against the tree
/// root, a directory answers with its `default`, and a `.nix` beside no file is the output of
/// the `.nxl` the compiler reads. What an editor adds is which files exist: the buffers it
/// holds come first, and the disk answers where it holds none.
fn target_of(from: &Path, written: &str, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    nxl_elab::resolve::locate(from, written, exists)
}

/// The declaration a name at an offset resolves to: a binding in scope, a declaration's own
/// name, or an option a module declares. The requests and the reference scan share it, so a
/// name in the answer to one is a name in the other.
fn resolve(compiled: &Compiled, path: &Path, text: &str, offset: u32, name: &str) -> Option<Span> {
    origin_at(compiled, path, offset)
        .map(|(span, _)| span)
        .or_else(|| {
            let chain = chain_at(text, offset).unwrap_or_else(|| name.to_string());
            declared_option(compiled, &chain)
        })
}

/// The declaration a read at this offset resolved to, as elaboration recorded it.
///
/// Elaboration resolves a name once, with the whole scope stack in front of it; a table of
/// those answers is the same rule the visibility walk applies, kept by the pass that owns it.
/// The narrowest read wins, so a field inside a larger expression is the one that answers.
pub(crate) fn origin_at(
    compiled: &Compiled,
    path: &Path,
    offset: u32,
) -> Option<(Span, nxl_elab::BindingKind)> {
    compiled
        .resolutions
        .iter()
        .filter(|(read, _, _)| read.file() == path && read.start <= offset && offset <= read.end)
        .min_by_key(|(read, _, _)| read.end.saturating_sub(read.start))
        .map(|(_, origin, kind)| (origin.clone(), *kind))
}
