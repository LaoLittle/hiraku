//! Small synchronous LSP server. JSON and stdio live here, not in the language VM.
//! Open document buffers are authoritative; the server never writes project files.
pub mod analysis;
pub mod builtins;
pub mod completion;
pub mod highlight;
pub mod hover;
pub mod inlay_hints;
pub mod navigation;
mod scope;
pub mod semantic;
pub mod service;
pub mod strings;

pub use analysis::{Analysis, Diagnostic, Severity};
pub use builtins::{
    BUILTIN_URI_PREFIX, BuiltinLibraryFile, builtin_uri_for_name, core_builtin_file,
    is_builtin_uri, synthesize_builtin_files,
};
pub use completion::{CompletionItem, CompletionKind, CompletionSymbol, TextEdit};
pub use highlight::{HighlightKind, HighlightToken, highlight_range};
pub use hover::{HoverInfo, extract_doc_comment, extract_module_doc, hover_in_tree};
pub use inlay_hints::{InlayHint, InlayHintConfig, InlayHintKind};
pub use navigation::NavigationLocation;
pub use service::{
    DocumentHighlight, DocumentHighlightKind, DocumentKind, DocumentSnapshot, DocumentSymbol,
    FoldingRange, LanguageService, SymbolKind, document_highlights_in_tree,
};
pub use strings::{
    InterpolationKind, InterpolationSpan, StringDelimiter, TextTemplateSpan,
    scan_string_interpolations,
};
use hiraku_script::{
    Stmt,
    cst::{SyntaxKind, SyntaxTree, statement_span},
    format::{FormatOptions, format_tree},
    source_text::{LineIndex, TextPosition},
    span::Span,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[cfg(feature = "stdio")]
use std::io;

struct Document {
    version: i64,
    kind: DocumentKind,
    tree: SyntaxTree,
}

fn document_kind_for(uri: &str, language_id: Option<&str>) -> DocumentKind {
    if language_id.is_some_and(|id| id.eq_ignore_ascii_case("hson")) {
        return DocumentKind::Hson;
    }
    let path_part = uri.split(['?', '#']).next().unwrap_or(uri);
    if path_part.len() >= 5 && path_part[path_part.len() - 5..].eq_ignore_ascii_case(".hson") {
        DocumentKind::Hson
    } else {
        DocumentKind::Hks
    }
}
#[derive(Default)]
pub struct Server {
    documents: BTreeMap<String, Document>,
    completion_symbols: Vec<completion::CompletionSymbol>,
    initialized: bool,
    shutdown: bool,
}

fn position(value: &Value) -> Option<TextPosition> {
    Some(TextPosition {
        line: value["line"].as_u64()?.try_into().ok()?,
        character: value["character"].as_u64()?.try_into().ok()?,
    })
}
fn wire_position(index: &LineIndex<'_>, offset: usize) -> Value {
    let p = index
        .position(offset)
        .expect("lexer and parser spans are UTF-8 boundaries");
    json!({"line":p.line,"character":p.character})
}
fn range(source: &str, span: Span) -> Value {
    let index = LineIndex::new(source);
    json!({"start":wire_position(&index,span.start),"end":wire_position(&index,span.end)})
}
fn clamped_utf16_offset(
    source: &str,
    index: &LineIndex<'_>,
    pos: TextPosition,
) -> Option<usize> {
    if let Some(exact) = index.offset(pos) {
        return Some(exact);
    }
    // Allow viewport ranges whose line or character extends past EOL/EOF, while still
    // rejecting invalid mid-surrogate UTF-16 positions.
    let mut line_start = 0usize;
    let mut cur_line = 0u32;
    for (nl_idx, _) in source.match_indices('\n') {
        if cur_line == pos.line {
            let line_slice = source[line_start..nl_idx].trim_end_matches('\r');
            let utf16_len = line_slice.encode_utf16().count() as u32;
            return (pos.character > utf16_len).then_some(line_start + line_slice.len());
        }
        line_start = nl_idx + 1;
        cur_line += 1;
    }
    if cur_line == pos.line {
        let line_slice = source[line_start..].trim_end_matches('\r');
        let utf16_len = line_slice.encode_utf16().count() as u32;
        (pos.character > utf16_len).then_some(line_start + line_slice.len())
    } else {
        Some(source.len())
    }
}
fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
fn log_error(message: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"window/logMessage","params":{"type":1,"message":message}})
}

impl Server {
    /// Host/project catalogues can be injected without making the language
    /// server depend on an engine. Unsaved local declarations take precedence.
    pub fn set_completion_symbols(&mut self, symbols: Vec<completion::CompletionSymbol>) {
        self.completion_symbols = symbols;
    }

    /// Returns outbound JSON-RPC messages. Requests and notifications share the
    /// same implementation used by the stdio binary and protocol tests.
    pub fn handle(&mut self, message: Value) -> Vec<Value> {
        let id = message.get("id").cloned();
        let Some(method) = message["method"].as_str() else {
            return vec![error(
                id.unwrap_or(Value::Null),
                -32600,
                "expected JSON-RPC method",
            )];
        };
        if message["jsonrpc"] != "2.0" {
            return vec![error(
                id.unwrap_or(Value::Null),
                -32600,
                "expected JSON-RPC 2.0",
            )];
        }
        if let Some(id) = id {
            match self.request(method, &message["params"]) {
                Ok(result) => vec![json!({"jsonrpc":"2.0","id":id,"result":result})],
                Err((code, text)) => vec![error(id, code, &text)],
            }
        } else {
            match self.notify(method, &message["params"]) {
                Ok(messages) => messages,
                Err(error) => vec![log_error(&error)],
            }
        }
    }
    fn request(&mut self, method: &str, params: &Value) -> Result<Value, (i32, String)> {
        if method == "initialize" {
            if self.initialized {
                return Err((-32600, "already initialized".into()));
            }
            self.initialized = true;
            return Ok(
                json!({"serverInfo":{"name":"hiraku-lsp","version":env!("CARGO_PKG_VERSION")},"capabilities":{
                    "positionEncoding":"utf-16", "textDocumentSync":{"openClose":true,"change":2},
                    "documentFormattingProvider":true,"documentSymbolProvider":true,"foldingRangeProvider":true,
                    "hoverProvider":true,"inlayHintProvider":true,"renameProvider":true,
                    "completionProvider":{"triggerCharacters":[".", "@"],"resolveProvider":false}
                }}),
            );
        }
        if !self.initialized {
            return Err((-32002, "server not initialized".into()));
        }
        if self.shutdown {
            return Err((-32600, "server is shutting down".into()));
        }
        if method == "shutdown" {
            self.shutdown = true;
            return Ok(Value::Null);
        }
        if !matches!(
            method,
            "textDocument/formatting"
                | "textDocument/documentSymbol"
                | "textDocument/foldingRange"
                | "textDocument/completion"
                | "textDocument/hover"
                | "textDocument/inlayHint"
                | "textDocument/rename"
        ) {
            return Err((-32601, format!("method not supported: {method}")));
        }
        let document = params["textDocument"]["uri"]
            .as_str()
            .and_then(|uri| self.documents.get(uri))
            .ok_or((-32602, "document is not open".into()))?;
        let source = &document.tree.source;
        match method {
            "textDocument/hover" => {
                let cursor = position(&params["position"])
                    .and_then(|position| LineIndex::new(source).offset(position))
                    .ok_or((-32602, "invalid UTF-16 hover position".into()))?;
                let Some(info) =
                    hover::hover_in_tree(&document.tree, cursor, &self.completion_symbols, None)
                else {
                    return Ok(Value::Null);
                };
                let markdown = match &info.documentation {
                    Some(doc) if !doc.is_empty() => {
                        format!("```hks\n{}\n```\n\n{}", info.signature, doc)
                    }
                    _ => format!("```hks\n{}\n```", info.signature),
                };
                Ok(json!({
                    "contents": { "kind": "markdown", "value": markdown },
                    "range": range(source, info.span),
                }))
            }
            "textDocument/completion" => {
                let cursor = position(&params["position"])
                    .and_then(|position| LineIndex::new(source).offset(position))
                    .ok_or((-32602, "invalid UTF-16 completion position".into()))?;
                let items = completion::complete_tree(&document.tree, cursor, &self.completion_symbols)
                    .into_iter()
                    .map(|item| {
                        let kind = match item.kind {
                            completion::CompletionKind::Function => 3,
                            completion::CompletionKind::Variable => 6,
                            completion::CompletionKind::Type => 7,
                            completion::CompletionKind::Module => 9,
                            completion::CompletionKind::Keyword => 14,
                            completion::CompletionKind::Field => 5,
                        };
                        let mut entry = json!({
                            "label": item.label,
                            "detail": item.detail,
                            "kind": kind,
                            "insertTextFormat": 1,
                            "textEdit": {"range": range(source, item.replacement), "newText": item.insert_text}
                        });
                        if !item.additional_edits.is_empty() {
                            let additional: Vec<_> = item
                                .additional_edits
                                .iter()
                                .map(|edit| {
                                    json!({
                                        "range": range(source, edit.span),
                                        "newText": edit.new_text,
                                    })
                                })
                                .collect();
                            entry["additionalTextEdits"] = Value::Array(additional);
                        }
                        entry
                    }).collect::<Vec<_>>();
                Ok(json!({"isIncomplete":false,"items":items}))
            }
            "textDocument/formatting" => {
                let formatted = format_tree(
                    &document.tree,
                    FormatOptions {
                        indent_width: params["options"]["tabSize"]
                            .as_u64()
                            .unwrap_or(4)
                            .clamp(1, 16) as usize,
                        insert_spaces: params["options"]["insertSpaces"].as_bool().unwrap_or(true),
                    },
                )
                .map_err(|_| {
                    (
                        -32803,
                        "Fix syntax errors before formatting; buffer was not changed".into(),
                    )
                })?;
                if formatted == source.as_ref() {
                    return Ok(json!([]));
                }
                Ok(
                    json!([{"range":range(source,Span {start:0,end:source.len()}),"newText":formatted}]),
                )
            }
            "textDocument/documentSymbol" => {
                let mut symbols = Vec::new();
                if let Some(ast) = &document.tree.ast {
                    for statement in &ast.statements {
                        let (name, kind) = match statement {
                            Stmt::Function { name, .. } => (name, 12),
                            Stmt::Let { name, .. } | Stmt::Global { name, .. } => (name, 13),
                            Stmt::Struct { name, .. } => (name, 23),
                            Stmt::Enum { name, .. } => (name, 10),
                            Stmt::TypeAlias { name, .. } | Stmt::Protocol { name, .. } => {
                                (name, 11)
                            }
                            _ => continue,
                        };
                        let span = statement_span(statement);
                        let selection = document
                            .tree
                            .tokens
                            .iter()
                            .find(|token| {
                                token.span.start >= span.start
                                    && token.span.end <= span.end
                                    && document.tree.token_text(token) == name
                            })
                            .map_or(span, |token| token.span);
                        symbols.push(json!({"name":name,"kind":kind,"range":range(source,span),"selectionRange":range(source,selection)}));
                    }
                }
                Ok(Value::Array(symbols))
            }
            "textDocument/foldingRange" => {
                let index = LineIndex::new(source);
                Ok(Value::Array(document.tree.nodes.iter().filter(|node| matches!(node.kind,SyntaxKind::Braces|SyntaxKind::Brackets|SyntaxKind::Parentheses)).filter_map(|node| {
                    let start = index.position(node.span.start)?;
                    let end = index.position(node.span.end)?;
                    (end.line > start.line).then(|| json!({"startLine":start.line,"startCharacter":start.character,"endLine":end.line,"endCharacter":end.character}))
                }).collect()))
            }
            "textDocument/rename" => {
                if document.kind == DocumentKind::Hson {
                    return Ok(Value::Null);
                }
                let uri = params["textDocument"]["uri"]
                    .as_str()
                    .ok_or((-32602, "missing document URI".into()))?;
                let new_name = params["newName"]
                    .as_str()
                    .ok_or((-32602, "missing newName".into()))?;
                let cursor = position(&params["position"])
                    .and_then(|position| LineIndex::new(source).offset(position))
                    .ok_or((-32602, "invalid UTF-16 rename position".into()))?;
                let mut svc = LanguageService::new();
                svc.set_host_symbols(self.completion_symbols.clone());
                for (open_uri, open_doc) in &self.documents {
                    if open_doc.kind == DocumentKind::Hks {
                        svc.open_or_update(open_uri, DocumentKind::Hks, &open_doc.tree.source);
                    }
                }
                let Some(edits_map) = svc.rename(uri, cursor, new_name) else {
                    return Ok(Value::Null);
                };
                let mut changes = serde_json::Map::new();
                for (edit_uri, edits) in edits_map {
                    let Some(doc) = self.documents.get(&edit_uri) else {
                        continue;
                    };
                    let lsp_edits: Vec<Value> = edits
                        .into_iter()
                        .map(|e| {
                            json!({
                                "range": range(&doc.tree.source, e.span),
                                "newText": e.new_text,
                            })
                        })
                        .collect();
                    changes.insert(edit_uri, Value::Array(lsp_edits));
                }
                Ok(json!({ "changes": changes }))
            }
            "textDocument/inlayHint" => {
                let uri = params["textDocument"]["uri"]
                    .as_str()
                    .ok_or((-32602, "missing document URI".into()))?;
                let index = LineIndex::new(source);
                let byte_range = if let Some(r) = params.get("range").filter(|v| !v.is_null()) {
                    let start_pos = position(&r["start"])
                        .ok_or((-32602, "invalid inlayHint range start".into()))?;
                    let end_pos = position(&r["end"])
                        .ok_or((-32602, "invalid inlayHint range end".into()))?;
                    let start = clamped_utf16_offset(source, &index, start_pos)
                        .ok_or((-32602, "invalid UTF-16 inlayHint range start".into()))?;
                    let end = clamped_utf16_offset(source, &index, end_pos)
                        .ok_or((-32602, "invalid UTF-16 inlayHint range end".into()))?;
                    if start > end {
                        return Err((-32602, "reversed inlayHint range".into()));
                    }
                    Some(Span { start, end })
                } else {
                    None
                };

                let doc_kind = document.kind;
                let mut svc = LanguageService::new();
                svc.set_host_symbols(self.completion_symbols.clone());
                let root = uri
                    .strip_prefix("file://")
                    .and_then(|_| uri.rsplit_once('/').map(|(dir, _)| dir));
                for (open_uri, open_doc) in &self.documents {
                    if open_doc.kind != DocumentKind::Hks {
                        continue;
                    }
                    let canonical = root.and_then(|r| {
                        let rel = open_uri.strip_prefix(r)?.strip_prefix('/')?;
                        hiraku_script::project::canonical_module_name(rel).ok()
                    });
                    svc.set_project_module_source(
                        open_uri,
                        canonical.as_deref(),
                        &open_doc.tree.source,
                    );
                }
                svc.open_or_update(uri, doc_kind, source);
                let hints = svc.inlay_hints(uri, byte_range);
                let wire: Vec<Value> = hints
                    .into_iter()
                    .map(|hint| {
                        let pos = wire_position(&index, hint.offset);
                        let kind = match hint.kind {
                            InlayHintKind::Type => 1,
                            InlayHintKind::Parameter => 2,
                        };
                        let mut entry = json!({
                            "position": pos,
                            "label": hint.label,
                            "kind": kind,
                            "paddingLeft": hint.padding_left,
                            "paddingRight": hint.padding_right,
                        });
                        if let Some(tooltip) = hint.tooltip {
                            entry["tooltip"] = Value::String(tooltip);
                        }
                        if let Some(insert_text) = hint.insert_text {
                            entry["textEdits"] = json!([{
                                "range": { "start": pos, "end": pos },
                                "newText": insert_text,
                            }]);
                        }
                        entry
                    })
                    .collect();
                Ok(Value::Array(wire))
            }
            _ => unreachable!("supported methods checked above"),
        }
    }
    fn notify(&mut self, method: &str, params: &Value) -> Result<Vec<Value>, String> {
        if !self.initialized || self.shutdown {
            return Ok(Vec::new());
        }
        match method {
            "textDocument/didOpen" => {
                let doc = &params["textDocument"];
                let uri = doc["uri"].as_str().ok_or("missing document URI")?;
                let text = doc["text"].as_str().ok_or("missing document text")?;
                let version = doc["version"].as_i64().ok_or("missing document version")?;
                let kind = document_kind_for(uri, doc["languageId"].as_str());
                let tree = match kind {
                    DocumentKind::Hks => SyntaxTree::parse(text),
                    DocumentKind::Hson => SyntaxTree::parse_literal(text),
                };
                self.documents.insert(
                    uri.into(),
                    Document {
                        version,
                        kind,
                        tree,
                    },
                );
                Ok(vec![self.diagnostics(uri)])
            }
            "textDocument/didChange" => {
                let uri = params["textDocument"]["uri"]
                    .as_str()
                    .ok_or("missing document URI")?;
                let version = params["textDocument"]["version"]
                    .as_i64()
                    .ok_or("missing document version")?;
                let doc = self.documents.get_mut(uri).ok_or("document is not open")?;
                if version <= doc.version {
                    return Ok(Vec::new());
                }
                let mut text = doc.tree.source.to_string();
                for change in params["contentChanges"]
                    .as_array()
                    .ok_or("missing contentChanges")?
                {
                    let replacement = change["text"].as_str().ok_or("missing replacement text")?;
                    if let Some(edit) = change.get("range") {
                        let index = LineIndex::new(&text);
                        let start = position(&edit["start"])
                            .and_then(|p| index.offset(p))
                            .ok_or("invalid UTF-16 edit start")?;
                        let end = position(&edit["end"])
                            .and_then(|p| index.offset(p))
                            .ok_or("invalid UTF-16 edit end")?;
                        if start > end {
                            return Err("reversed edit range".into());
                        }
                        text.replace_range(start..end, replacement);
                    } else {
                        text = replacement.into();
                    }
                }
                let kind = doc.kind;
                let tree = match kind {
                    DocumentKind::Hks => SyntaxTree::parse(text),
                    DocumentKind::Hson => SyntaxTree::parse_literal(text),
                };
                *doc = Document {
                    version,
                    kind,
                    tree,
                };
                Ok(vec![self.diagnostics(uri)])
            }
            "textDocument/didClose" => {
                let uri = params["textDocument"]["uri"]
                    .as_str()
                    .ok_or("missing document URI")?;
                self.documents.remove(uri);
                Ok(vec![
                    json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[]}}),
                ])
            }
            _ => Ok(Vec::new()),
        }
    }
    fn diagnostics(&self, uri: &str) -> Value {
        let doc = &self.documents[uri];
        let diagnostics: Vec<_> = match doc.kind {
            DocumentKind::Hks => {
                let modules = self.documents.iter().filter_map(|(path, d)| {
                    (d.kind == DocumentKind::Hks).then_some((path.as_str(), None, d.tree.source.as_ref()))
                });
                analysis::document_diagnostics(&doc.tree, uri, None, modules)
            }
            DocumentKind::Hson => analysis::analyze_hson(&doc.tree.source, None).diagnostics,
        }
        .into_iter()
        .map(|diagnostic| {
            let severity = match diagnostic.severity { analysis::Severity::Error => 1, analysis::Severity::Warning => 2 };
            json!({"range":range(&doc.tree.source,diagnostic.span),"severity":severity,"code":diagnostic.code,"source":"hiraku","message":diagnostic.message})
        })
        .collect();
        json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"version":doc.version,"diagnostics":diagnostics}})
    }
}

/// The transport owns framing and IO threads; the document service owns state.
/// Responses to server-initiated requests can be handled here when added.
#[cfg(feature = "stdio")]
pub fn serve_connection(connection: lsp_server::Connection) -> io::Result<()> {
    let mut server = Server::default();
    for message in &connection.receiver {
        if matches!(&message, lsp_server::Message::Response(_)) {
            continue;
        }
        if matches!(&message, lsp_server::Message::Notification(notification) if notification.method == "exit")
        {
            return if server.shutdown {
                Ok(())
            } else {
                Err(io::Error::other("exit before shutdown"))
            };
        }
        let mut input = serde_json::to_value(message).map_err(io::Error::other)?;
        input["jsonrpc"] = json!("2.0");
        for output in server.handle(input) {
            let message = serde_json::from_value(output).map_err(io::Error::other)?;
            connection.sender.send(message).map_err(io::Error::other)?;
        }
    }
    Err(io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "client disconnected before exit",
    ))
}

/// Stdio is provided by lsp-server, not a second framing implementation.
#[cfg(feature = "stdio")]
pub fn serve_stdio() -> io::Result<()> {
    let (connection, threads) = lsp_server::Connection::stdio();
    let result = serve_connection(connection);
    // On protocol failure the reader may still be blocked on stdin. Do not wait
    // for it; the binary exits with an error. On normal exit, drain the writer.
    result?;
    threads.join()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn server() -> Server {
        let mut s = Server::default();
        s.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        s
    }
    #[test]
    fn incremental_edits_are_utf16_versioned_and_transactional() {
        let mut s = server();
        let uri = "file:///sample.hks";
        s.handle(json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":"let alice = \"😀\""}}}));
        let change = |version, start, end, text| json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":version},"contentChanges":[{"range":{"start":{"line":0,"character":start},"end":{"line":0,"character":end}},"text":text}]}});
        assert_eq!(
            s.handle(change(2, 13, 14, "Bob"))[0]["method"],
            "window/logMessage"
        );
        assert_eq!(s.documents[uri].version, 1);
        s.handle(change(2, 13, 15, "Bob"));
        assert_eq!(s.documents[uri].tree.source.as_ref(), "let alice = \"Bob\"");
        s.handle(change(1, 0, 3, "var"));
        assert_eq!(s.documents[uri].version, 2);
    }
    #[test]
    fn diagnostics_formatting_symbols_and_close() {
        let mut s = server();
        let uri = "file:///sample.hks";
        let open = |text| json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}});
        assert!(
            !s.handle(open("let alice ="))[0]["params"]["diagnostics"]
                .as_array()
                .expect("diagnostics")
                .is_empty()
        );
        s.handle(open("fn greet() {\n\"Hello\"\n}"));
        let request = |method| json!({"jsonrpc":"2.0","id":2,"method":method,"params":{"textDocument":{"uri":uri},"options":{"tabSize":2,"insertSpaces":true}}});
        assert!(
            s.handle(request("textDocument/formatting"))[0]["result"][0]["newText"]
                .as_str()
                .expect("edit")
                .contains("  \"Hello\"")
        );
        assert_eq!(
            s.handle(request("textDocument/documentSymbol"))[0]["result"][0]["name"],
            "greet"
        );
        assert_eq!(
            s.handle(request("textDocument/foldingRange"))[0]["result"][0]["endLine"],
            2
        );
        s.handle(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
        assert!(s.documents.is_empty());
    }

    #[test]
    fn must_use_is_published_as_a_warning() {
        let mut server = server();
        let source = "@:mustUse\nfn answer() -> Int { 42 }\nanswer()";
        let published = server.handle(json!({
            "jsonrpc": "2.0", "method": "textDocument/didOpen",
            "params": {"textDocument": {"uri": "untitled:test.hks", "version": 1, "text": source}}
        }));
        let warning = &published[0]["params"]["diagnostics"][0];
        assert_eq!(warning["severity"], 2);
        assert_eq!(warning["range"]["start"]["line"], 2);
    }

    #[test]
    fn embedded_and_protocol_diagnostics_share_ranges_and_messages() {
        let source = "let alice = \"😀\"\nlet bob =";
        let embedded = analysis::analyze(source, None);
        let mut server = server();
        let published = server.handle(json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"untitled:sample.hks","version":1,"text":source}}}));
        let diagnostics = published[0]["params"]["diagnostics"]
            .as_array()
            .expect("diagnostics");
        assert_eq!(diagnostics.len(), embedded.diagnostics.len());
        for (wire, typed) in diagnostics.iter().zip(embedded.diagnostics) {
            assert_eq!(wire["message"], typed.message);
            assert_eq!(wire["range"], range(source, typed.span));
        }
    }
    #[test]
    fn exit_before_shutdown_is_an_error() {
        let (client, server) = lsp_server::Connection::memory();
        client
            .sender
            .send(lsp_server::Notification::new("exit".into(), ()).into())
            .expect("send exit");
        assert!(serve_connection(server).is_err());
    }

    #[test]
    fn completion_matches_embedded_service_with_utf16_edits() {
        let mut server = server();
        let source = "let 名前 = \"😀\"\n名";
        let uri = "untitled:sample.hks";
        server.handle(json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":source}}}));
        let items = completion::complete(source, source.len(), &[]);
        let response = server.handle(json!({"jsonrpc":"2.0","id":5,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":1}}}));
        let wire = response[0]["result"]["items"]
            .as_array()
            .expect("completion items");
        assert_eq!(wire.len(), items.len());
        assert_eq!(wire[0]["label"], "名前");
        assert_eq!(
            wire[0]["textEdit"]["range"],
            range(source, items[0].replacement)
        );
        assert_eq!(wire[0]["textEdit"]["newText"], items[0].insert_text);
    }

    #[test]
    fn inlay_hint_protocol_supports_utf16_ranges_kinds_and_text_edits() {
        let mut s = Server::default();
        s.set_completion_symbols(vec![
            CompletionSymbol {
                name: "char".into(),
                detail: "fn char(name: String) -> Actor".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "Actor.tint".into(),
                detail: "fn Actor.tint(self, red: Int, green: Int, blue: Int, alpha: Int) -> ActorBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
        ]);
        let init = s.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        assert_eq!(init[0]["result"]["capabilities"]["inlayHintProvider"], true);

        let uri = "file:///workspace/sample.hks";
        // Emoji `😀` is 4 UTF-8 bytes and 2 UTF-16 code units; CJK `あ` is 3 UTF-8 bytes and 1 UTF-16 code unit.
        let source = "let hero = char(\"あ😀\")\nhero.tint(255, 128, 64, 200)\n";
        s.handle(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": uri, "version": 1, "text": source } }
        }));

        // Full-viewport request (with `end.line` extending past EOF, as VS Code/Neovim send):
        let full = s.handle(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/inlayHint",
            "params": {
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 50, "character": 0 }
                }
            }
        }));
        let all_hints = full[0]["result"].as_array().expect("inlayHint array");
        assert_eq!(all_hints.len(), 5);
        assert_eq!(all_hints[0]["label"], ": Actor");
        assert_eq!(all_hints[0]["kind"], 1);
        assert_eq!(all_hints[0]["position"], json!({"line": 0, "character": 8}));
        assert_eq!(
            all_hints[0]["textEdits"][0]["newText"],
            Value::String(": Actor".into())
        );

        assert_eq!(all_hints[1]["label"], "red: ");
        assert_eq!(all_hints[1]["kind"], 2);
        assert!(all_hints[1].get("textEdits").is_none());

        assert_eq!(all_hints[4]["label"], "alpha: ");
        assert_eq!(all_hints[4]["kind"], 2);
        assert_eq!(
            all_hints[4]["textEdits"][0]["newText"],
            Value::String("alpha: ".into())
        );

        // Line-0-only UTF-16 range query returns only `: Actor`:
        let line0 = s.handle(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/inlayHint",
            "params": {
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 0, "character": 12 }
                }
            }
        }));
        let line0_hints = line0[0]["result"].as_array().expect("line0 array");
        assert_eq!(line0_hints.len(), 1);
        assert_eq!(line0_hints[0]["label"], ": Actor");

        // Half-surrogate UTF-16 position inside `😀` (character 19 on line 0) is rejected cleanly:
        let bad_surrogate = s.handle(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "textDocument/inlayHint",
            "params": {
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 0, "character": 19 }
                }
            }
        }));
        assert_eq!(bad_surrogate[0]["error"]["code"], -32602);

        // `.hson` documents return `[]` for `textDocument/inlayHint` and are skipped as HKS modules:
        let hson_uri = "file:///workspace/settings.hson";
        s.handle(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": hson_uri,
                    "version": 1,
                    "text": ".{ title: \"Demo\", width: 1280 }\n"
                }
            }
        }));
        let hson_resp = s.handle(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "textDocument/inlayHint",
            "params": {
                "textDocument": { "uri": hson_uri },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 5, "character": 0 }
                }
            }
        }));
        assert_eq!(hson_resp[0]["result"], json!([]));

        // Sibling `.hks` document hints remain intact while `.hson` is open:
        let hks_again = s.handle(json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "textDocument/inlayHint",
            "params": {
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 50, "character": 0 }
                }
            }
        }));
        assert_eq!(
            hks_again[0]["result"]
                .as_array()
                .expect("hks hints")
                .len(),
            5
        );
    }
}
