//! The language server: an editor sends text and positions, the compiler answers.
//!
//! Every answer comes from the passes the commands already use. A publish carries what
//! `nxl_driver::compile_text` reports, a formatting request carries `nxl_fmt::format`, a code
//! action carries one diagnostic's `fixes`, and a hover reads the type elaboration already
//! recorded on the node. Nothing here builds a tree of its own, and nothing is kept between
//! requests except the text the editor last sent and the compile of it.
//!
//! Granularity is one file per request and the whole file at that: elaboration is not
//! incremental, and at this size it does not need to be. The trade is that a request during a
//! long edit costs a full compile, and the gain is that no cache can disagree with the
//! compiler.

mod completion;
mod convert;
mod documents;
mod folding;
mod hover;
mod navigation;
mod rename;
mod symbols;
mod tokens;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::{
    CodeActionKind, CodeActionOptions, CodeActionOrCommand, CodeActionParams,
    CodeActionProviderCapability, CompletionOptions, Diagnostic as LspDiagnostic,
    DiagnosticSeverity, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DocumentFormattingParams, DocumentSymbolParams,
    DocumentSymbolResponse, DocumentSymbolResponse as SymbolResponse, Hover, HoverContents,
    HoverProviderCapability, InitializeParams, Location, MarkupContent, MarkupKind, OneOf,
    Position, PublishDiagnosticsParams, Range, SemanticTokensParams, ServerCapabilities,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit, Url,
};
use nxl_diagnostics::Diagnostic as Report;
use nxl_driver::Compiled;
use nxl_elab::resolve::ModuleTable;

use convert::View;
use documents::Documents;

/// The error a session ends with.
pub type Failure = Box<dyn Error + Send + Sync>;

/// Serves one editor over stdin and stdout until it exits.
pub fn run_stdio() -> Result<(), Failure> {
    let (connection, io_threads) = Connection::stdio();
    let root = handshake(&connection)?;
    // `@/…` in an import is read relative to the process's working directory, which is what
    // `nxl check` relies on when it is run from the tree root. An editor starts the server
    // wherever it likes, so the workspace root becomes that directory for the duration.
    if let Some(root) = &root {
        std::env::set_current_dir(root)?;
    }
    serve(connection, root)?;
    io_threads.join()?;
    Ok(())
}

/// The handshake and then the loop, leaving the process's directory alone. A test drives both
/// ends of an in-memory connection through this, and two tests may run at once.
pub fn run(connection: Connection) -> Result<(), Failure> {
    let root = handshake(&connection)?;
    serve(connection, root)
}

/// Answers the initialize request and returns the workspace root it names.
fn handshake(connection: &Connection) -> Result<Option<PathBuf>, Failure> {
    let capabilities = serde_json::to_value(capabilities())?;
    let params: InitializeParams = serde_json::from_value(connection.initialize(capabilities)?)?;
    Ok(root_of(&params))
}

fn serve(connection: Connection, root: Option<PathBuf>) -> Result<(), Failure> {
    let modules = module_table(root.as_deref());
    Server {
        connection,
        root,
        documents: Documents::default(),
        modules,
        published: BTreeSet::new(),
        reports: BTreeMap::new(),
        compiled: BTreeMap::new(),
    }
    .main_loop()
}

/// The files the tree holds, as the modules an import may name. `nxl check` walks the tree and
/// hands the walk to every compile, so a reference is typed against the module it names rather
/// than matched by spelling later; the server reads a file at a time and needs the same set to
/// answer the same way. A file the editor opens that the walk did not see is added as it opens.
fn module_table(root: Option<&Path>) -> ModuleTable {
    let mut modules = ModuleTable::new();
    if let Some(root) = root {
        modules.register_all(nxl_driver::collect(&[root.to_path_buf()]));
    }
    modules
}

fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        // Every change carries the whole file, so no edit has to be replayed against text the
        // server would otherwise have to trust.
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        document_formatting_provider: Some(OneOf::Left(true)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        document_highlight_provider: Some(OneOf::Left(true)),
        folding_range_provider: Some(lsp_types::FoldingRangeProviderCapability::Simple(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(lsp_types::RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: lsp_types::WorkDoneProgressOptions::default(),
        })),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec![".".to_string()]),
            ..CompletionOptions::default()
        }),
        document_symbol_provider: Some(OneOf::Left(true)),
        semantic_tokens_provider: Some(tokens::capabilities()),
        code_action_provider: Some(CodeActionProviderCapability::Options(CodeActionOptions {
            code_action_kinds: Some(vec![CodeActionKind::QUICKFIX]),
            ..CodeActionOptions::default()
        })),
        ..ServerCapabilities::default()
    }
}

/// The directory the editor calls the workspace root. Editors still send the older
/// `rootUri`, so both are read.
#[allow(deprecated)]
fn root_of(params: &InitializeParams) -> Option<PathBuf> {
    params
        .root_uri
        .as_ref()
        .and_then(|uri| uri.to_file_path().ok())
        .or_else(|| {
            params
                .workspace_folders
                .as_ref()?
                .first()?
                .uri
                .to_file_path()
                .ok()
        })
}

fn path_of(uri: &Url) -> Option<PathBuf> {
    uri.to_file_path().ok()
}

struct Server {
    connection: Connection,
    /// The directory the editor calls the workspace root, which a workspace request searches.
    root: Option<PathBuf>,
    documents: Documents,
    /// Which files under the root are modules an import may name, so a compile sees the same
    /// file set `nxl check` does.
    modules: ModuleTable,
    /// The files the last publish carried diagnostics for, so a file that no longer reports
    /// one has its diagnostics cleared instead of keeping the previous run's.
    published: BTreeSet<PathBuf>,
    /// The reports of the last compile, by file, which a code action reads the fixes out of.
    reports: BTreeMap<PathBuf, Vec<Report>>,
    /// The last compile of each file, which hover and the symbol list read.
    compiled: BTreeMap<PathBuf, Compiled>,
}

impl Server {
    fn main_loop(mut self) -> Result<(), Failure> {
        loop {
            let message = match self.connection.receiver.recv() {
                Ok(message) => message,
                // The editor closed the pipe without saying goodbye.
                Err(_) => return Ok(()),
            };
            match message {
                Message::Request(request) => {
                    if self.connection.handle_shutdown(&request)? {
                        return Ok(());
                    }
                    self.request(request)?;
                }
                Message::Notification(notification) => self.notification(notification)?,
                Message::Response(_) => {}
            }
        }
    }

    fn request(&mut self, request: Request) -> Result<(), Failure> {
        match request.method.as_str() {
            "textDocument/formatting" => {
                let Some(params) = self.params::<DocumentFormattingParams>(&request)? else {
                    return Ok(());
                };
                let edits = self.formatting(&params);
                self.respond(request.id, edits)
            }
            "textDocument/codeAction" => {
                let Some(params) = self.params::<CodeActionParams>(&request)? else {
                    return Ok(());
                };
                let actions = self.code_actions(&params);
                self.respond(request.id, actions)
            }
            "textDocument/hover" => {
                let Some(params) = self.params::<lsp_types::HoverParams>(&request)? else {
                    return Ok(());
                };
                let hover = self.hover(&params);
                self.respond(request.id, hover)
            }
            "textDocument/documentSymbol" => {
                let Some(params) = self.params::<DocumentSymbolParams>(&request)? else {
                    return Ok(());
                };
                let symbols = self.symbols(&params);
                self.respond(request.id, symbols)
            }
            "textDocument/definition" => {
                let Some(params) = self.params::<lsp_types::GotoDefinitionParams>(&request)? else {
                    return Ok(());
                };
                let definition = self.definition(&params);
                self.respond(request.id, definition)
            }
            "textDocument/references" => {
                let Some(params) = self.params::<lsp_types::ReferenceParams>(&request)? else {
                    return Ok(());
                };
                let references = self.references(&params);
                self.respond(request.id, references)
            }
            "textDocument/foldingRange" => {
                let Some(params) = self.params::<lsp_types::FoldingRangeParams>(&request)? else {
                    return Ok(());
                };
                let ranges = self.folding(&params);
                self.respond(request.id, ranges)
            }
            "textDocument/documentHighlight" => {
                let Some(params) = self.params::<lsp_types::DocumentHighlightParams>(&request)?
                else {
                    return Ok(());
                };
                let highlights = self.highlights(&params);
                self.respond(request.id, highlights)
            }
            "textDocument/rename" => {
                let Some(params) = self.params::<lsp_types::RenameParams>(&request)? else {
                    return Ok(());
                };
                match self.rename(&params) {
                    Ok(edit) => self.respond(request.id, edit),
                    Err(message) => self.fail(request.id, message),
                }
            }
            "textDocument/prepareRename" => {
                let Some(params) =
                    self.params::<lsp_types::TextDocumentPositionParams>(&request)?
                else {
                    return Ok(());
                };
                match self.prepare_rename(&params) {
                    Ok(response) => self.respond(request.id, response),
                    Err(message) => self.fail(request.id, message),
                }
            }
            "workspace/symbol" => {
                let Some(params) = self.params::<lsp_types::WorkspaceSymbolParams>(&request)?
                else {
                    return Ok(());
                };
                let symbols = self.workspace_symbols(&params);
                self.respond(request.id, symbols)
            }
            "textDocument/completion" => {
                let Some(params) = self.params::<lsp_types::CompletionParams>(&request)? else {
                    return Ok(());
                };
                let completions = self.completions(&params);
                self.respond(request.id, completions)
            }
            "textDocument/semanticTokens/full" => {
                let Some(params) = self.params::<SemanticTokensParams>(&request)? else {
                    return Ok(());
                };
                let tokens = self.tokens(&params);
                self.respond(request.id, tokens)
            }
            method => {
                let response = Response::new_err(
                    request.id,
                    ErrorCode::MethodNotFound as i32,
                    format!("nxl does not answer {method}"),
                );
                self.send(Message::Response(response))
            }
        }
    }

    fn notification(&mut self, notification: Notification) -> Result<(), Failure> {
        match notification.method.as_str() {
            "textDocument/didOpen" => {
                let params: DidOpenTextDocumentParams =
                    serde_json::from_value(notification.params)?;
                let Some(path) = path_of(&params.text_document.uri) else {
                    return Ok(());
                };
                self.documents.open(
                    path.clone(),
                    params.text_document.text,
                    params.text_document.version,
                );
                // A file the handshake's walk did not see is a module from the moment it is
                // opened, so the files that name it type the reference.
                if self.modules.id_of(&path).is_none() {
                    self.modules.register(path.clone());
                }
                self.compile(&path)
            }
            "textDocument/didChange" => {
                let params: DidChangeTextDocumentParams =
                    serde_json::from_value(notification.params)?;
                let Some(path) = path_of(&params.text_document.uri) else {
                    return Ok(());
                };
                let Some(change) = params.content_changes.into_iter().next_back() else {
                    return Ok(());
                };
                // A full-sync client sends one change holding the whole document. A ranged one
                // would have to be replayed against the text we hold, which this server
                // declares it does not do.
                if change.range.is_some() {
                    return self
                        .log("nxl: a ranged change arrived; this server takes the whole file");
                }
                self.documents
                    .open(path.clone(), change.text, params.text_document.version);
                self.compile(&path)
            }
            "textDocument/didClose" => {
                let params: DidCloseTextDocumentParams =
                    serde_json::from_value(notification.params)?;
                let Some(path) = path_of(&params.text_document.uri) else {
                    return Ok(());
                };
                self.documents.close(&path);
                self.reports.remove(&path);
                self.compiled.remove(&path);
                self.publish(&path, Vec::new())
            }
            _ => Ok(()),
        }
    }

    /// Compiles one file and publishes what every file it names now reports.
    fn compile(&mut self, path: &Path) -> Result<(), Failure> {
        let Some(text) = self.documents.text(path).map(str::to_string) else {
            return Ok(());
        };
        // A panic in a pass would take the editor's server with it, so it becomes one
        // diagnostic on the file being edited.
        let compiled = catch_unwind(AssertUnwindSafe(|| {
            nxl_driver::compile_text_in(
                path,
                &text,
                None,
                &self.documents,
                &self.modules,
                &nxl_driver::Declared::default(),
            )
        }));
        let compiled = match compiled {
            Ok(compiled) => compiled,
            Err(payload) => {
                let message = format!(
                    "nxl: the compiler stopped here: {}",
                    panic_message(payload.as_ref())
                );
                self.log(&message)?;
                return self.publish_groups(BTreeMap::from([(
                    path.to_path_buf(),
                    vec![plain(&message)],
                )]));
            }
        };
        let mut by_file: BTreeMap<PathBuf, Vec<Report>> = BTreeMap::new();
        for report in &compiled.diagnostics {
            by_file
                .entry(report.span.file().to_path_buf())
                .or_default()
                .push(report.clone());
        }
        let mut groups: BTreeMap<PathBuf, Vec<LspDiagnostic>> = BTreeMap::new();
        for (file, reports) in &by_file {
            let Some(text) = self.text_of(file) else {
                continue;
            };
            let view = View::new(file, &text);
            groups.insert(
                file.clone(),
                reports
                    .iter()
                    .map(|report| view.diagnostic(report))
                    .collect(),
            );
        }
        // The file that was compiled is published even when it reports nothing: an empty list
        // is what clears what the previous edit put in the editor.
        groups.entry(path.to_path_buf()).or_default();
        // What a repeated code action needs to find a fix in a file this compile did not
        // touch is the reports of that file's own compile, so replacing the entries this
        // compile covers and keeping the rest is what makes both requests work.
        self.reports.retain(|file, _| !by_file.contains_key(file));
        self.reports.extend(by_file);
        self.compiled.insert(path.to_path_buf(), compiled);
        self.publish_groups(groups)
    }

    fn formatting(&self, params: &DocumentFormattingParams) -> Option<Vec<TextEdit>> {
        let path = path_of(&params.text_document.uri)?;
        let text = self.text_of(&path)?;
        let formatted = nxl_fmt::format(&text);
        // The formatter keeps every other byte, so a file already indented needs no edit.
        if formatted == text {
            return None;
        }
        let view = View::new(&path, &text);
        Some(vec![TextEdit {
            range: Range::new(view.position(0), view.position(text.len() as u32)),
            new_text: formatted,
        }])
    }

    fn code_actions(&self, params: &CodeActionParams) -> Vec<CodeActionOrCommand> {
        let Some(path) = path_of(&params.text_document.uri) else {
            return Vec::new();
        };
        let Some(text) = self.text_of(&path) else {
            return Vec::new();
        };
        let view = View::new(&path, &text);
        self.reports
            .get(&path)
            .into_iter()
            .flatten()
            .filter(|report| intersects(&view.range(&report.span), &params.range))
            .filter_map(|report| view.code_action(report))
            .map(CodeActionOrCommand::CodeAction)
            .collect()
    }

    fn hover(&self, params: &lsp_types::HoverParams) -> Option<Hover> {
        let position = &params.text_document_position_params;
        let path = path_of(&position.text_document.uri)?;
        let text = self.text_of(&path)?;
        let view = View::new(&path, &text);
        let offset = view.offset(position.position);
        let compiled = self.compiled.get(&path)?;
        let text = hover::at(compiled, &path, offset)?;
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: text,
            }),
            range: None,
        })
    }

    /// Every symbol the workspace declares whose name contains the query, which an editor's
    /// "go to symbol in workspace" lists.
    ///
    /// The search reads the files on disk: a tree of this size parses in a few tens of
    /// milliseconds, and a cache would answer with a file the editor has since edited.
    fn workspace_symbols(
        &self,
        params: &lsp_types::WorkspaceSymbolParams,
    ) -> Vec<lsp_types::SymbolInformation> {
        let Some(root) = &self.root else {
            return Vec::new();
        };
        let query = params.query.to_lowercase();
        let mut found = Vec::new();
        for path in nxl_driver::collect(&[root.clone()]) {
            if found.len() >= WORKSPACE_SYMBOL_LIMIT {
                break;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let parsed = nxl_syntax::parse(&text);
            let file = nxl_syntax::lower(parsed.syntax(), Arc::new(path.clone())).file;
            let view = View::new(&path, &text);
            let Ok(uri) = Url::from_file_path(convert::absolute(&path)) else {
                continue;
            };
            flatten(&symbols::of(&file, &view), None, &uri, &query, &mut found);
        }
        found.truncate(WORKSPACE_SYMBOL_LIMIT);
        found
    }

    /// The lines an editor can fold: the file's items, a body's items, and the strings that
    /// run over several lines.
    fn folding(
        &self,
        params: &lsp_types::FoldingRangeParams,
    ) -> Option<Vec<lsp_types::FoldingRange>> {
        let path = path_of(&params.text_document.uri)?;
        let text = self.text_of(&path)?;
        let view = View::new(&path, &text);
        let compiled = self.compiled.get(&path)?;
        Some(folding::of(&compiled.file, &text, &view))
    }

    fn symbols(&self, params: &DocumentSymbolParams) -> Option<SymbolResponse> {
        let path = path_of(&params.text_document.uri)?;
        let text = self.text_of(&path)?;
        let view = View::new(&path, &text);
        let compiled = self.compiled.get(&path)?;
        Some(DocumentSymbolResponse::Nested(symbols::of(
            &compiled.file,
            &view,
        )))
    }

    fn tokens(&self, params: &SemanticTokensParams) -> Option<lsp_types::SemanticTokens> {
        let path = path_of(&params.text_document.uri)?;
        let text = self.text_of(&path)?;
        let view = View::new(&path, &text);
        Some(tokens::of(&text, &view))
    }

    /// The text a file has: the editor's if it is open, the disk's otherwise.
    pub(crate) fn text_of(&self, path: &Path) -> Option<String> {
        match self.documents.text(path) {
            Some(text) => Some(text.to_string()),
            None => std::fs::read_to_string(path).ok(),
        }
    }

    fn publish_groups(
        &mut self,
        groups: BTreeMap<PathBuf, Vec<LspDiagnostic>>,
    ) -> Result<(), Failure> {
        for (path, diagnostics) in &groups {
            self.publish(path, diagnostics.clone())?;
        }
        let stale: Vec<PathBuf> = self
            .published
            .iter()
            .filter(|path| !groups.contains_key(*path))
            .cloned()
            .collect();
        for path in stale {
            self.reports.remove(&path);
            self.publish(&path, Vec::new())?;
        }
        Ok(())
    }

    fn publish(&mut self, path: &Path, diagnostics: Vec<LspDiagnostic>) -> Result<(), Failure> {
        let Ok(uri) = Url::from_file_path(convert::absolute(path)) else {
            return Ok(());
        };
        if diagnostics.is_empty() {
            self.published.remove(path);
        } else {
            self.published.insert(path.to_path_buf());
        }
        let params = PublishDiagnosticsParams {
            uri,
            diagnostics,
            version: self.documents.version(path),
        };
        self.send(Message::Notification(Notification::new(
            "textDocument/publishDiagnostics".to_string(),
            params,
        )))
    }

    /// The parameters, or `None` after telling the client they were unusable.
    fn params<T: serde::de::DeserializeOwned>(
        &self,
        request: &Request,
    ) -> Result<Option<T>, Failure> {
        match serde_json::from_value(request.params.clone()) {
            Ok(params) => Ok(Some(params)),
            Err(error) => {
                let response = Response::new_err(
                    request.id.clone(),
                    ErrorCode::InvalidParams as i32,
                    error.to_string(),
                );
                self.send(Message::Response(response))?;
                Ok(None)
            }
        }
    }

    /// A request the server refuses, with the reason an editor shows next to the cursor.
    fn fail(&self, id: RequestId, message: String) -> Result<(), Failure> {
        self.send(Message::Response(Response::new_err(
            id,
            ErrorCode::RequestFailed as i32,
            message,
        )))
    }

    fn respond(&self, id: RequestId, result: impl serde::Serialize) -> Result<(), Failure> {
        self.send(Message::Response(Response::new_ok(id, result)))
    }

    fn log(&self, message: &str) -> Result<(), Failure> {
        let params = lsp_types::LogMessageParams {
            typ: lsp_types::MessageType::ERROR,
            message: message.to_string(),
        };
        self.send(Message::Notification(Notification::new(
            "window/logMessage".to_string(),
            params,
        )))
    }

    fn send(&self, message: Message) -> Result<(), Failure> {
        self.connection.sender.send(message)?;
        Ok(())
    }
}

/// A diagnostic with no position and no code, for a failure that is the server's rather than
/// the source's.
fn plain(message: &str) -> LspDiagnostic {
    LspDiagnostic {
        range: Range::new(Position::new(0, 0), Position::new(0, 0)),
        severity: Some(DiagnosticSeverity::ERROR),
        code: None,
        code_description: None,
        source: Some("nxl".to_string()),
        message: message.to_string(),
        related_information: None,
        tags: None,
        data: None,
    }
}

/// How many symbols a workspace search returns at most. An editor's picker struggles past
/// this, and the query narrows the list as it is typed.
const WORKSPACE_SYMBOL_LIMIT: usize = 200;

/// One file's symbols and their children as the flat entries a workspace search answers with.
#[allow(deprecated)]
fn flatten(
    symbols: &[lsp_types::DocumentSymbol],
    container: Option<&str>,
    uri: &Url,
    query: &str,
    out: &mut Vec<lsp_types::SymbolInformation>,
) {
    for symbol in symbols {
        if symbol.name.to_lowercase().contains(query) {
            out.push(lsp_types::SymbolInformation {
                name: symbol.name.clone(),
                kind: symbol.kind,
                tags: None,
                deprecated: None,
                location: Location {
                    uri: uri.clone(),
                    range: symbol.range,
                },
                container_name: container.map(str::to_string),
            });
        }
        if let Some(children) = &symbol.children {
            flatten(children, Some(&symbol.name), uri, query, out);
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        text.to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic".to_string()
    }
}

fn intersects(a: &Range, b: &Range) -> bool {
    !before(&a.end, &b.start) && !before(&b.end, &a.start)
}

fn before(a: &Position, b: &Position) -> bool {
    (a.line, a.character) < (b.line, b.character)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary directory holding the files a cross-file test names.
    fn files(names: &[(&str, &str)]) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join("nxl-lsp-paths");
        std::fs::create_dir_all(&directory).expect("a directory");
        for (name, text) in names {
            std::fs::write(directory.join(name), text).expect("a file");
        }
        directory
    }

    #[test]
    fn the_tree_a_session_opens_is_the_file_set_its_compiles_read() {
        // The handshake walks the root the editor names, so a compile in the session reads the
        // same set `nxl check` walks rather than the one file it was handed.
        let directory = files(&[("one.nxl", "module(...) a {\n  emit x = 1\n}\n")]);
        std::fs::create_dir_all(directory.join("nested")).expect("a directory");
        std::fs::write(
            directory.join("nested/two.nxl"),
            "module(...) b {\n  emit y = 2\n}\n",
        )
        .expect("a file");
        let table = module_table(Some(&directory));
        assert!(table.id_of(&directory.join("one.nxl")).is_some());
        assert!(table.id_of(&directory.join("nested/two.nxl")).is_some());
        // A server started without a root has no tree to walk and compiles the file alone.
        assert!(
            module_table(None)
                .id_of(&directory.join("one.nxl"))
                .is_none()
        );
    }
}
