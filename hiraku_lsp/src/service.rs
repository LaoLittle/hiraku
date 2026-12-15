//! Direct, in-process IDE language service API for embedding inside `hiraku_editor`
//! (both desktop and `wasm32`) without any JSON-RPC serialization or stdio transport.

use std::collections::BTreeMap;

use hiraku_script::{
    Stmt,
    cst::{SyntaxKind, SyntaxTree, statement_span},
    format::{FormatOptions, format_tree},
    source_text::LineIndex,
    span::Span,
};

use crate::{
    analysis::{self, Diagnostic},
    completion::{self, CompletionItem, CompletionKind, CompletionSymbol},
    highlight::{self, HighlightToken},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DocumentKind {
    #[default]
    Hks,
    Hson,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Variable,
    Struct,
    Enum,
    TypeAlias,
    Protocol,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSymbol {
    pub name: String,
    pub kind: SymbolKind,
    pub span: Span,
    pub selection_span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoldingRange {
    pub start_line: u32,
    pub end_line: u32,
}

/// Complete single-pass analysis output for an open editor buffer.
#[derive(Clone, Debug, Default)]
pub struct DocumentSnapshot {
    pub diagnostics: Vec<Diagnostic>,
    pub highlights: Vec<HighlightToken>,
    pub symbols: Vec<DocumentSymbol>,
    pub folding_ranges: Vec<FoldingRange>,
}

struct OpenDocument {
    kind: DocumentKind,
    tree: SyntaxTree,
    snapshot: DocumentSnapshot,
}

/// Stateful, synchronous, transport-free language service.
///
/// Caches parsed [`SyntaxTree`]s per open document and per-module exported symbols
/// so completions, diagnostics, highlights, and formatting run in-process with zero RPC.
#[derive(Default)]
pub struct LanguageService {
    documents: BTreeMap<String, OpenDocument>,
    host_symbols: Vec<CompletionSymbol>,
    /// Per-file exported symbols indexed by project-relative path (e.g. `"scripts/ch01/adv01.hks"`).
    module_exports: BTreeMap<String, Vec<CompletionSymbol>>,
    /// Merged `host_symbols` + `module_exports`, rebuilt lazily when dirty.
    merged_symbols: Vec<CompletionSymbol>,
    symbols_dirty: bool,
}

impl LanguageService {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the engine/host built-in completion catalog (e.g. story/UI APIs and fluent methods).
    pub fn set_host_symbols(&mut self, symbols: Vec<CompletionSymbol>) {
        self.host_symbols = symbols;
        self.symbols_dirty = true;
    }

    /// Updates the exported completion symbols for a single project module.
    ///
    /// Pass `canonical_module` such as `Some("ch01.adv01")` or `Some("ui.title")` so
    /// `@ch01.adv01` and member access completions resolve across modules.
    pub fn set_project_module_source(
        &mut self,
        path: &str,
        canonical_module: Option<&str>,
        source: &str,
    ) {
        let mut exports = completion::exported_symbols_for_module(canonical_module, source);
        if let Some(module_name) = canonical_module {
            // Also register the module path itself so `@ch01.adv01` completes even for
            // story scripts that have no exported `global fn` / `global let` declarations.
            exports.push(CompletionSymbol {
                name: format!("{module_name}.__module__"),
                detail: format!("module {path}"),
                kind: CompletionKind::Module,
            });
            exports.push(CompletionSymbol {
                name: module_name.to_string(),
                detail: format!("module {path}"),
                kind: CompletionKind::Module,
            });
        }
        self.module_exports.insert(path.to_string(), exports);
        self.symbols_dirty = true;
    }

    /// Removes a deleted project module from the cross-module symbol index.
    pub fn remove_project_module(&mut self, path: &str) {
        if self.module_exports.remove(path).is_some() {
            self.symbols_dirty = true;
        }
    }

    /// Clears all indexed project modules (e.g. when switching projects).
    pub fn clear_project_modules(&mut self) {
        if !self.module_exports.is_empty() {
            self.module_exports.clear();
            self.symbols_dirty = true;
        }
    }

    /// Parses and caches an open document buffer, returning its diagnostics, syntax
    /// highlights, document symbols, and folding ranges in a single pass.
    pub fn open_or_update(
        &mut self,
        uri: &str,
        kind: DocumentKind,
        source: &str,
    ) -> DocumentSnapshot {
        let (tree, snapshot) = match kind {
            DocumentKind::Hks => {
                let tree = SyntaxTree::parse(source);
                let snapshot = DocumentSnapshot {
                    diagnostics: analysis::diagnostics(&tree),
                    highlights: highlight::highlight_tree(&tree),
                    symbols: extract_document_symbols(&tree),
                    folding_ranges: extract_folding_ranges(&tree),
                };
                (tree, snapshot)
            }
            DocumentKind::Hson => {
                let tree = SyntaxTree::parse_literal(source);
                let hson_analysis = analysis::analyze_hson(source, None);
                let snapshot = DocumentSnapshot {
                    diagnostics: hson_analysis.diagnostics,
                    highlights: highlight::highlight_tree(&tree),
                    symbols: Vec::new(),
                    folding_ranges: extract_folding_ranges(&tree),
                };
                (tree, snapshot)
            }
        };

        self.documents.insert(
            uri.to_string(),
            OpenDocument {
                kind,
                tree,
                snapshot: snapshot.clone(),
            },
        );
        snapshot
    }

    /// Closes an open document buffer and releases its cached syntax tree.
    pub fn close(&mut self, uri: &str) {
        self.documents.remove(uri);
    }

    /// Returns cached analysis snapshot for an open document, if present.
    pub fn snapshot(&self, uri: &str) -> Option<&DocumentSnapshot> {
        self.documents.get(uri).map(|doc| &doc.snapshot)
    }

    /// Returns syntax highlight tokens for an open document.
    pub fn highlights(&self, uri: &str) -> &[HighlightToken] {
        self.documents
            .get(uri)
            .map(|doc| doc.snapshot.highlights.as_slice())
            .unwrap_or(&[])
    }

    /// Returns diagnostics for an open document.
    pub fn diagnostics(&self, uri: &str) -> &[Diagnostic] {
        self.documents
            .get(uri)
            .map(|doc| doc.snapshot.diagnostics.as_slice())
            .unwrap_or(&[])
    }

    /// Returns document symbols for an open document.
    pub fn document_symbols(&self, uri: &str) -> &[DocumentSymbol] {
        self.documents
            .get(uri)
            .map(|doc| doc.snapshot.symbols.as_slice())
            .unwrap_or(&[])
    }

    /// Computes completion candidates at a UTF-8 byte offset inside an open document.
    ///
    /// Reuses the cached [`SyntaxTree`] and merged symbol table without reparsing.
    pub fn complete(&mut self, uri: &str, byte_offset: usize) -> Vec<CompletionItem> {
        self.ensure_merged_symbols();
        let Some(doc) = self.documents.get(uri) else {
            return Vec::new();
        };
        if doc.kind != DocumentKind::Hks {
            return Vec::new();
        }
        let mut items = completion::complete_tree(&doc.tree, byte_offset, &self.merged_symbols);
        items.retain(|item| item.label != "__module__");
        items
    }

    /// Formats an open document using the compiler's lossless formatter.
    pub fn format(&self, uri: &str, options: FormatOptions) -> Result<String, String> {
        let doc = self
            .documents
            .get(uri)
            .ok_or_else(|| format!("document `{uri}` is not open"))?;
        match doc.kind {
            DocumentKind::Hks => format_tree(&doc.tree, options).map_err(|_| {
                "Fix syntax errors before formatting; buffer was not changed".to_string()
            }),
            DocumentKind::Hson => analysis::analyze_hson(&doc.tree.source, Some(options))
                .formatted
                .ok_or_else(|| {
                    "Fix HSON syntax errors before formatting; buffer was not changed".to_string()
                }),
        }
    }

    fn ensure_merged_symbols(&mut self) {
        if !self.symbols_dirty {
            return;
        }
        let extra: usize = self.module_exports.values().map(Vec::len).sum();
        self.merged_symbols.clear();
        self.merged_symbols.reserve(self.host_symbols.len() + extra);
        self.merged_symbols.extend(self.host_symbols.iter().cloned());
        for exports in self.module_exports.values() {
            self.merged_symbols.extend(exports.iter().cloned());
        }
        self.symbols_dirty = false;
    }
}

/// Extracts top-level symbols from a parsed [`SyntaxTree`].
pub fn extract_document_symbols(tree: &SyntaxTree) -> Vec<DocumentSymbol> {
    let mut symbols = Vec::new();
    let Some(ast) = &tree.ast else {
        return symbols;
    };
    for statement in &ast.statements {
        let (name, kind) = match statement {
            Stmt::Function { name, .. } => (name, SymbolKind::Function),
            Stmt::Let { name, .. } | Stmt::Global { name, .. } => (name, SymbolKind::Variable),
            Stmt::Struct { name, .. } => (name, SymbolKind::Struct),
            Stmt::Enum { name, .. } => (name, SymbolKind::Enum),
            Stmt::TypeAlias { name, .. } => (name, SymbolKind::TypeAlias),
            Stmt::Protocol { name, .. } => (name, SymbolKind::Protocol),
            _ => continue,
        };
        let span = statement_span(statement);
        let selection_span = tree
            .tokens
            .iter()
            .find(|token| {
                token.span.start >= span.start
                    && token.span.end <= span.end
                    && tree.token_text(token) == name
            })
            .map_or(span, |token| token.span);
        symbols.push(DocumentSymbol {
            name: name.clone(),
            kind,
            span,
            selection_span,
        });
    }
    symbols
}

/// Extracts multi-line brace/bracket/paren folding ranges from a parsed [`SyntaxTree`].
pub fn extract_folding_ranges(tree: &SyntaxTree) -> Vec<FoldingRange> {
    let index = LineIndex::new(&tree.source);
    tree.nodes
        .iter()
        .filter(|node| {
            matches!(
                node.kind,
                SyntaxKind::Braces | SyntaxKind::Brackets | SyntaxKind::Parentheses
            )
        })
        .filter_map(|node| {
            let start = index.position(node.span.start)?;
            let end = index.position(node.span.end)?;
            (end.line > start.line).then_some(FoldingRange {
                start_line: start.line,
                end_line: end.line,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_provides_highlights_diagnostics_completion_and_formatting_in_process() {
        let mut svc = LanguageService::new();
        svc.set_host_symbols(vec![
            CompletionSymbol {
                name: "story.goto".into(),
                detail: "fn goto(target: Module)".into(),
                kind: CompletionKind::Function,
            },
            CompletionSymbol {
                name: "char.pose".into(),
                detail: "fn pose(name: String)".into(),
                kind: CompletionKind::Function,
            },
        ]);
        svc.set_project_module_source(
            "scripts/ch01/adv01.hks",
            Some("ch01.adv01"),
            "global fn intro() {}\n",
        );

        let src = "fn greet() {\n    story.go\n}\n";
        let snap = svc.open_or_update("scripts/entry.hks", DocumentKind::Hks, src);
        assert!(snap.diagnostics.is_empty());
        assert!(!snap.highlights.is_empty());
        assert_eq!(snap.symbols.len(), 1);
        assert_eq!(snap.symbols[0].name, "greet");

        let offset = src.find("story.go").unwrap() + "story.go".len();
        let items = svc.complete("scripts/entry.hks", offset);
        assert!(items.iter().any(|i| i.label == "goto"));

        // Module `@` completion resolves indexed project modules.
        let src2 = "story.goto(@ch01.)";
        svc.open_or_update("scripts/entry.hks", DocumentKind::Hks, src2);
        let at_off = src2.find("@ch01.").unwrap() + "@ch01.".len();
        let mod_items = svc.complete("scripts/entry.hks", at_off);
        assert!(mod_items.iter().any(|i| i.label == "adv01"));

        // Formatting valid source works without JSON-RPC.
        let src3 = "fn greet() {\n\"Hello\"\n}";
        svc.open_or_update("scripts/entry.hks", DocumentKind::Hks, src3);
        let formatted = svc
            .format("scripts/entry.hks", FormatOptions::default())
            .expect("format");
        assert!(formatted.contains("    \"Hello\""));
    }

    #[test]
    fn service_supports_hson_documents() {
        let mut svc = LanguageService::new();
        let snap = svc.open_or_update(
            "project.hson",
            DocumentKind::Hson,
            ".{ name: \"Demo\", width: 1280 }\n",
        );
        assert!(snap.diagnostics.is_empty());
        assert!(!snap.highlights.is_empty());

        let bad = svc.open_or_update("project.hson", DocumentKind::Hson, ".{ name: }");
        assert!(!bad.diagnostics.is_empty());
    }
}
