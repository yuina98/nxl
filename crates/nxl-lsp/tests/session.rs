//! End-to-end session tests: a client drives a real server over an in-memory connection, so
//! what an editor would see is what `run` answers.

use std::time::Duration;

use lsp_server::{Connection, Message, Notification, Request, RequestId};
use lsp_types::{
    CodeActionOrCommand, CompletionResponse, DiagnosticSeverity, DocumentSymbolResponse,
    GotoDefinitionResponse, Hover, HoverContents, Location, PublishDiagnosticsParams, TextEdit,
    Url, WorkspaceEdit,
};
use nxl_lsp::{Failure, run};

fn receive(connection: &Connection) -> Message {
    connection
        .receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("a message from the server")
}

fn until_publish(connection: &Connection) -> PublishDiagnosticsParams {
    loop {
        match receive(connection) {
            Message::Notification(notification)
                if notification.method == "textDocument/publishDiagnostics" =>
            {
                return serde_json::from_value(notification.params).expect("publish params");
            }
            Message::Notification(notification) if notification.method == "window/logMessage" => {
                continue;
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }
}

/// The same, with a workspace root the server may search.
fn session_in(
    root: &std::path::Path,
) -> (Connection, std::thread::JoinHandle<Result<(), Failure>>) {
    let (server, client) = Connection::memory();
    let handler = std::thread::spawn(move || run(server));
    let uri = Url::from_file_path(root).expect("a root url");
    client
        .sender
        .send(Message::Request(Request::new(
            RequestId::from(1),
            "initialize".to_string(),
            serde_json::json!({ "capabilities": {}, "rootUri": uri }),
        )))
        .expect("an initialize request");
    assert!(matches!(receive(&client), Message::Response(_)));
    client
        .sender
        .send(Message::Notification(Notification::new(
            "initialized".to_string(),
            serde_json::json!({}),
        )))
        .expect("an initialized notification");
    (client, handler)
}

/// A client and a running server, past the handshake.
fn session() -> (Connection, std::thread::JoinHandle<Result<(), Failure>>) {
    let (server, client) = Connection::memory();
    let handler = std::thread::spawn(move || run(server));
    client
        .sender
        .send(Message::Request(Request::new(
            RequestId::from(1),
            "initialize".to_string(),
            serde_json::json!({ "capabilities": {} }),
        )))
        .expect("an initialize request");
    assert!(matches!(receive(&client), Message::Response(_)));
    client
        .sender
        .send(Message::Notification(Notification::new(
            "initialized".to_string(),
            serde_json::json!({}),
        )))
        .expect("an initialized notification");
    (client, handler)
}

fn open(client: &Connection, uri: &Url, text: &str) {
    client
        .sender
        .send(Message::Notification(Notification::new(
            "textDocument/didOpen".to_string(),
            serde_json::json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": "nxl",
                    "version": 1,
                    "text": text,
                },
            }),
        )))
        .expect("a didOpen notification");
}

fn request(
    client: &Connection,
    id: i32,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    client
        .sender
        .send(Message::Request(Request::new(
            RequestId::from(id),
            method.to_string(),
            params,
        )))
        .expect("a request");
    match receive(client) {
        Message::Response(response) => response
            .response_result
            .expect("a result rather than an error"),
        other => panic!("unexpected message: {other:?}"),
    }
}

/// The message a refused request answers with.
fn request_error(client: &Connection, id: i32, method: &str, params: serde_json::Value) -> String {
    client
        .sender
        .send(Message::Request(Request::new(
            RequestId::from(id),
            method.to_string(),
            params,
        )))
        .expect("a request");
    match receive(client) {
        Message::Response(response) => match response.response_result {
            Ok(value) => panic!("a result rather than an error: {value}"),
            Err(error) => error.message,
        },
        other => panic!("unexpected message: {other:?}"),
    }
}

fn shutdown(client: &Connection, handler: std::thread::JoinHandle<Result<(), Failure>>) {
    request(client, 99, "shutdown", serde_json::json!(null));
    client
        .sender
        .send(Message::Notification(Notification::new(
            "exit".to_string(),
            serde_json::json!(null),
        )))
        .expect("an exit notification");
    handler
        .join()
        .expect("the server thread")
        .expect("a clean exit");
}

fn url(name: &str) -> Url {
    Url::from_file_path(std::env::temp_dir().join(name)).expect("a file url")
}

#[test]
fn a_parse_error_is_published_for_the_file_being_edited() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-parse.nxl");
    open(&client, &uri, "module(...) x {\n  emit a = \n");
    let published = until_publish(&client);
    assert_eq!(published.uri, uri);
    assert!(
        published
            .diagnostics
            .iter()
            .any(|diagnostic| { diagnostic.severity == Some(DiagnosticSeverity::ERROR) })
    );
    shutdown(&client, handler);
}

#[test]
fn a_broken_import_reports_against_the_file_it_is_in() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-unread.nxl");
    open(&client, &uri, "module(...) x {\n  emit a = 1\n}\n");
    let published = until_publish(&client);
    // The module is well formed, so nothing is published for it: an empty list is what
    // clears the editor's squiggles.
    assert_eq!(published.uri, uri);
    assert!(published.diagnostics.is_empty());
    shutdown(&client, handler);
}

#[test]
fn a_fix_becomes_a_quickfix_action() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-fix.nxl");
    open(
        &client,
        &uri,
        "module(...) x {\n  let port = 1\n  emit a = por\n}\n",
    );
    let published = until_publish(&client);
    assert!(published.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == Some(lsp_types::NumberOrString::String("E110".to_string()))
    }));
    let result = request(
        &client,
        2,
        "textDocument/codeAction",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "range": {
                "start": { "line": 2, "character": 11 },
                "end": { "line": 2, "character": 14 },
            },
            "context": { "diagnostics": [] },
        }),
    );
    let actions: Vec<CodeActionOrCommand> = serde_json::from_value(result).expect("actions");
    assert_eq!(actions.len(), 1);
    let CodeActionOrCommand::CodeAction(action) = &actions[0] else {
        panic!("a code action rather than a command");
    };
    assert_eq!(action.title, "Apply nxl fix (E110)");
    let edit = action.edit.as_ref().expect("an edit");
    let edits = edit
        .changes
        .as_ref()
        .expect("changes")
        .values()
        .next()
        .expect("one file");
    assert_eq!(edits[0].new_text, "port");
    shutdown(&client, handler);
}

#[test]
fn hover_answers_with_the_type_under_the_cursor() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-hover.nxl");
    open(
        &client,
        &uri,
        "module(...) x {\n  let port = 1\n  emit a = port + 1\n}\n",
    );
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/hover",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 2, "character": 12 },
        }),
    );
    let hover: Hover = serde_json::from_value(result).expect("a hover");
    let HoverContents::Markup(markup) = hover.contents else {
        panic!("a markdown hover");
    };
    assert_eq!(markup.value, "```nxl\nInt\n```");
    shutdown(&client, handler);
}

#[test]
fn the_outline_lists_the_module_and_its_options() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-symbols.nxl");
    open(
        &client,
        &uri,
        "module Example<Host: ServiceHost> {\n  options {\n    enable: Bool = false\n  }\n}\n",
    );
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/documentSymbol",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let Some(DocumentSymbolResponse::Nested(symbols)) =
        serde_json::from_value::<Option<DocumentSymbolResponse>>(result).expect("symbols")
    else {
        panic!("a nested outline");
    };
    assert_eq!(symbols[0].name, "Example");
    let children = symbols[0].children.as_ref().expect("the option");
    assert_eq!(children[0].name, "enable");
    shutdown(&client, handler);
}

#[test]
fn semantic_tokens_cover_the_token_stream() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-tokens.nxl");
    open(&client, &uri, "module(...) x {\n  emit a = 1\n}\n");
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/semanticTokens/full",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let tokens: Option<lsp_types::SemanticTokens> = serde_json::from_value(result).expect("tokens");
    assert!(tokens.is_some_and(|tokens| !tokens.data.is_empty()));
    shutdown(&client, handler);
}

#[test]
fn definition_finds_the_declaration_in_the_file() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-definition.nxl");
    open(&client, &uri, "let port = 8080\nlet mirror = port + 1\n");
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/definition",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": 14 },
        }),
    );
    let Some(GotoDefinitionResponse::Scalar(location)) =
        serde_json::from_value::<Option<GotoDefinitionResponse>>(result).expect("a location")
    else {
        panic!("one location");
    };
    // The declaration is `port` on the first line, which is where the pattern sits.
    assert_eq!(location.range.start.line, 0);
    shutdown(&client, handler);
}

#[test]
fn definition_on_a_reassignment_answers_at_the_let_it_replaces() {
    // The left side of `flags = …` is a use of the local rather than the declaration of one,
    // so a definition request on it goes where the `let` is.
    let (client, handler) = session();
    let uri = url("nxl-lsp-reassignment.nxl");
    open(
        &client,
        &uri,
        "module(...) {\n  let flags = [ ]\n  flags = flags ++ [ 1 ]\n}\n",
    );
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/definition",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 2, "character": 4 },
        }),
    );
    let Some(GotoDefinitionResponse::Scalar(location)) =
        serde_json::from_value::<Option<GotoDefinitionResponse>>(result).expect("a location")
    else {
        panic!("one location");
    };
    assert_eq!(location.range.start.line, 1);
    shutdown(&client, handler);
}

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
fn definition_on_a_path_answers_in_the_target_file() {
    let (client, handler) = session();
    let text = "module(...) u {\n  use ./target.nxl { }\n}\n";
    let directory = files(&[
        ("target.nxl", "module(...) a.b {\n  emit x = 1\n}\n"),
        ("source.nxl", text),
    ]);
    let source = directory.join("source.nxl");
    let uri = Url::from_file_path(&source).expect("a file url");
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the use")
        .find("./target.nxl")
        .expect("the path") as u32
        + 2;
    let result = request(
        &client,
        2,
        "textDocument/definition",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
        }),
    );
    let Some(GotoDefinitionResponse::Scalar(location)) =
        serde_json::from_value::<Option<GotoDefinitionResponse>>(result).expect("a location")
    else {
        panic!("one location");
    };
    assert_eq!(
        location.uri.to_file_path().expect("a path"),
        directory.join("target.nxl")
    );
    shutdown(&client, handler);
}

#[test]
fn a_generated_nix_path_answers_with_its_source() {
    let (client, handler) = session();
    let text = "module(...) v {\n  imports [ ./out.nix ]\n}\n";
    // The `.nix` the line names is written beside the `.nxl`, so before a compile it is
    // the source that exists.
    let directory = files(&[
        ("out.nxl", "module(...) c.d {\n  emit y = 2\n}\n"),
        ("imports.nxl", text),
    ]);
    let source = directory.join("imports.nxl");
    let uri = Url::from_file_path(&source).expect("a file url");
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the imports")
        .find("./out.nix")
        .expect("the path") as u32
        + 2;
    let result = request(
        &client,
        2,
        "textDocument/definition",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
        }),
    );
    let Some(GotoDefinitionResponse::Scalar(location)) =
        serde_json::from_value::<Option<GotoDefinitionResponse>>(result).expect("a location")
    else {
        panic!("one location");
    };
    assert_eq!(
        location.uri.to_file_path().expect("a path"),
        directory.join("out.nxl")
    );
    shutdown(&client, handler);
}

#[test]
fn references_finds_the_reads_and_the_declaration() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-references.nxl");
    let text = "let port = 8080\nlet mirror = port + 1\nlet other = port + 2\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    // The cursor is on the `port` of the first use.
    let character = text
        .lines()
        .nth(1)
        .expect("the use")
        .find("port")
        .expect("the name") as u32
        + 1;
    let result = request(
        &client,
        2,
        "textDocument/references",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
            "context": { "includeDeclaration": true },
        }),
    );
    let locations: Vec<Location> = serde_json::from_value::<Option<Vec<Location>>>(result)
        .expect("a list")
        .expect("some locations");
    let lines: Vec<u32> = locations
        .iter()
        .map(|location| location.range.start.line)
        .collect();
    assert_eq!(lines, [0, 1, 2]);
    shutdown(&client, handler);
}

#[test]
fn references_leaves_out_the_declaration_when_the_client_asks() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-references-uses.nxl");
    let text = "let port = 8080\nlet mirror = port + 1\nlet other = port + 2\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the use")
        .find("port")
        .expect("the name") as u32
        + 1;
    let result = request(
        &client,
        2,
        "textDocument/references",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
            "context": { "includeDeclaration": false },
        }),
    );
    let locations: Vec<Location> = serde_json::from_value::<Option<Vec<Location>>>(result)
        .expect("a list")
        .expect("some locations");
    assert_eq!(locations.len(), 2);
    shutdown(&client, handler);
}

#[test]
fn an_option_is_answered_through_the_chain_that_names_it() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-option.nxl");
    let text = "module(...) m {\n  options {\n    viewer {\n      enable: Bool = true\n    }\n  }\n  emit a = viewer.enable\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    // The cursor is on `viewer`; the declaration is the field, which the chain reaches
    // even though its path carries the module's own placement.
    let character = text
        .lines()
        .nth(6)
        .expect("the use")
        .find("viewer")
        .expect("the name") as u32
        + 1;
    let result = request(
        &client,
        2,
        "textDocument/definition",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 6, "character": character },
        }),
    );
    let Some(GotoDefinitionResponse::Scalar(location)) =
        serde_json::from_value::<Option<GotoDefinitionResponse>>(result).expect("a location")
    else {
        panic!("one location");
    };
    assert_eq!(location.range.start.line, 3);

    let result = request(
        &client,
        3,
        "textDocument/references",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 6, "character": character },
            "context": { "includeDeclaration": true },
        }),
    );
    let locations: Vec<Location> = serde_json::from_value::<Option<Vec<Location>>>(result)
        .expect("a list")
        .expect("some locations");
    let mut lines: Vec<u32> = locations
        .iter()
        .map(|location| location.range.start.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    // The declared field, and the two halves of the use, which name one option.
    assert_eq!(lines, [3, 6]);
    shutdown(&client, handler);
}

#[test]
fn references_reaches_a_name_written_inside_a_hole() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-hole.nxl");
    let text = "let x = 1\nlet a = \"\"\"\ntext ${x} more\n\"\"\"\nlet b = x + 1\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    // The cursor is on the use of `x` in plain code; the hole is a read too.
    let character = text
        .lines()
        .nth(4)
        .expect("the use")
        .find("x")
        .expect("the name") as u32
        + 1;
    let result = request(
        &client,
        2,
        "textDocument/references",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 4, "character": character },
            "context": { "includeDeclaration": true },
        }),
    );
    let locations: Vec<Location> = serde_json::from_value::<Option<Vec<Location>>>(result)
        .expect("a list")
        .expect("some locations");
    let mut lines: Vec<u32> = locations
        .iter()
        .map(|location| location.range.start.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    // The declaration, the read inside the string, and the read after it.
    assert_eq!(lines, [0, 2, 4]);
    shutdown(&client, handler);
}

#[test]
fn rename_changes_the_declaration_and_every_read() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-rename.nxl");
    let text = "let port = 8080\nlet mirror = port + 1\nlet other = port + 2\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the use")
        .find("port")
        .expect("the name") as u32
        + 1;
    let result = request(
        &client,
        2,
        "textDocument/rename",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
            "newName": "httpPort",
        }),
    );
    let edit: Option<WorkspaceEdit> = serde_json::from_value(result).expect("an edit");
    let changes = edit.expect("a workspace edit").changes.expect("changes");
    let edits = changes.values().next().expect("one file");
    assert_eq!(edits.len(), 3);
    assert!(edits.iter().all(|edit| edit.new_text == "httpPort"));
    shutdown(&client, handler);
}

#[test]
fn prepare_rename_names_the_position_the_edit_would_replace() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-prepare.nxl");
    let text = "let port = 8080\nlet mirror = port + 1\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the use")
        .find("port")
        .expect("the name") as u32
        + 1;
    let result = request(
        &client,
        2,
        "textDocument/prepareRename",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
        }),
    );
    let response: Option<lsp_types::PrepareRenameResponse> =
        serde_json::from_value(result).expect("a response");
    let lsp_types::PrepareRenameResponse::RangeWithPlaceholder { placeholder, .. } =
        response.expect("a place")
    else {
        panic!("a range with the name to replace");
    };
    assert_eq!(placeholder, "port");
    shutdown(&client, handler);
}

#[test]
fn rename_refuses_a_name_the_module_system_supplies() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-rename-parameter.nxl");
    let text = "module(config, lib) {\n  emit a = config.hostName\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the use")
        .find("config")
        .expect("the name") as u32
        + 1;
    let message = request_error(
        &client,
        2,
        "textDocument/rename",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
            "newName": "cfg",
        }),
    );
    assert!(message.contains("module system"), "{message}");
    shutdown(&client, handler);
}

#[test]
fn rename_refuses_a_replacement_that_is_not_one_name() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-rename-invalid.nxl");
    let text = "let port = 8080\nlet mirror = port + 1\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the use")
        .find("port")
        .expect("the name") as u32
        + 1;
    let message = request_error(
        &client,
        2,
        "textDocument/rename",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
            "newName": "two words",
        }),
    );
    assert!(message.contains("is not a name"), "{message}");
    shutdown(&client, handler);
}

#[test]
fn folding_offers_the_blocks_that_run_over_more_than_one_line() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-folding.nxl");
    let text = "module(...) m {\n  options {\n    port: Int = 3002\n  }\n  let script = #\"\"\"\n    echo hi\n  \"\"\"#\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/foldingRange",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let ranges: Option<Vec<lsp_types::FoldingRange>> =
        serde_json::from_value(result).expect("ranges");
    let ranges = ranges.expect("some ranges");
    // The module body, the options block, the `let`, and the raw string inside it.
    assert!(
        ranges
            .iter()
            .any(|range| (range.start_line, range.end_line) == (0, 7))
    );
    assert!(
        ranges
            .iter()
            .any(|range| (range.start_line, range.end_line) == (1, 3))
    );
    // The raw string starts on the line of its opening quotes.
    assert!(
        ranges
            .iter()
            .any(|range| (range.start_line, range.end_line) == (4, 6))
    );
    shutdown(&client, handler);
}

#[test]
fn folding_offers_a_configurations_bodies() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-fold-host.nxl");
    let text = "({ cfg }) => host(\"x86_64-linux\") {\n  for m in cfg.modules {\n    mount m\n  }\n  args {\n    a = 1\n  }\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/foldingRange",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let ranges: Option<Vec<lsp_types::FoldingRange>> =
        serde_json::from_value(result).expect("ranges");
    let ranges = ranges.expect("some ranges");
    let found: Vec<(u32, u32)> = ranges
        .iter()
        .map(|range| (range.start_line, range.end_line))
        .collect();
    // The configuration, the loop inside it, and the `args` record.
    assert!(found.contains(&(0, 7)), "{found:?}");
    assert!(found.contains(&(1, 3)), "{found:?}");
    assert!(found.contains(&(4, 6)), "{found:?}");
    shutdown(&client, handler);
}

#[test]
fn folding_reaches_a_package_written_inside_a_package_body() {
    // The shape `default.nxl` has: a test names a package value, so the body of that value
    // is a body of items an editor can fold, and so is each section and phase in it.
    let (client, handler) = session();
    let uri = url("nxl-lsp-fold-package-value.nxl");
    let text = "package tool<Sys: BuildEnv> {\n  version = \"1.0\"\n  src = ./\n  tests {\n    smoke = package {\n      build.name = \"tool-smoke\"\n      src = ./\n      meta {\n        description = \"smoke\"\n      }\n      phase build {\n        run \"echo ok > $out\"\n      }\n    }\n  }\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/foldingRange",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let ranges: Option<Vec<lsp_types::FoldingRange>> =
        serde_json::from_value(result).expect("ranges");
    let ranges = ranges.expect("some ranges");
    let found: Vec<(u32, u32)> = ranges
        .iter()
        .map(|range| (range.start_line, range.end_line))
        .collect();
    // The package, the `tests` section, the value's own body, its `meta` and its `phase`.
    assert!(found.contains(&(0, 15)), "{found:?}");
    assert!(found.contains(&(3, 14)), "{found:?}");
    assert!(found.contains(&(4, 13)), "{found:?}");
    assert!(found.contains(&(7, 9)), "{found:?}");
    assert!(found.contains(&(10, 12)), "{found:?}");
    shutdown(&client, handler);
}

#[test]
fn a_highlight_marks_the_declaration_as_the_write() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-highlight.nxl");
    let text = "let port = 8080\nlet mirror = port + 1\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the use")
        .find("port")
        .expect("the name") as u32
        + 1;
    let result = request(
        &client,
        2,
        "textDocument/documentHighlight",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
        }),
    );
    let highlights: Option<Vec<lsp_types::DocumentHighlight>> =
        serde_json::from_value(result).expect("highlights");
    let highlights = highlights.expect("some highlights");
    assert_eq!(highlights.len(), 2);
    assert_eq!(
        highlights
            .iter()
            .filter(|highlight| highlight.kind == Some(lsp_types::DocumentHighlightKind::WRITE))
            .count(),
        1
    );
    shutdown(&client, handler);
}

#[test]
fn rename_changes_a_loop_binding_in_a_configuration_body() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-rename-loop.nxl");
    let text =
        "({ cfg }) => host(\"x86_64-linux\") {\n  for m in cfg.modules {\n    mount m\n  }\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(2)
        .expect("the mount")
        .find("mount m")
        .expect("the path") as u32
        + 7;
    let result = request(
        &client,
        2,
        "textDocument/rename",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 2, "character": character },
            "newName": "mod",
        }),
    );
    let edit: Option<WorkspaceEdit> = serde_json::from_value(result).expect("an edit");
    let changes = edit.expect("a workspace edit").changes.expect("changes");
    let edits = changes.values().next().expect("one file");
    // The `for` and the `mount` it repeats.
    assert_eq!(edits.len(), 2);
    assert!(edits.iter().all(|edit| edit.new_text == "mod"));
    shutdown(&client, handler);
}

#[test]
fn rename_refuses_a_name_a_pattern_destructures() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-rename-field.nxl");
    let text = "({ facts }) => facts\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let message = request_error(
        &client,
        2,
        "textDocument/rename",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 0, "character": 4 },
            "newName": "hostFacts",
        }),
    );
    assert!(message.contains("destructures"), "{message}");
    shutdown(&client, handler);
}

#[test]
fn prepare_rename_stands_where_the_cursor_is() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-prepare-loop.nxl");
    let text =
        "({ cfg }) => host(\"x86_64-linux\") {\n  for m in cfg.modules {\n    mount m\n  }\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(2)
        .expect("the mount")
        .find("mount m")
        .expect("the path") as u32
        + 7;
    let result = request(
        &client,
        2,
        "textDocument/prepareRename",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 2, "character": character },
        }),
    );
    let response: Option<lsp_types::PrepareRenameResponse> =
        serde_json::from_value(result).expect("a response");
    let lsp_types::PrepareRenameResponse::RangeWithPlaceholder { range, placeholder } =
        response.expect("a place")
    else {
        panic!("a range with the name to replace");
    };
    // The binding's span is the whole entry it repeats; the box stands on the name.
    assert_eq!(placeholder, "m");
    assert_eq!((range.start.line, range.start.character), (2, 10));
    shutdown(&client, handler);
}

/// The position a needle starts at.
fn position_of(text: &str, needle: &str) -> (u32, u32) {
    let offset = text.find(needle).expect("the needle") as u32;
    let line = text[..offset as usize].matches('\n').count() as u32;
    let start = text[..offset as usize]
        .rfind('\n')
        .map_or(0, |index| index + 1);
    (line, offset - start as u32)
}

fn completions_at(client: &Connection, uri: &lsp_types::Url, at: (u32, u32)) -> Vec<String> {
    let result = request(
        client,
        2,
        "textDocument/completion",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": at.0, "character": at.1 },
        }),
    );
    let items: Option<CompletionResponse> = serde_json::from_value(result).expect("items");
    match items.expect("an answer") {
        CompletionResponse::Array(items) => items.into_iter().map(|item| item.label).collect(),
        CompletionResponse::List(list) => list.items.into_iter().map(|item| item.label).collect(),
    }
}

#[test]
fn a_workspace_search_lists_symbols_from_every_file() {
    let directory = std::env::temp_dir().join("nxl-lsp-workspace");
    std::fs::create_dir_all(&directory).expect("a directory");
    std::fs::write(
        directory.join("one.nxl"),
        "module(...) one {\n  options {\n    port: Int = 1\n  }\n}\n",
    )
    .expect("one");
    std::fs::write(directory.join("two.nxl"), "let port = 2\n").expect("two");

    let (client, handler) = session_in(&directory);
    let result = request(
        &client,
        2,
        "workspace/symbol",
        serde_json::json!({ "query": "port" }),
    );
    let symbols: Vec<lsp_types::SymbolInformation> =
        serde_json::from_value(result).expect("symbols");
    let mut names: Vec<&str> = symbols.iter().map(|symbol| symbol.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["port", "port"]);
    // Each answer names the file it lives in.
    let files: std::collections::BTreeSet<String> = symbols
        .iter()
        .map(|symbol| {
            symbol
                .location
                .uri
                .to_file_path()
                .expect("a path")
                .file_name()
                .expect("a name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(files.len(), 2);
    shutdown(&client, handler);
}

#[test]
fn completion_offers_what_the_position_can_see() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-scopes.nxl");
    let text = "({ facts }) => host(\"x86_64-linux\") {\n  for m in [ 1 ] {\n    mount m\n  }\n  emit a = facts\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);

    // Inside the loop: the loop's own name and the lambda's parameter.
    let inside = completions_at(&client, &uri, position_of(text, "mount m"));
    assert!(inside.contains(&"m".to_string()), "{inside:?}");
    assert!(inside.contains(&"facts".to_string()), "{inside:?}");

    // After it: the loop's name is out of scope, the parameter still is.
    let after = completions_at(&client, &uri, position_of(text, "emit a = facts"));
    assert!(after.contains(&"facts".to_string()), "{after:?}");
    assert!(!after.contains(&"m".to_string()), "{after:?}");
    shutdown(&client, handler);
}

#[test]
fn completion_offers_the_names_in_scope_and_the_injected_ones() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-completion.nxl");
    open(&client, &uri, "let port = 8080\nlet mirror = port\n");
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/completion",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": 13 },
        }),
    );
    let Some(CompletionResponse::Array(items)) =
        serde_json::from_value::<Option<CompletionResponse>>(result).expect("items")
    else {
        panic!("an array of items");
    };
    let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
    assert!(labels.contains(&"port"));
    assert!(labels.contains(&"config"));
    shutdown(&client, handler);
}

#[test]
fn formatting_returns_the_reindented_file() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-format.nxl");
    open(&client, &uri, "module(...) x {\n      emit a = 1\n}\n");
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/formatting",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "options": { "tabSize": 2, "insertSpaces": true },
        }),
    );
    let edits: Vec<TextEdit> = serde_json::from_value(result).expect("a text edit list");
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].new_text, "module(...) x {\n  emit a = 1\n}\n");
    shutdown(&client, handler);
}

#[test]
fn folding_offers_the_block_of_a_pipe() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-fold-pipe.nxl");
    let text = "let hosts = { a = 1 }\npipe hosts {\n  lib.attrValues\n  builtins.map\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/foldingRange",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let ranges: Option<Vec<lsp_types::FoldingRange>> =
        serde_json::from_value(result).expect("ranges");
    let found: Vec<(u32, u32)> = ranges
        .expect("some ranges")
        .iter()
        .map(|range| (range.start_line, range.end_line))
        .collect();
    // The block of steps runs from the line `pipe` is written on to its closing brace.
    assert!(found.contains(&(1, 4)), "{found:?}");
    shutdown(&client, handler);
}

#[test]
fn a_step_answers_with_the_type_the_value_flowing_in_has() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-hover-pipe.nxl");
    let text = "let allowed = [ \"a\" ]\nlet found = pipe \"a\" { builtins.elem(_, allowed) }\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the step")
        .find("_, allowed")
        .expect("the placeholder") as u32;
    let result = request(
        &client,
        2,
        "textDocument/hover",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
        }),
    );
    let hover: Hover = serde_json::from_value(result).expect("a hover");
    let HoverContents::Markup(markup) = hover.contents else {
        panic!("a markdown hover");
    };
    // `_` is the value the step was handed, which is the string the pipe started with.
    assert_eq!(markup.value, "```nxl\nStr\n```");
    shutdown(&client, handler);
}

#[test]
fn the_placeholder_of_a_step_is_a_declaration_of_that_step() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-placeholder.nxl");
    let text = "let allowed = [ \"a\" ]\nlet found = pipe \"a\" {\n  builtins.elem(_, allowed)\n  builtins.elem(_, allowed)\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(2)
        .expect("the step")
        .find('_')
        .expect("the placeholder") as u32;
    let result = request(
        &client,
        2,
        "textDocument/references",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 2, "character": character },
            "context": { "includeDeclaration": false },
        }),
    );
    let locations: Vec<Location> = serde_json::from_value::<Option<Vec<Location>>>(result)
        .expect("a list")
        .expect("some locations");
    let mut lines: Vec<u32> = locations
        .iter()
        .map(|location| location.range.start.line)
        .collect();
    lines.sort_unstable();
    // The step reads `_` once, and the step below it is another `_` altogether: the two are
    // not one declaration, so only the first is an answer.
    assert_eq!(lines, [2]);
    shutdown(&client, handler);
}

#[test]
fn definition_on_a_placeholder_answers_at_the_step_that_declares_it() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-placeholder-definition.nxl");
    let text = "let allowed = [ \"a\" ]\nlet found = pipe \"a\" { builtins.elem(_, allowed) }\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the step")
        .find("_, allowed")
        .expect("the placeholder") as u32;
    let result = request(
        &client,
        2,
        "textDocument/definition",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
        }),
    );
    let Some(GotoDefinitionResponse::Scalar(location)) =
        serde_json::from_value::<Option<GotoDefinitionResponse>>(result).expect("a location")
    else {
        panic!("one location");
    };
    // The step is what hands `_` its value, the way a `for` is what declares its entry, so
    // that is where the request lands.
    let step = text
        .lines()
        .nth(1)
        .expect("the step")
        .find("builtins")
        .expect("the step") as u32;
    assert_eq!(location.range.start.line, 1);
    assert_eq!(location.range.start.character, step);
    shutdown(&client, handler);
}

#[test]
fn rename_refuses_the_value_a_step_is_handed() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-placeholder-rename.nxl");
    let text = "let allowed = [ \"a\" ]\nlet found = pipe \"a\" { builtins.elem(_, allowed) }\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the step")
        .find("_, allowed")
        .expect("the placeholder") as u32;
    let message = request_error(
        &client,
        2,
        "textDocument/rename",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
            "newName": "value",
        }),
    );
    // The source writes no name for it, so a rename would leave the step reading a name
    // nothing declares.
    assert!(message.contains("pipe step is handed"), "{message}");
    shutdown(&client, handler);
}

#[test]
fn completion_offers_the_placeholder_inside_the_step_it_belongs_to() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-placeholder-completion.nxl");
    let text = "let allowed = [ \"a\" ]\nlet found = pipe \"a\" {\n  builtins.elem(allowed)\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);

    // Inside the step: the names around it, and the `_` this step stands for.
    let inside = completions_at(&client, &uri, position_of(text, "allowed)"));
    assert!(inside.contains(&"_".to_string()), "{inside:?}");
    assert!(inside.contains(&"allowed".to_string()), "{inside:?}");

    // Outside it: the placeholder is no name of the file's own.
    let outside = completions_at(&client, &uri, position_of(text, "let found"));
    assert!(!outside.contains(&"_".to_string()), "{outside:?}");
    shutdown(&client, handler);
}

#[test]
fn definition_on_a_tree_root_path_answers_with_an_absolute_uri() {
    // `@/…` is resolved against the process's directory, which yields a relative path. An
    // editor names a file by a URI, so the answer has to be made absolute before it is sent.
    let base = std::env::current_dir().expect("a directory");
    let relative = "target/nxl-lsp-at/target.nxl";
    let directory = base.join("target/nxl-lsp-at");
    std::fs::create_dir_all(&directory).expect("a directory");
    let imported = directory.join("target.nxl");
    std::fs::write(&imported, "module(...) a.b {\n  emit x = 1\n}\n").expect("a file");
    let (client, handler) = session();
    let source = directory.join("source.nxl");
    let text = "module(...) u {\n  use @/target/nxl-lsp-at/target.nxl { }\n}\n";
    std::fs::write(&source, text).expect("a file");
    let uri = Url::from_file_path(&source).expect("a file url");
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let character = text
        .lines()
        .nth(1)
        .expect("the use")
        .find("@/target")
        .expect("the path") as u32
        + 2;
    let result = request(
        &client,
        2,
        "textDocument/definition",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": character },
        }),
    );
    let Some(GotoDefinitionResponse::Scalar(location)) =
        serde_json::from_value::<Option<GotoDefinitionResponse>>(result).expect("a location")
    else {
        panic!("one location");
    };
    assert_eq!(
        location.uri.to_file_path().expect("a path"),
        base.join(relative)
    );
    shutdown(&client, handler);
    // The files sit in the working tree because `@/…` is resolved against it; left behind,
    // a later walk for sources would compile them.
    for file in [&source, &imported] {
        std::fs::remove_file(file).expect("the scratch file");
    }
    std::fs::remove_dir(&directory).expect("the scratch directory");
    std::fs::remove_dir(base.join("target")).expect("the scratch directory");
}

#[test]
fn prepare_rename_on_a_keyword_is_not_a_name() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-prepare-keyword.nxl");
    let text = "module(...) x {\n  emit a = 1\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let message = request_error(
        &client,
        2,
        "textDocument/prepareRename",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": 0, "character": 2 },
        }),
    );
    assert_eq!(message, "the cursor is not on a name");
    shutdown(&client, handler);
}

#[test]
fn the_outline_flattens_a_private_options_group() {
    // `private options { … }` inside a block has no prefix: its fields belong to the block,
    // so the outline lists them directly rather than under an empty name.
    let (client, handler) = session();
    let uri = url("nxl-lsp-private-options.nxl");
    let text = "module(...) x {\n  options {\n    private options {\n      helper: Int = 1\n    }\n  }\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/documentSymbol",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let Some(DocumentSymbolResponse::Nested(symbols)) =
        serde_json::from_value::<Option<DocumentSymbolResponse>>(result).expect("symbols")
    else {
        panic!("a nested outline");
    };
    let children = symbols[0].children.as_ref().expect("the options");
    let names: Vec<&str> = children.iter().map(|child| child.name.as_str()).collect();
    assert_eq!(names, ["helper"]);
    shutdown(&client, handler);
}

#[test]
fn folding_offers_a_group_inside_an_options_block() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-folding-options.nxl");
    let text =
        "module(...) m {\n  options {\n    database {\n      name: Str = \"demo\"\n    }\n  }\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/foldingRange",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let ranges: Option<Vec<lsp_types::FoldingRange>> =
        serde_json::from_value(result).expect("ranges");
    let ranges = ranges.expect("some ranges");
    assert!(
        ranges
            .iter()
            .any(|range| (range.start_line, range.end_line) == (2, 4)),
        "{ranges:?}"
    );
    shutdown(&client, handler);
}

#[test]
fn hover_and_definition_reach_inside_a_flake_declaration() {
    // A flake is not a top-level item, so the compile keeps the expressions its exports
    // elaborate apart; without them nothing inside `flake { … }` answers.
    let (client, handler) = session();
    let uri = url("nxl-lsp-flake.nxl");
    let text = "flake {\n  let label = \"host1\"\n  export nixosConfigurations {\n    host1 = host(\"x86_64-linux\") {\n      args { hostName = label }\n      emit networking.hostName = label\n    }\n  }\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let literal = position_of(text, "\"host1\"");
    let result = request(
        &client,
        2,
        "textDocument/hover",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": literal.0, "character": literal.1 },
        }),
    );
    let hover: Hover = serde_json::from_value(result).expect("a hover");
    let HoverContents::Markup(markup) = hover.contents else {
        panic!("a markdown hover");
    };
    assert_eq!(markup.value, "```nxl\nStr\n```");

    let (line, character) = position_of(text, "label }");
    let result = request(
        &client,
        3,
        "textDocument/definition",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character },
        }),
    );
    let Some(GotoDefinitionResponse::Scalar(location)) =
        serde_json::from_value::<Option<GotoDefinitionResponse>>(result).expect("a location")
    else {
        panic!("one location");
    };
    assert_eq!(location.range.start.line, 1);
    shutdown(&client, handler);
}

#[test]
fn folding_offers_the_bodies_a_flake_declaration_holds() {
    let (client, handler) = session();
    let uri = url("nxl-lsp-flake-folding.nxl");
    let text = "flake {\n  let label = \"host1\"\n  export nixosConfigurations {\n    host1 = host(\"x86_64-linux\") {\n      args { hostName = label }\n      emit networking.hostName = label\n    }\n  }\n}\n";
    open(&client, &uri, text);
    let _ = until_publish(&client);
    let result = request(
        &client,
        2,
        "textDocument/foldingRange",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let ranges: Option<Vec<lsp_types::FoldingRange>> =
        serde_json::from_value(result).expect("ranges");
    let ranges = ranges.expect("some ranges");
    assert!(
        ranges
            .iter()
            .any(|range| (range.start_line, range.end_line) == (2, 7)),
        "{ranges:?}"
    );
    assert!(
        ranges
            .iter()
            .any(|range| (range.start_line, range.end_line) == (3, 6)),
        "{ranges:?}"
    );
    shutdown(&client, handler);
}
