//! Byte offsets into the positions, ranges and actions an editor states.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use lsp_types::{
    CodeAction, CodeActionKind, Diagnostic as LspDiagnostic, DiagnosticRelatedInformation,
    DiagnosticSeverity, Location, NumberOrString, Position, Range, TextEdit, Url, WorkspaceEdit,
};
use nxl_diagnostics::{Diagnostic as Report, LineIndex, Severity, Span};

/// The path an editor names a file by: a URI has no working directory, so a target `@/…`
/// resolved to a path relative to the tree root is made absolute first.
pub fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::env::current_dir()
        .map(|root| root.join(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// One file's path, text and line table: every conversion for that file is against it.
pub struct View<'a> {
    path: &'a Path,
    text: &'a str,
    lines: LineIndex,
}

impl<'a> View<'a> {
    pub fn new(path: &'a Path, text: &'a str) -> View<'a> {
        View {
            path,
            text,
            lines: LineIndex::new(text),
        }
    }

    /// The file the view is of, which a symbol falls back to for its name.
    pub fn path(&self) -> &'a Path {
        self.path
    }

    pub fn text(&self) -> &'a str {
        self.text
    }

    pub fn position(&self, offset: u32) -> Position {
        let (line, character) = self.lines.position(self.text, offset);
        Position::new(line, character)
    }

    pub fn range(&self, span: &Span) -> Range {
        Range::new(self.position(span.start), self.position(span.end))
    }

    /// The byte offset a position names.
    pub fn offset(&self, position: Position) -> u32 {
        self.lines
            .offset(self.text, position.line, position.character)
    }

    fn uri(&self) -> Option<Url> {
        Url::from_file_path(absolute(self.path)).ok()
    }

    fn owns(&self, span: &Span) -> bool {
        span.file() == self.path
    }

    /// One report as the editor shows it.
    ///
    /// A label whose position is in another file is left out: this view carries this file's
    /// text, and a range taken from another one would be measured against the wrong line
    /// table. The message keeps the notes, because LSP gives a diagnostic one text and a note
    /// has no position of its own.
    pub fn diagnostic(&self, report: &Report) -> LspDiagnostic {
        let related: Vec<DiagnosticRelatedInformation> = match self.uri() {
            Some(uri) => report
                .labels
                .iter()
                .filter(|label| self.owns(&label.span))
                .map(|label| DiagnosticRelatedInformation {
                    location: Location {
                        uri: uri.clone(),
                        range: self.range(&label.span),
                    },
                    message: label.message.clone(),
                })
                .collect(),
            None => Vec::new(),
        };
        LspDiagnostic {
            range: self.range(&report.span),
            severity: Some(match report.severity {
                Severity::Error => DiagnosticSeverity::ERROR,
                Severity::Warning => DiagnosticSeverity::WARNING,
            }),
            code: Some(NumberOrString::String(report.number().to_string())),
            code_description: None,
            source: Some("nxl".to_string()),
            message: message(report),
            related_information: (!related.is_empty()).then_some(related),
            tags: None,
            data: None,
        }
    }

    /// The action that applies one report's fixes, or nothing when the fixes all belong to
    /// another file.
    pub fn code_action(&self, report: &Report) -> Option<CodeAction> {
        let uri = self.uri()?;
        let edits: Vec<TextEdit> = report
            .fixes
            .iter()
            .filter(|fix| self.owns(&fix.span))
            .map(|fix| TextEdit {
                range: self.range(&fix.span),
                new_text: fix.replacement.clone(),
            })
            .collect();
        if edits.is_empty() {
            return None;
        }
        Some(CodeAction {
            title: format!("Apply nxl fix ({})", report.number()),
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![self.diagnostic(report)]),
            edit: Some(WorkspaceEdit {
                changes: Some(HashMap::from([(uri, edits)])),
                ..WorkspaceEdit::default()
            }),
            ..CodeAction::default()
        })
    }
}

fn message(report: &Report) -> String {
    if report.notes.is_empty() {
        report.message.clone()
    } else {
        format!("{}\n\n{}", report.message, report.notes.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxl_diagnostics::{Code, Diagnostic};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn span(start: u32, end: u32) -> Span {
        Span::new(Arc::new(PathBuf::from("/tmp/a.nxl")), start, end)
    }

    #[test]
    fn a_span_becomes_a_range() {
        let text = "let a = 1\nlet b = 2\n";
        let view = View::new(Path::new("/tmp/a.nxl"), text);
        assert_eq!(
            view.range(&span(10, 13)),
            Range::new(Position::new(1, 0), Position::new(1, 3))
        );
    }

    #[test]
    fn the_code_and_notes_travel_with_the_message() {
        let text = "let a = 1\n";
        let view = View::new(Path::new("/tmp/a.nxl"), text);
        let report = Diagnostic::warning(Code::Merge, span(0, 1), "two values")
            .with_note("the first is here");
        let diagnostic = view.diagnostic(&report);
        assert_eq!(diagnostic.severity, Some(DiagnosticSeverity::WARNING));
        assert_eq!(
            diagnostic.code,
            Some(NumberOrString::String("E5".to_string()))
        );
        assert_eq!(diagnostic.message, "two values\n\nthe first is here");
    }

    #[test]
    fn a_relative_path_is_answered_with_an_absolute_uri() {
        // `@/…` resolves against the process's directory, so the target `locate` answers may
        // still be relative; a URI needs an absolute path.
        let view = View::new(Path::new("tree/file.nxl"), "");
        let uri = view.uri().expect("a uri");
        let path = uri.to_file_path().expect("a path");
        assert!(path.is_absolute());
        assert!(path.ends_with("tree/file.nxl"));
    }

    #[test]
    fn a_fix_becomes_a_quickfix() {
        let text = "let a = 1\n";
        let view = View::new(Path::new("/tmp/a.nxl"), text);
        let report =
            Diagnostic::error(Code::Name, span(4, 5), "not bound").with_fix(span(4, 5), "b");
        let action = view.code_action(&report).expect("the fix is in this file");
        assert_eq!(action.kind, Some(CodeActionKind::QUICKFIX));
        let edit = &action.edit.expect("an edit").changes.expect("changes");
        let edits = edit.values().next().expect("one file");
        assert_eq!(edits[0].new_text, "b");
        assert_eq!(
            edits[0].range,
            Range::new(Position::new(0, 4), Position::new(0, 5))
        );
    }
}
