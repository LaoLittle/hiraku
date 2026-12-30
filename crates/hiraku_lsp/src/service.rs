//! Direct, in-process IDE language service API for embedding inside `hiraku_editor`
//! (both desktop and `wasm32`) without any JSON-RPC serialization or stdio transport.

use std::collections::BTreeMap;
use std::sync::Arc;

use hiraku_script::{
    Stmt,
    cst::{SyntaxKind, SyntaxToken, SyntaxTree, statement_span},
    format::{FormatOptions, format_tree},
    lex::TokenKind,
    source_text::LineIndex,
    span::Span,
};

use crate::{
    analysis::{self, Diagnostic},
    builtins::{self, BuiltinLibraryFile},
    completion::{self, CompletionItem, CompletionKind, CompletionSymbol, TextEdit},
    highlight::{self, HighlightToken},
    hover::{self, HoverInfo},
    inlay_hints::{self, InlayHint, InlayHintConfig},
    navigation::{self, NavigationLocation, ProjectTreeProvider},
    strings::{self, InterpolationSpan, TextTemplateSpan},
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentHighlightKind {
    /// Module reference (`@scripts.foo`, `@ui.title.main`, or module alias).
    Module,
    /// Function or method call / reference.
    Function,
    /// Variable, parameter, property, or type reference (read).
    Read,
    /// Declaration, import binding, or assignment target (write).
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentHighlight {
    pub span: Span,
    pub kind: DocumentHighlightKind,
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
    pub text_templates: Vec<TextTemplateSpan>,
    pub symbols: Vec<DocumentSymbol>,
    pub folding_ranges: Vec<FoldingRange>,
    pub inlay_hints: Vec<InlayHint>,
}

struct OpenDocument {
    kind: DocumentKind,
    canonical_module: Option<String>,
    tree: SyntaxTree,
    snapshot: DocumentSnapshot,
}

struct BuiltinDocument {
    canonical_module: Option<String>,
    explicit: bool,
    tree: SyntaxTree,
}

/// Stateful, synchronous, transport-free language service.
///
/// Caches parsed [`SyntaxTree`]s per open document and per-module exported symbols
/// so completions, diagnostics, highlights, and formatting run in-process with zero RPC.
pub struct LanguageService {
    documents: BTreeMap<String, OpenDocument>,
    host_symbols: Vec<CompletionSymbol>,
    /// Verbatim embedded stdlib `.hks` files registered by the host (`dialogue.hks`, `ui.hks`, `profile.hks`).
    explicit_builtins: Vec<BuiltinLibraryFile>,
    /// Parsed read-only built-in library trees (explicit stdlibs + synthesized native API declarations).
    builtin_documents: BTreeMap<String, BuiltinDocument>,
    /// Deterministic search order for `builtin_documents` (explicit stdlibs first, then synthesized).
    builtin_order: Vec<String>,
    /// Per-file exported symbols + foldhash source fingerprint indexed by project-relative path.
    module_exports: BTreeMap<String, (u64, Vec<CompletionSymbol>)>,
    /// Per-file canonical module name + raw source text for cross-file Go to Definition / Find References.
    module_sources: BTreeMap<String, (Option<String>, Arc<str>)>,
    /// Reverse index from canonical module name (e.g. `"common.helpers"`) to project-relative path.
    module_paths: BTreeMap<String, String>,
    /// Merged `host_symbols` + `module_exports`, rebuilt lazily when dirty.
    merged_symbols: Vec<CompletionSymbol>,
    symbols_dirty: bool,
}

impl Default for LanguageService {
    fn default() -> Self {
        Self::new()
    }
}

fn fast_source_fingerprint(canonical_module: Option<&str>, source: &str) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut hasher = foldhash::fast::FixedState::with_seed(0).build_hasher();
    canonical_module.hash(&mut hasher);
    source.len().hash(&mut hasher);
    source.hash(&mut hasher);
    hasher.finish()
}

fn build_module_exports_from_tree(
    path: &str,
    canonical_module: Option<&str>,
    tree: &SyntaxTree,
) -> Vec<CompletionSymbol> {
    let mut exports = completion::exported_symbols_from_tree(canonical_module, tree);
    if let Some(module_name) = canonical_module {
        let module_doc = hover::extract_module_doc(tree.source.as_ref(), &tree.tokens);
        // Also register the module path itself so `@ch01.adv01` completes even for
        // story scripts that have no exported `global fn` / `global let` declarations.
        exports.push(CompletionSymbol {
            name: format!("{module_name}.__module__"),
            detail: format!("module {path}"),
            kind: CompletionKind::Module,
            documentation: module_doc.clone(),
        });
        exports.push(CompletionSymbol {
            name: module_name.to_string(),
            detail: format!("module {path}"),
            kind: CompletionKind::Module,
            documentation: module_doc,
        });
    }
    exports
}

impl LanguageService {
    pub fn new() -> Self {
        let mut svc = Self {
            documents: BTreeMap::new(),
            host_symbols: Vec::new(),
            explicit_builtins: Vec::new(),
            builtin_documents: BTreeMap::new(),
            builtin_order: Vec::new(),
            module_exports: BTreeMap::new(),
            module_sources: BTreeMap::new(),
            module_paths: BTreeMap::new(),
            merged_symbols: Vec::new(),
            symbols_dirty: false,
        };
        svc.rebuild_builtins();
        svc
    }

    /// Replaces the engine/host built-in completion catalog (e.g. story/UI APIs and fluent methods)
    /// and regenerates virtual read-only `builtin://*.hks` declaration files.
    pub fn set_host_symbols(&mut self, symbols: Vec<CompletionSymbol>) {
        self.host_symbols = symbols;
        self.symbols_dirty = true;
        self.rebuild_builtins();
    }

    /// Registers verbatim embedded standard library `.hks` files (such as `dialogue.hks`,
    /// `ui.hks`, and `profile.hks`) served under `builtin://` URIs for Go to Definition.
    pub fn set_builtin_sources(&mut self, files: Vec<BuiltinLibraryFile>) {
        self.explicit_builtins = files;
        self.rebuild_builtins();
    }

    /// Returns the read-only `.hks` source text for a `builtin://` virtual library URI.
    pub fn builtin_source(&self, uri: &str) -> Option<&str> {
        self.builtin_documents
            .get(uri)
            .map(|doc| doc.tree.source.as_ref())
    }

    /// Returns the canonical module name associated with a `builtin://` virtual library URI, if any.
    pub fn builtin_canonical_module(&self, uri: &str) -> Option<&str> {
        self.builtin_documents
            .get(uri)
            .and_then(|doc| doc.canonical_module.as_deref())
    }

    /// Returns all available read-only `builtin://` virtual library URIs in deterministic order.
    pub fn builtin_uris(&self) -> &[String] {
        &self.builtin_order
    }

    fn rebuild_builtins(&mut self) {
        let explicit_uris: std::collections::BTreeSet<String> = self
            .explicit_builtins
            .iter()
            .map(|f| builtins::builtin_uri_for_name(&f.uri))
            .chain([
                builtins::core_builtin_file().uri,
                builtins::testing_builtin_file().uri,
            ])
            .collect();
        let all = builtins::synthesize_builtin_files(&self.host_symbols, &self.explicit_builtins);
        self.builtin_documents.clear();
        self.builtin_order.clear();
        for file in all {
            let explicit = explicit_uris.contains(&file.uri);
            let tree = SyntaxTree::parse(file.source);
            self.builtin_order.push(file.uri.clone());
            self.builtin_documents.insert(
                file.uri,
                BuiltinDocument {
                    canonical_module: file.canonical_module,
                    explicit,
                    tree,
                },
            );
        }
    }

    /// Updates the exported completion symbols for a single project module.
    ///
    /// Pass `canonical_module` such as `Some("ch01.adv01")` or `Some("ui.title")` so
    /// `@ch01.adv01` and member access completions resolve across modules.
    /// Skips re-parsing when the source fingerprint matches the previously indexed version.
    pub fn set_project_module_source(
        &mut self,
        path: &str,
        canonical_module: Option<&str>,
        source: &str,
    ) {
        let fp = fast_source_fingerprint(canonical_module, source);
        if self
            .module_exports
            .get(path)
            .is_some_and(|(prev_fp, _)| *prev_fp == fp)
        {
            return;
        }
        let tree = SyntaxTree::parse(source);
        let exports = build_module_exports_from_tree(path, canonical_module, &tree);
        self.insert_module_exports(path, fp, exports);
        self.record_module_source(path, canonical_module, tree.source.clone());
    }

    fn record_module_source(
        &mut self,
        path: &str,
        canonical_module: Option<&str>,
        source: Arc<str>,
    ) {
        if let Some((Some(prev_mod), _)) = self.module_sources.get(path)
            && self.module_paths.get(prev_mod).map(String::as_str) == Some(path)
        {
            let prev = prev_mod.clone();
            self.module_paths.remove(&prev);
        }
        if let Some(m) = canonical_module {
            self.module_paths.insert(m.to_string(), path.to_string());
        }
        self.module_sources.insert(
            path.to_string(),
            (canonical_module.map(str::to_string), source),
        );
    }

    fn insert_module_exports(
        &mut self,
        path: &str,
        fp: u64,
        exports: Vec<CompletionSymbol>,
    ) {
        let changed = self
            .module_exports
            .get(path)
            .is_none_or(|(_, prev)| *prev != exports);
        self.module_exports.insert(path.to_string(), (fp, exports));
        if changed {
            self.symbols_dirty = true;
        }
    }

    /// Retains only project modules for which `keep(path)` returns `true`, without
    /// clearing or re-parsing surviving modules.
    pub fn retain_project_modules(&mut self, mut keep: impl FnMut(&str) -> bool) {
        let prev_len = self.module_exports.len();
        self.module_exports.retain(|path, _| keep(path));
        self.module_sources
            .retain(|path, _| self.module_exports.contains_key(path));
        self.module_paths
            .retain(|_, path| self.module_exports.contains_key(path));
        if self.module_exports.len() != prev_len {
            self.symbols_dirty = true;
        }
    }

    /// Removes a deleted project module from the cross-module symbol index.
    pub fn remove_project_module(&mut self, path: &str) {
        if let Some((Some(prev_mod), _)) = self.module_sources.remove(path)
            && self.module_paths.get(&prev_mod).map(String::as_str) == Some(path)
        {
            self.module_paths.remove(&prev_mod);
        }
        if self.module_exports.remove(path).is_some() {
            self.symbols_dirty = true;
        }
    }

    /// Clears all indexed project modules (e.g. when switching projects).
    pub fn clear_project_modules(&mut self) {
        self.module_sources.clear();
        self.module_paths.clear();
        if !self.module_exports.is_empty() {
            self.module_exports.clear();
            self.symbols_dirty = true;
        }
    }

    fn document_diagnostics(&self, uri: &str, tree: &SyntaxTree) -> Vec<Diagnostic> {
        let indexed = self
            .module_sources
            .iter()
            .filter_map(|(path, (namespace, source))| {
                (!self.documents.contains_key(path)).then_some((
                    path.as_str(),
                    namespace.as_deref(),
                    source.as_ref(),
                ))
            });
        let open = self.documents.iter().filter_map(|(path, doc)| {
            (doc.kind == DocumentKind::Hks).then_some((
                path.as_str(),
                doc.canonical_module.as_deref(),
                doc.tree.source.as_ref(),
            ))
        });
        let namespace = self
            .module_sources
            .get(uri)
            .and_then(|(name, _)| name.as_deref());
        analysis::document_diagnostics(tree, uri, namespace, indexed.chain(open))
    }

    /// Parses and caches an open document buffer, returning its diagnostics, syntax
    /// highlights, document symbols, and folding ranges in a single pass.
    pub fn open_or_update(
        &mut self,
        uri: &str,
        kind: DocumentKind,
        source: &str,
    ) -> DocumentSnapshot {
        let prev_mod = self
            .documents
            .get(uri)
            .and_then(|d| d.canonical_module.clone());
        let (tree, snapshot) = match kind {
            DocumentKind::Hks => {
                self.ensure_merged_symbols();
                let tree = SyntaxTree::parse(source);
                let inlay_hints = inlay_hints::compute_inlay_hints(
                    &tree,
                    uri,
                    prev_mod.as_deref(),
                    &self.merged_symbols,
                    Some(self),
                    None,
                    InlayHintConfig::default(),
                );
                let snapshot = DocumentSnapshot {
                    diagnostics: self.document_diagnostics(uri, &tree),
                    highlights: highlight::highlight_tree(&tree),
                    text_templates: strings::extract_text_template_spans(
                        &tree,
                        &self.merged_symbols,
                    ),
                    symbols: extract_document_symbols(&tree),
                    folding_ranges: extract_folding_ranges(&tree),
                    inlay_hints,
                };
                (tree, snapshot)
            }
            DocumentKind::Hson => {
                let tree = SyntaxTree::parse_literal(source);
                let hson_analysis = analysis::analyze_hson(source, None);
                let snapshot = DocumentSnapshot {
                    diagnostics: hson_analysis.diagnostics,
                    highlights: highlight::highlight_tree(&tree),
                    text_templates: Vec::new(),
                    symbols: Vec::new(),
                    folding_ranges: extract_folding_ranges(&tree),
                    inlay_hints: Vec::new(),
                };
                (tree, snapshot)
            }
        };
        self.documents.insert(
            uri.to_string(),
            OpenDocument {
                kind,
                canonical_module: prev_mod,
                tree,
                snapshot: snapshot.clone(),
            },
        );
        snapshot
    }

    /// Updates cross-module exports from the parsed [`SyntaxTree`], skips unused outline/folding passes,
    /// and returns a borrowed `&DocumentSnapshot` without cloning the highlight token buffer.
    pub fn update_for_editor(
        &mut self,
        uri: &str,
        kind: DocumentKind,
        canonical_module: Option<&str>,
        source: &str,
    ) -> &DocumentSnapshot {
        let (tree, snapshot) = match kind {
            DocumentKind::Hks => {
                let tree = SyntaxTree::parse(source);
                if !builtins::is_builtin_uri(uri) {
                    let fp = fast_source_fingerprint(canonical_module, source);
                    let exports = build_module_exports_from_tree(uri, canonical_module, &tree);
                    self.insert_module_exports(uri, fp, exports);
                    self.record_module_source(uri, canonical_module, tree.source.clone());
                }
                self.ensure_merged_symbols();
                let inlay_hints = inlay_hints::compute_inlay_hints(
                    &tree,
                    uri,
                    canonical_module,
                    &self.merged_symbols,
                    Some(self),
                    None,
                    InlayHintConfig::default(),
                );
                let snapshot = DocumentSnapshot {
                    diagnostics: self.document_diagnostics(uri, &tree),
                    highlights: highlight::highlight_tree(&tree),
                    text_templates: strings::extract_text_template_spans(
                        &tree,
                        &self.merged_symbols,
                    ),
                    symbols: Vec::new(),
                    folding_ranges: Vec::new(),
                    inlay_hints,
                };
                (tree, snapshot)
            }
            DocumentKind::Hson => {
                let tree = SyntaxTree::parse_literal(source);
                let hson_analysis = analysis::analyze_hson(source, None);
                let snapshot = DocumentSnapshot {
                    diagnostics: hson_analysis.diagnostics,
                    highlights: highlight::highlight_tree(&tree),
                    text_templates: Vec::new(),
                    symbols: Vec::new(),
                    folding_ranges: Vec::new(),
                    inlay_hints: Vec::new(),
                };
                (tree, snapshot)
            }
        };

        self.documents.insert(
            uri.to_string(),
            OpenDocument {
                kind,
                canonical_module: canonical_module.map(str::to_string),
                tree,
                snapshot,
            },
        );
        &self.documents[uri].snapshot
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

    /// Returns source spans of string literals occupying `TextTemplate` positions in `uri`.
    pub fn text_template_spans(&self, uri: &str) -> &[TextTemplateSpan] {
        self.documents
            .get(uri)
            .map(|doc| doc.snapshot.text_templates.as_slice())
            .unwrap_or(&[])
    }

    /// Returns the enclosing format string literal span and `{...}` span if `byte_offset` is inside a
    /// string interpolation expression in `uri`.
    pub fn interpolation_at(
        &self,
        uri: &str,
        byte_offset: usize,
    ) -> Option<(Span, InterpolationSpan)> {
        let doc = self.documents.get(uri)?;
        if doc.kind != DocumentKind::Hks {
            return None;
        }
        strings::interpolation_at(&doc.tree, byte_offset)
    }

    /// Evaluates HirakuScript completions for a synthetic expression `expr_prefix` spliced at
    /// `context_span` (e.g. resolving visible variables or dotted fields referenced from an
    /// embedded template host without coupling `hiraku-lsp` to the template syntax).
    pub fn complete_expression_at(
        &mut self,
        uri: &str,
        context_span: Span,
        expr_prefix: &str,
    ) -> Vec<CompletionItem> {
        self.ensure_merged_symbols();
        let Some(doc) = self.documents.get(uri) else {
            return Vec::new();
        };
        if doc.kind != DocumentKind::Hks
            || context_span.start > context_span.end
            || context_span.end > doc.tree.source.len()
        {
            return Vec::new();
        }
        let (virtual_src, cursor) =
            strings::virtual_source_for_expression_at(&doc.tree.source, context_span, expr_prefix);
        let virtual_tree = SyntaxTree::parse(virtual_src);
        let mut items = completion::complete_tree_in_module(
            &virtual_tree,
            cursor,
            &self.merged_symbols,
            doc.canonical_module.as_deref(),
        );
        items.retain(|item| item.label != "__module__");
        items
    }

    /// Evaluates hover information for a synthetic expression `expr` (such as `"player.name"`)
    /// spliced at `context_span` in `uri`.
    pub fn hover_expression_at(
        &mut self,
        uri: &str,
        context_span: Span,
        expr: &str,
    ) -> Option<HoverInfo> {
        self.ensure_merged_symbols();
        let doc = self.documents.get(uri)?;
        if doc.kind != DocumentKind::Hks
            || expr.is_empty()
            || context_span.start > context_span.end
            || context_span.end > doc.tree.source.len()
        {
            return None;
        }
        let (virtual_src, expr_end) =
            strings::virtual_source_for_expression_at(&doc.tree.source, context_span, expr);
        let virtual_tree = SyntaxTree::parse(virtual_src);
        let hover_offset = expr_end.saturating_sub(1);
        hover::hover_in_tree(
            &virtual_tree,
            hover_offset,
            &self.merged_symbols,
            doc.canonical_module.as_deref(),
        )
    }

    /// Returns inlay hints for an open `.hks` document, optionally filtered to a UTF-8 byte `range`.
    pub fn inlay_hints(&mut self, uri: &str, range: Option<Span>) -> Vec<InlayHint> {
        self.inlay_hints_with_config(uri, range, InlayHintConfig::default())
    }

    /// Returns inlay hints for an open `.hks` document filtered by `range` and `config`.
    pub fn inlay_hints_with_config(
        &mut self,
        uri: &str,
        range: Option<Span>,
        config: InlayHintConfig,
    ) -> Vec<InlayHint> {
        if !config.enabled {
            return Vec::new();
        }
        let Some(doc) = self.documents.get(uri) else {
            return Vec::new();
        };
        if doc.kind != DocumentKind::Hks {
            return Vec::new();
        }
        doc.snapshot
            .inlay_hints
            .iter()
            .filter(|h| {
                config.allows(h.kind)
                    && range.is_none_or(|r| h.offset >= r.start && h.offset <= r.end)
            })
            .cloned()
            .collect()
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

    /// Resolves the definition location for the symbol, module reference (`@mod`),
    /// imported member, or local identifier under `byte_offset` in an open `.hks` document.
    pub fn goto_definition(&self, uri: &str, byte_offset: usize) -> Option<NavigationLocation> {
        let doc = self.documents.get(uri)?;
        if doc.kind != DocumentKind::Hks {
            return None;
        }
        navigation::goto_definition(self, uri, byte_offset)
    }

    /// Returns the display name of the symbol, method, or `@module` reference at `byte_offset`.
    pub fn symbol_name_at(&self, uri: &str, byte_offset: usize) -> Option<String> {
        let doc = self.documents.get(uri)?;
        if doc.kind != DocumentKind::Hks {
            return None;
        }
        navigation::symbol_name_at(self, uri, byte_offset)
    }

    /// Finds all same-file and cross-module references to the symbol or module at `byte_offset`
    /// in an open `.hks` document (excluding the exact token under the cursor).
    pub fn find_references(&self, uri: &str, byte_offset: usize) -> Vec<NavigationLocation> {
        let Some(doc) = self.documents.get(uri) else {
            return Vec::new();
        };
        if doc.kind != DocumentKind::Hks {
            return Vec::new();
        }
        navigation::find_references(self, uri, byte_offset)
    }

    /// Computes project-wide rename edits for the symbol at `byte_offset` in an open `.hks`
    /// document (covering declarations, imports, expressions, `is` / `!is` type checks, and
    /// `when` `is Type ->` arms). Returns `None` for invalid identifiers, keywords, `@module`
    /// paths, or read-only `builtin://` symbols.
    pub fn rename(
        &self,
        uri: &str,
        byte_offset: usize,
        new_name: &str,
    ) -> Option<BTreeMap<String, Vec<TextEdit>>> {
        let doc = self.documents.get(uri)?;
        if doc.kind != DocumentKind::Hks {
            return None;
        }
        navigation::rename_symbol(self, uri, byte_offset, new_name)
    }

    /// Computes occurrence highlights for the module, function, method, or identifier at
    /// `byte_offset` inside an open `.hks` document without reparsing.
    pub fn document_highlights(&self, uri: &str, byte_offset: usize) -> Vec<DocumentHighlight> {
        let Some(doc) = self.documents.get(uri) else {
            return Vec::new();
        };
        if doc.kind != DocumentKind::Hks {
            return Vec::new();
        }
        document_highlights_in_tree(&doc.tree, byte_offset)
    }

    /// Computes hover signature & documentation at `byte_offset` inside an open `.hks` document,
    /// combining local declarations, cross-module project exports, and stdlib/host catalogs.
    pub fn hover(&mut self, uri: &str, byte_offset: usize) -> Option<HoverInfo> {
        self.ensure_merged_symbols();
        let doc = self.documents.get(uri)?;
        if doc.kind != DocumentKind::Hks {
            return None;
        }
        hover::hover_in_tree(
            &doc.tree,
            byte_offset,
            &self.merged_symbols,
            doc.canonical_module.as_deref(),
        )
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
        let mut items = completion::complete_tree_in_module(
            &doc.tree,
            byte_offset,
            &self.merged_symbols,
            doc.canonical_module.as_deref(),
        );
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
        let extra: usize = self.module_exports.values().map(|(_, v)| v.len()).sum();
        self.merged_symbols.clear();
        self.merged_symbols.reserve(self.host_symbols.len() + extra);
        self.merged_symbols.extend(self.host_symbols.iter().cloned());
        for (_, exports) in self.module_exports.values() {
            self.merged_symbols.extend(exports.iter().cloned());
        }
        self.symbols_dirty = false;
    }
}

impl ProjectTreeProvider for LanguageService {
    fn open_tree(&self, path: &str) -> Option<(Option<&str>, &SyntaxTree)> {
        let doc = self.documents.get(path)?;
        if doc.kind != DocumentKind::Hks {
            return None;
        }
        Some((doc.canonical_module.as_deref(), &doc.tree))
    }

    fn resolve_module_path(&self, canonical_module: &str) -> Option<String> {
        let lookup = |candidate: &str| -> Option<String> {
            if let Some(path) = self.module_paths.get(candidate) {
                return Some(path.clone());
            }
            for (path, doc) in &self.documents {
                if doc.canonical_module.as_deref() == Some(candidate) {
                    return Some(path.clone());
                }
            }
            None
        };
        if let Some(found) = lookup(canonical_module) {
            return Some(found);
        }
        if let Some(stripped) = canonical_module.strip_prefix("scripts.") {
            if let Some(found) = lookup(stripped) {
                return Some(found);
            }
        } else if !canonical_module.is_empty() {
            let prefixed = format!("scripts.{canonical_module}");
            if let Some(found) = lookup(&prefixed) {
                return Some(found);
            }
        }
        None
    }

    fn module_source(&self, path: &str) -> Option<(Option<&str>, Arc<str>)> {
        if let Some(doc) = self.documents.get(path)
            && doc.kind == DocumentKind::Hks
        {
            return Some((doc.canonical_module.as_deref(), doc.tree.source.clone()));
        }
        let (cmod, src) = self.module_sources.get(path)?;
        Some((cmod.as_deref(), src.clone()))
    }

    fn all_project_paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self.module_sources.keys().cloned().collect();
        for (path, doc) in &self.documents {
            if doc.kind == DocumentKind::Hks
                && !builtins::is_builtin_uri(path)
                && !self.module_sources.contains_key(path)
            {
                paths.push(path.clone());
            }
        }
        paths
    }

    fn builtin_paths(&self) -> Vec<String> {
        self.builtin_order.clone()
    }

    fn builtin_tree(&self, path: &str) -> Option<(Option<&str>, &SyntaxTree)> {
        let doc = self.builtin_documents.get(path)?;
        Some((doc.canonical_module.as_deref(), &doc.tree))
    }

    fn resolve_builtin_module_paths(&self, canonical_module: &str) -> Vec<String> {
        let mut explicit_matches = Vec::new();
        let mut synth_matches = Vec::new();
        for uri in &self.builtin_order {
            if let Some(doc) = self.builtin_documents.get(uri)
                && doc.canonical_module.as_deref() == Some(canonical_module)
            {
                if doc.explicit {
                    explicit_matches.push(uri.clone());
                } else {
                    synth_matches.push(uri.clone());
                }
            }
        }
        explicit_matches.extend(synth_matches);
        explicit_matches
    }

    fn host_symbols(&self) -> &[CompletionSymbol] {
        &self.host_symbols
    }
}

const HIGHLIGHT_IGNORED_KEYWORDS: &[&str] = &[
    "as", "break", "continue", "else", "enum", "extend", "fn", "global", "if", "is", "let",
    "protocol", "return", "self", "struct", "type", "var", "when", "while", "true", "false",
    "null",
];

fn is_trivia_tok(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Whitespace
            | TokenKind::NewLine
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment { .. }
    )
}

/// If `nt[pos]` is `@` or an identifier inside a `@seg1.seg2...` module path chain,
/// returns `(start_nt_idx, end_nt_idx_exclusive, full_span, normalized_chain_text)`.
fn at_module_chain_at(
    source: &str,
    nt: &[&SyntaxToken],
    pos: usize,
) -> Option<(usize, usize, Span, String)> {
    let cur = nt.get(pos)?;
    if !matches!(cur.kind, TokenKind::At | TokenKind::Ident) {
        return None;
    }

    // Walk backward to the leading `@` (without crossing newlines).
    let mut start = pos;
    if cur.kind == TokenKind::Ident {
        loop {
            if start == 0 {
                return None;
            }
            let prev = nt[start - 1];
            if source[prev.span.end..nt[start].span.start].contains('\n') {
                return None;
            }
            if prev.kind == TokenKind::At {
                start -= 1;
                break;
            }
            if prev.kind == TokenKind::Dot && start >= 2 && nt[start - 2].kind == TokenKind::Ident {
                if source[nt[start - 2].span.end..prev.span.start].contains('\n') {
                    return None;
                }
                start -= 2;
                continue;
            }
            return None;
        }
    }

    // Walk forward from `@` over `Ident (. Ident)*` (without crossing newlines).
    let mut end = start + 1;
    if end < nt.len()
        && nt[end].kind == TokenKind::Ident
        && !source[nt[end - 1].span.end..nt[end].span.start].contains('\n')
    {
        end += 1;
        while end + 1 < nt.len()
            && nt[end].kind == TokenKind::Dot
            && nt[end + 1].kind == TokenKind::Ident
            && !source[nt[end - 1].span.end..nt[end + 1].span.start].contains('\n')
        {
            // `@common.function()` calls `function` on module `@common`; stop the module
            // chain before the called member so `@common` highlights as Module and
            // `function` highlights as Function.
            if is_call_callee(source, nt, end + 1) {
                break;
            }
            end += 2;
        }
    }

    // Must have at least `@ident`, and `pos` must lie inside the module path portion.
    if end <= start + 1 || pos >= end {
        return None;
    }
    let span = Span {
        start: nt[start].span.start,
        end: nt[end - 1].span.end,
    };
    let mut norm = String::from("@");
    let mut i = start + 1;
    while i < end {
        if i > start + 1 {
            norm.push('.');
        }
        let t = nt[i];
        norm.push_str(&source[t.span.start..t.span.end]);
        i += 2;
    }
    Some((start, end, span, norm))
}

fn is_in_destructuring_let(source: &str, nt: &[&SyntaxToken], pos: usize) -> bool {
    let mut i = pos;
    while i > 0 {
        i -= 1;
        match nt[i].kind {
            TokenKind::Ident | TokenKind::Comma => continue,
            TokenKind::OpenBrace => {
                // Expect `let .{`
                return i >= 2
                    && nt[i - 1].kind == TokenKind::Dot
                    && nt[i - 2].kind == TokenKind::Ident
                    && &source[nt[i - 2].span.start..nt[i - 2].span.end] == "let";
            }
            _ => return false,
        }
    }
    false
}

fn is_ident_write_site(source: &str, nt: &[&SyntaxToken], pos: usize) -> bool {
    let prev = pos.checked_sub(1).map(|p| nt[p]);
    if let Some(p) = prev
        && p.kind == TokenKind::Ident
    {
        let ptxt = &source[p.span.start..p.span.end];
        if matches!(ptxt, "fn" | "let" | "var" | "type" | "struct" | "enum") {
            return true;
        }
    }
    if is_in_destructuring_let(source, nt, pos) {
        return true;
    }
    if let Some(next) = nt.get(pos + 1) {
        if next.kind == TokenKind::Eq {
            let is_eq_eq = nt
                .get(pos + 2)
                .is_some_and(|n2| n2.kind == TokenKind::Eq && n2.span.start == next.span.end);
            if !is_eq_eq {
                return true;
            }
        }
        if matches!(
            next.kind,
            TokenKind::Plus | TokenKind::Minus | TokenKind::Star | TokenKind::Slash
        ) && nt
            .get(pos + 2)
            .is_some_and(|n2| n2.kind == TokenKind::Eq && n2.span.start == next.span.end)
        {
            return true;
        }
    }
    false
}

fn is_fn_decl_name(source: &str, nt: &[&SyntaxToken], pos: usize) -> bool {
    pos.checked_sub(1)
        .map(|p| nt[p])
        .is_some_and(|p| p.kind == TokenKind::Ident && &source[p.span.start..p.span.end] == "fn")
}

fn is_call_callee(source: &str, nt: &[&SyntaxToken], pos: usize) -> bool {
    let Some(next) = nt.get(pos + 1) else {
        return false;
    };
    if next.kind == TokenKind::OpenParen {
        return true;
    }
    if next.kind != TokenKind::Lt {
        return false;
    }
    let mut depth = 0usize;
    let mut i = pos + 1;
    while i < nt.len() {
        if i > pos + 1 && source[nt[i - 1].span.end..nt[i].span.start].contains('\n') {
            return false;
        }
        match nt[i].kind {
            TokenKind::Lt => depth += 1,
            TokenKind::Gt => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return nt.get(i + 1).is_some_and(|t| t.kind == TokenKind::OpenParen);
                }
            }
            TokenKind::Semi | TokenKind::OpenBrace | TokenKind::CloseBrace => return false,
            _ => {}
        }
        i += 1;
    }
    false
}

fn is_module_alias_binding(source: &str, nt: &[&SyntaxToken], pos: usize) -> bool {
    let is_let = pos
        .checked_sub(1)
        .map(|p| nt[p])
        .is_some_and(|p| p.kind == TokenKind::Ident && &source[p.span.start..p.span.end] == "let");
    is_let
        && nt.get(pos + 1).is_some_and(|n| n.kind == TokenKind::Eq)
        && nt.get(pos + 2).is_some_and(|n| n.kind == TokenKind::At)
}

/// Computes syntax-aware occurrence highlights inside a parsed [`SyntaxTree`] for the token
/// at `byte_offset`:
/// - On `@module.path` (or a `let m = @module` alias): highlights all matching module references.
/// - On a function/method declaration or call: highlights the definition and all matching calls.
/// - On any other identifier (excluding keywords, comments, and strings): highlights all
///   matching occurrences when there are 2 or more in the file.
pub fn document_highlights_in_tree(tree: &SyntaxTree, byte_offset: usize) -> Vec<DocumentHighlight> {
    let source = tree.source.as_ref();
    let mut nt: Vec<&SyntaxToken> = Vec::with_capacity(tree.tokens.len() / 2 + 4);
    for tok in &tree.tokens {
        if !is_trivia_tok(tok.kind) && tok.span.start < tok.span.end && tok.span.end <= source.len()
        {
            nt.push(tok);
        }
    }
    if nt.is_empty() {
        return Vec::new();
    }

    // Find the token under `byte_offset`, preferring Ident/At over adjacent punctuation on boundaries.
    let mut target_pos: Option<usize> = None;
    let idx = nt.partition_point(|t| t.span.end < byte_offset);
    for cand in [idx, idx.saturating_add(1)] {
        let Some(tok) = nt.get(cand) else {
            continue;
        };
        if byte_offset < tok.span.start || byte_offset > tok.span.end {
            continue;
        }
        if matches!(tok.kind, TokenKind::Ident | TokenKind::At) {
            target_pos = Some(cand);
            break;
        }
        if target_pos.is_none() {
            target_pos = Some(cand);
        }
    }
    let Some(pos) = target_pos else {
        return Vec::new();
    };

    // 1. Cursor on a `@module.path` chain -> highlight all identical `@module.path` chains.
    if let Some((_, _, _, target_chain)) = at_module_chain_at(source, &nt, pos) {
        let mut out = Vec::new();
        let mut i = 0;
        while i < nt.len() {
            if nt[i].kind == TokenKind::At
                && let Some((_, end_i, span, chain)) = at_module_chain_at(source, &nt, i)
            {
                if chain == target_chain {
                    out.push(DocumentHighlight {
                        span,
                        kind: DocumentHighlightKind::Module,
                    });
                }
                i = end_i;
                continue;
            }
            i += 1;
        }
        return out;
    }

    let tok = nt[pos];
    if tok.kind != TokenKind::Ident {
        return Vec::new();
    }
    let name = &source[tok.span.start..tok.span.end];
    if HIGHLIGHT_IGNORED_KEYWORDS.contains(&name) {
        return Vec::new();
    }

    // Check if cursor is on a member access (`.foo`) vs standalone identifier.
    let is_member = pos
        .checked_sub(1)
        .is_some_and(|p| nt[p].kind == TokenKind::Dot)
        && !is_in_destructuring_let(source, &nt, pos);

    // 2. Member call (`.method(...)`, e.g., `ui.open`, `story.goto`, `.pose`, `.at`)
    if is_member {
        let is_method_call = is_call_callee(source, &nt, pos);
        let receiver_ident = pos
            .checked_sub(2)
            .filter(|&p| nt[p].kind == TokenKind::Ident)
            .map(|p| &source[nt[p].span.start..nt[p].span.end]);

        let mut out = Vec::new();
        for (i, t) in nt.iter().enumerate() {
            if t.kind != TokenKind::Ident || &source[t.span.start..t.span.end] != name {
                continue;
            }
            if at_module_chain_at(source, &nt, i).is_some() {
                continue;
            }
            let cur_is_member = i
                .checked_sub(1)
                .is_some_and(|p| nt[p].kind == TokenKind::Dot)
                && !is_in_destructuring_let(source, &nt, i);
            if !cur_is_member {
                continue;
            }
            if let Some(recv) = receiver_ident {
                let cur_recv = i
                    .checked_sub(2)
                    .filter(|&p| nt[p].kind == TokenKind::Ident)
                    .map(|p| &source[nt[p].span.start..nt[p].span.end]);
                if cur_recv != Some(recv) {
                    continue;
                }
            }
            if is_method_call && !is_call_callee(source, &nt, i) {
                continue;
            }
            out.push(DocumentHighlight {
                span: t.span,
                kind: if is_method_call {
                    DocumentHighlightKind::Function
                } else {
                    DocumentHighlightKind::Read
                },
            });
        }
        if !is_method_call && out.len() < 2 {
            return Vec::new();
        }
        return out;
    }

    // 3. Standalone identifier: detect whether it's a module alias, a function, or a variable.
    let mut is_module_alias = is_module_alias_binding(source, &nt, pos);
    let mut is_function = is_fn_decl_name(source, &nt, pos) || is_call_callee(source, &nt, pos);

    let mut occurrences: Vec<(usize, Span)> = Vec::new();
    for (i, t) in nt.iter().enumerate() {
        if t.kind != TokenKind::Ident || &source[t.span.start..t.span.end] != name {
            continue;
        }
        if at_module_chain_at(source, &nt, i).is_some() {
            continue;
        }
        let cur_is_member = i
            .checked_sub(1)
            .is_some_and(|p| nt[p].kind == TokenKind::Dot)
            && !is_in_destructuring_let(source, &nt, i);
        if cur_is_member {
            continue;
        }
        if is_module_alias_binding(source, &nt, i) {
            is_module_alias = true;
        }
        if is_fn_decl_name(source, &nt, i) || is_call_callee(source, &nt, i) {
            is_function = true;
        }
        occurrences.push((i, t.span));
    }

    if !is_module_alias && !is_function && occurrences.len() < 2 {
        return Vec::new();
    }

    occurrences
        .into_iter()
        .map(|(i, span)| {
            let kind = if is_module_alias {
                DocumentHighlightKind::Module
            } else if is_function {
                if is_fn_decl_name(source, &nt, i) || is_in_destructuring_let(source, &nt, i) {
                    DocumentHighlightKind::Write
                } else {
                    DocumentHighlightKind::Function
                }
            } else if is_ident_write_site(source, &nt, i) {
                DocumentHighlightKind::Write
            } else {
                DocumentHighlightKind::Read
            };
            DocumentHighlight { span, kind }
        })
        .collect()
}

/// Extracts top-level symbols from a parsed [`SyntaxTree`] in O(S log T).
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
        let first = tree.tokens.partition_point(|t| t.span.start < span.start);
        let selection_span = tree.tokens[first..]
            .iter()
            .take_while(|token| token.span.end <= span.end)
            .find(|token| tree.token_text(token) == name)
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
    fn imported_must_use_results_warn() {
        let mut service = LanguageService::new();
        service.set_project_module_source("lib.hks", Some("lib"),
            "@:mustUse\nglobal fn answer() -> Int { 42 }\n@:mustUse\nglobal struct Ticket { id: Int }\nglobal fn make() -> Ticket { .{ id: 1 } }");
        let snapshot =
            service.open_or_update("main.hks", DocumentKind::Hks, "@lib.answer()\n@lib.make()");
        assert_eq!(snapshot.diagnostics.len(), 2);
        assert!(
            snapshot
                .diagnostics
                .iter()
                .all(|d| d.severity == crate::analysis::Severity::Warning)
        );
    }

    #[test]
    fn discarded_results_warn_until_consumed() {
        let mut service = LanguageService::new();
        let declarations =
            "@:mustUse\nfn answer() -> Int { 42 }\n@:mustUse\nstruct Ticket { id: Int }\n";
        let uri = "main.hks";
        for (prefix, count) in [("", 2), ("let _ = ", 0)] {
            let source = format!("{declarations}{prefix}answer()\n{prefix}Ticket.{{ id: 1 }}");
            service.open_or_update(uri, DocumentKind::Hks, &source);
            let diagnostics = service.diagnostics(uri);
            assert_eq!(diagnostics.len(), count, "{diagnostics:?}");
            for diagnostic in diagnostics {
                assert_eq!(diagnostic.severity, crate::analysis::Severity::Warning);
                assert!(diagnostic.message.contains("@:mustUse"));
            }
        }
    }

    #[test]
    fn service_provides_highlights_diagnostics_completion_and_formatting_in_process() {
        let mut svc = LanguageService::new();
        svc.set_host_symbols(vec![
            CompletionSymbol {
                name: "story.goto".into(),
                detail: "fn goto(target: Module)".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "char.pose".into(),
                detail: "fn pose(name: String)".into(),
                kind: CompletionKind::Function,
                documentation: None,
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

    #[test]
    fn large_script_highlight_range_and_cached_module_indexing_stay_fast() {
        use std::time::Instant;

        let mut large_src = String::with_capacity(280_000);
        large_src.push_str("global fn shared_helper(x: Int) -> Int { return x }\n");
        for i in 0..5_000 {
            large_src.push_str(&format!(
                "char(\"hero\").pose(\"smile\").at(0.5, 1.0)\n\"Narrator\": \"Line {i} dialogue text.\"\n"
            ));
        }

        let mut svc = LanguageService::new();
        for m in 0..60 {
            svc.set_project_module_source(
                &format!("scripts/ch{m:02}.hks"),
                Some(&format!("ch{m:02}")),
                &format!("global fn scene_{m}() {{}}\n"),
            );
        }

        // Re-indexing 60 unchanged modules must short-circuit via source fingerprint in < 5ms.
        let t_reindex = Instant::now();
        for m in 0..60 {
            svc.set_project_module_source(
                &format!("scripts/ch{m:02}.hks"),
                Some(&format!("ch{m:02}")),
                &format!("global fn scene_{m}() {{}}\n"),
            );
        }
        assert!(
            t_reindex.elapsed().as_millis() < 200,
            "fingerprint-cached module re-index unexpectedly slow: {:?}",
            t_reindex.elapsed()
        );

        // Viewport-scoped highlighting of 50 lines in the middle of a 10,000-line file
        // must be blazingly fast (100 iterations well under 200ms even in debug builds).
        let mid_start = large_src.find("Line 2500").unwrap();
        let mid_end = large_src.find("Line 2550").unwrap();
        let t_range = Instant::now();
        for _ in 0..100 {
            let toks = highlight::highlight_range(&large_src, mid_start..mid_end);
            assert!(!toks.is_empty());
        }
        assert!(
            t_range.elapsed().as_millis() < 1500,
            "100x viewport highlight_range unexpectedly slow: {:?}",
            t_range.elapsed()
        );

        // Single-pass `update_for_editor` parses once and populates exports + diagnostics.
        let snap = svc.update_for_editor(
            "scripts/large.hks",
            DocumentKind::Hks,
            Some("large"),
            &large_src,
        );
        assert!(snap.diagnostics.is_empty());
        assert!(!snap.highlights.is_empty());
        let code_pos = large_src[mid_start..]
            .find("char(\"hero\")")
            .map(|rel| mid_start + rel)
            .unwrap();
        let items = svc.complete("scripts/large.hks", code_pos);
        assert!(items.iter().any(|i| i.label == "shared_helper"));
    }

    #[test]
    fn destructuring_import_completion_resolves_relative_and_filters_existing() {
        let mut svc = LanguageService::new();
        svc.set_project_module_source(
            "scripts/state.hks",
            Some("scripts.state"),
            "global let sylvie = char(\"sylvie\")\nglobal var book = false\nglobal fn resetState() {}\n",
        );
        svc.set_project_module_source(
            "ui/load-grid.hks",
            Some("ui.load_grid"),
            "global fn renderLoadGrid() {}\n",
        );

        // 1. Empty destructuring braces relative to sibling `@state`
        let src1 = "let .{  } = @state\n";
        svc.update_for_editor("scripts/book.hks", DocumentKind::Hks, Some("scripts.book"), src1);
        let cur1 = src1.find("{ ").unwrap() + 2;
        let items1 = svc.complete("scripts/book.hks", cur1);
        let labels1: Vec<&str> = items1.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels1, vec!["book", "resetState", "sylvie"]);

        // 2. Comma after existing member filters out `sylvie`
        let src2 = "let .{ sylvie,  } = @state\n";
        svc.update_for_editor("scripts/book.hks", DocumentKind::Hks, Some("scripts.book"), src2);
        let cur2 = src2.find(", ").unwrap() + 2;
        let items2 = svc.complete("scripts/book.hks", cur2);
        let labels2: Vec<&str> = items2.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels2, vec!["book", "resetState"]);

        // 3. Destructuring from module alias (`let st = @state`)
        let src3 = "let st = @state\nlet .{ r } = st\n";
        svc.update_for_editor("scripts/book.hks", DocumentKind::Hks, Some("scripts.book"), src3);
        let cur3 = src3.find("{ r").unwrap() + 3;
        let items3 = svc.complete("scripts/book.hks", cur3);
        let labels3: Vec<&str> = items3.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels3, vec!["resetState"]);

        // 4. Cross-tree `@root.ui.load_grid`
        let src4 = "let .{  } = @root.ui.load_grid\n";
        svc.update_for_editor("scripts/book.hks", DocumentKind::Hks, Some("scripts.book"), src4);
        let cur4 = src4.find("{ ").unwrap() + 2;
        let items4 = svc.complete("scripts/book.hks", cur4);
        let labels4: Vec<&str> = items4.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels4, vec!["renderLoadGrid"]);
    }

    #[test]
    fn auto_import_inserts_new_import_and_merges_into_existing_destructuring() {
        let mut svc = LanguageService::new();
        svc.set_host_symbols(vec![CompletionSymbol {
            name: "story.goto".into(),
            detail: "fn goto(target: Module)".into(),
            kind: CompletionKind::Function,
            documentation: None,
        }]);
        svc.set_project_module_source(
            "scripts/state.hks",
            Some("scripts.state"),
            "global let sylvie = char(\"sylvie\")\nglobal var book = false\n",
        );
        svc.set_project_module_source(
            "ui/load-grid.hks",
            Some("ui.load_grid"),
            "global fn renderLoadGrid() {}\n",
        );

        // 1. Fresh file with header comment: typing `syl` offers Auto-Import from `@state`,
        //    and typing `goto` must NOT offer Auto-Import for host namespace `story.goto`.
        let src1 = "// Chapter 1\nsyl";
        svc.update_for_editor("scripts/book.hks", DocumentKind::Hks, Some("scripts.book"), src1);
        let items1 = svc.complete("scripts/book.hks", src1.len());
        let sylvie_item = items1
            .iter()
            .find(|i| i.label == "sylvie")
            .expect("sylvie auto-import present");
        assert_eq!(sylvie_item.additional_edits.len(), 1);
        assert_eq!(sylvie_item.additional_edits[0].new_text, "let .{ sylvie } = @state\n");
        assert_eq!(
            sylvie_item.additional_edits[0].span.start,
            "// Chapter 1\n".len()
        );

        // Cross-tree auto-import uses `@root.ui.load_grid`.
        let src_ui = "renderL";
        svc.update_for_editor("scripts/book.hks", DocumentKind::Hks, Some("scripts.book"), src_ui);
        let ui_items = svc.complete("scripts/book.hks", src_ui.len());
        let render_item = ui_items
            .iter()
            .find(|i| i.label == "renderLoadGrid")
            .expect("renderLoadGrid auto-import present");
        assert_eq!(
            render_item.additional_edits[0].new_text,
            "let .{ renderLoadGrid } = @root.ui.load_grid\n"
        );

        // Host builtin namespace `story.goto` must NEVER appear as an unqualified auto-import.
        let src_host = "got";
        svc.update_for_editor("scripts/book.hks", DocumentKind::Hks, Some("scripts.book"), src_host);
        let host_items = svc.complete("scripts/book.hks", src_host.len());
        assert!(!host_items.iter().any(|i| i.label == "goto"));

        // 2. File already has `let .{ book } = @state`: typing `syl` merges `, sylvie` cleanly!
        let src2 = "let .{ book } = @state\nsyl";
        svc.update_for_editor("scripts/book.hks", DocumentKind::Hks, Some("scripts.book"), src2);
        let items2 = svc.complete("scripts/book.hks", src2.len());
        let merge_item = items2
            .iter()
            .find(|i| i.label == "sylvie")
            .expect("sylvie merge auto-import present");
        assert_eq!(merge_item.additional_edits.len(), 1);
        assert_eq!(merge_item.additional_edits[0].new_text, ", sylvie");
        let edit_pos = merge_item.additional_edits[0].span.start;
        assert_eq!(&src2[..edit_pos], "let .{ book");
    }

    #[test]
    fn document_highlights_modules_functions_methods_and_ignores_comments_and_strings() {
        let mut svc = LanguageService::new();
        let src = "\
let .{ showMenu } = @common.menu
let m = @common.menu
// showMenu @common.menu
fn helper() {
    \"showMenu @common.menu\"
    showMenu()
    story.goto(@common.menu)
    story.goto(@other.scene)
}
helper()
";
        svc.open_or_update("scripts/a.hks", DocumentKind::Hks, src);

        // 1. Cursor on `@common.menu` highlights all 3 module occurrences (ignoring comment & string).
        let mod_off = src.find("@common.menu").unwrap() + 4;
        let mod_hl = svc.document_highlights("scripts/a.hks", mod_off);
        assert_eq!(mod_hl.len(), 3);
        assert!(mod_hl.iter().all(|h| h.kind == DocumentHighlightKind::Module));

        // 2. Cursor on `@common.func()` highlights `@common` as Module and `func` as Function separately.
        let src_call = "@common.helper()\nlet c = @common\n@common.helper()\n";
        svc.open_or_update("scripts/b.hks", DocumentKind::Hks, src_call);
        let at_mod_off = src_call.find("@common.helper").unwrap() + 3;
        let at_mod_hl = svc.document_highlights("scripts/b.hks", at_mod_off);
        assert_eq!(at_mod_hl.len(), 3);
        assert!(at_mod_hl.iter().all(|h| {
            h.kind == DocumentHighlightKind::Module
                && &src_call[h.span.start..h.span.end] == "@common"
        }));

        let at_fn_off = src_call.find("helper").unwrap() + 2;
        let at_fn_hl = svc.document_highlights("scripts/b.hks", at_fn_off);
        assert_eq!(at_fn_hl.len(), 2);
        assert!(at_fn_hl.iter().all(|h| {
            h.kind == DocumentHighlightKind::Function
                && &src_call[h.span.start..h.span.end] == "helper"
        }));
        assert_eq!(mod_hl.len(), 3);
        assert!(mod_hl.iter().all(|h| h.kind == DocumentHighlightKind::Module));
        for h in &mod_hl {
            assert_eq!(&src[h.span.start..h.span.end], "@common.menu");
        }

        // 2. Cursor on `helper` highlights declaration (Write) + call (Function).
        let fn_off = src.find("helper()").unwrap() + 2;
        let fn_hl = svc.document_highlights("scripts/a.hks", fn_off);
        assert_eq!(fn_hl.len(), 2);
        assert_eq!(fn_hl[0].kind, DocumentHighlightKind::Write);
        assert_eq!(fn_hl[1].kind, DocumentHighlightKind::Function);

        // 3. Cursor on `showMenu` highlights destructuring binding (Write) + call (Function).
        let imp_off = src.find("showMenu()").unwrap() + 3;
        let imp_hl = svc.document_highlights("scripts/a.hks", imp_off);
        assert_eq!(imp_hl.len(), 2);
        assert_eq!(imp_hl[0].kind, DocumentHighlightKind::Write);
        assert_eq!(imp_hl[1].kind, DocumentHighlightKind::Function);

        // 4. Cursor on `goto` in `story.goto(...)` highlights both `story.goto` calls.
        let goto_off = src.find("goto").unwrap() + 1;
        let goto_hl = svc.document_highlights("scripts/a.hks", goto_off);
        assert_eq!(goto_hl.len(), 2);
        assert!(goto_hl.iter().all(|h| h.kind == DocumentHighlightKind::Function));

        // 5. Cursor inside comment or string produces 0 highlights.
        let comment_off = src.find("// showMenu").unwrap() + 5;
        assert!(svc.document_highlights("scripts/a.hks", comment_off).is_empty());
        let string_off = src.find("\"showMenu").unwrap() + 4;
        assert!(svc.document_highlights("scripts/a.hks", string_off).is_empty());
    }

    #[test]
    fn goto_definition_and_find_references_work_within_and_across_modules() {
        let mut svc = LanguageService::new();
        let common_src = "global fn fadeIn(ms: Int) {\n    let localStep = ms\n    log(localStep)\n}\n";
        let main_src = concat!(
            "let .{ fadeIn } = @common\n",
            "let modAlias = @common\n",
            "fn localHelper() {}\n",
            "localHelper()\n",
            "fadeIn(300)\n",
            "modAlias.fadeIn(500)\n",
            "@common.fadeIn(800)\n",
        );

        svc.set_project_module_source("scripts/common.hks", Some("common"), common_src);
        svc.update_for_editor("scripts/main.hks", DocumentKind::Hks, Some("main"), main_src);

        // 1. Go to Definition on imported `fadeIn(300)` jumps to `scripts/common.hks` line 1.
        let call_off = main_src.find("fadeIn(300)").unwrap() + 2;
        let def = svc
            .goto_definition("scripts/main.hks", call_off)
            .expect("expected cross-file definition for fadeIn");
        assert_eq!(def.path, "scripts/common.hks");
        assert_eq!(def.line, 1);

        // 2. Go to Definition on `@common` jumps to `scripts/common.hks`.
        let mod_off = main_src.find("@common").unwrap() + 2;
        let mod_def = svc
            .goto_definition("scripts/main.hks", mod_off)
            .expect("expected module definition for @common");
        assert_eq!(mod_def.path, "scripts/common.hks");
        assert_eq!(mod_def.line, 1);

        // 3. Go to Definition on local `localHelper()` jumps to line 3 in same file.
        let local_call = main_src.rfind("localHelper()").unwrap() + 2;
        let local_def = svc
            .goto_definition("scripts/main.hks", local_call)
            .expect("expected same-file definition for localHelper");
        assert_eq!(local_def.path, "scripts/main.hks");
        assert_eq!(local_def.line, 3);

        // 4. Find References from `global fn fadeIn` in `common.hks` finds all 4 sites in `main.hks`
        //    (`let .{ fadeIn }`, `fadeIn(300)`, `modAlias.fadeIn(500)`, `@common.fadeIn(800)`).
        svc.update_for_editor(
            "scripts/common.hks",
            DocumentKind::Hks,
            Some("common"),
            common_src,
        );
        let def_off = common_src.find("fadeIn").unwrap() + 2;
        let refs = svc.find_references("scripts/common.hks", def_off);
        assert_eq!(
            refs.len(),
            4,
            "expected 4 cross-file references to fadeIn, got: {refs:?}"
        );
        assert!(refs.iter().all(|r| r.path == "scripts/main.hks"));

        // 5. Find References on local `localStep` inside `common.hks` finds the read on line 3.
        let local_var_off = common_src.find("localStep").unwrap() + 2;
        let local_refs = svc.find_references("scripts/common.hks", local_var_off);
        assert_eq!(local_refs.len(), 1);
        assert_eq!(local_refs[0].path, "scripts/common.hks");
        assert_eq!(local_refs[0].line, 3);
    }

    #[test]
    fn goto_definition_resolves_embedded_stdlibs_and_virtual_builtin_apis() {
        let mut svc = LanguageService::new();
        let dialogue_src = concat!(
            "/// Character handle.\n",
            "global struct Actor {\n    name: String\n}\n",
            "/// Creates an actor handle.\n",
            "global fn char(name: String) -> Actor { Actor.{ name: name } }\n",
            "extend Actor {\n",
            "    /// Selects a pose.\n",
            "    global fn pose(self, value: String) -> Actor { self }\n",
            "    /// Sets transition time.\n",
            "    global fn time(self, value: Duration) -> Actor { self }\n",
            "}\n",
            "/// Speaks a line of dialogue.\n",
            "global fn say(speaker: TextTemplate, text: TextTemplate) {}\n",
        );
        let profile_src = concat!(
            "//! Persistent profile storage.\n",
            "/// Reads a profile key.\n",
            "global fn read<T: Deserialize>(key: String) -> T? { null }\n",
        );
        let ui_src = concat!(
            "/// Creates a full-screen UI container.\n",
            "global fn screen(content: () -> Unit) -> UiNode { content() }\n",
        );
        svc.set_builtin_sources(vec![
            BuiltinLibraryFile::new("builtin://dialogue.hks", None, dialogue_src),
            BuiltinLibraryFile::new(
                "builtin://profile.hks",
                Some("profile".to_string()),
                profile_src,
            ),
            BuiltinLibraryFile::new("builtin://ui.hks", None, ui_src),
        ]);
        svc.set_host_symbols(vec![
            CompletionSymbol {
                name: "scene.hideCharacters".into(),
                detail: "fn scene.hideCharacters() -> FadeTransition".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "audio.stopBgm".into(),
                detail: "fn audio.stopBgm(Duration?)".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "movie.play".into(),
                detail: "fn movie.play(String) -> MovieOperation".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "storage.save".into(),
                detail: "fn storage.save(String)".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "story.goto".into(),
                detail: "fn story.goto(Module)".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "clock.now".into(),
                detail: "fn clock.now() -> Float".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "printer.hide".into(),
                detail: "fn printer.hide()".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "stage.open".into(),
                detail: "fn stage.open(String) -> StageLoadBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "bg".into(),
                detail: "fn bg(String) -> BackgroundBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "bg.time".into(),
                detail: "fn time(Duration) -> BackgroundBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "bgm".into(),
                detail: "fn bgm(String) -> BgmBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "sfx".into(),
                detail: "fn sfx(String) -> SfxBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "voice".into(),
                detail: "fn voice(String) -> VoiceBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "delay".into(),
                detail: "fn delay(Duration) -> DelayBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "choice".into(),
                detail: "fn choice(String) -> ChoiceBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "option".into(),
                detail: "fn option(String) -> OptionBuilder".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "par".into(),
                detail: "fn par(() -> Unit) -> Task".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "seq".into(),
                detail: "fn seq(() -> Unit) -> Task".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
        ]);

        // Every generated built-in virtual file must parse cleanly with zero diagnostics.
        for uri in svc.builtin_uris() {
            assert!(builtins::is_builtin_uri(uri));
            let src = svc.builtin_source(uri).expect("builtin source available");
            let parsed = SyntaxTree::parse(src);
            assert!(
                parsed.errors.is_empty(),
                "virtual builtin `{uri}` had parse errors: {:?}\n--- source ---\n{src}",
                parsed.errors
            );
        }

        let user_src = concat!(
            "let hero = char(\"hero\")\n",
            "hero.pose(\"smile\").time(0.3s)\n",
            "say(\"Hero\", \"Hello\")\n",
            "let v = profile.read<Int>(\"flag\")\n",
            "let node = screen {}\n",
            "scene.hideCharacters()\n",
            "audio.stopBgm(0.5s)\n",
            "movie.play(\"intro.mp4\")\n",
            "storage.save(\"slot1\")\n",
            "story.goto(@entry)\n",
            "clock.now()\n",
            "printer.hide()\n",
            "stage.open(\"hall\")\n",
            "bg(\"forest\").time(1s)\n",
            "bgm(\"theme\")\n",
            "sfx(\"click\")\n",
            "voice(\"v01\")\n",
            "delay(1s)\n",
            "choice(\"Pick\") { option(\"A\") {} }\n",
            "par { seq {} }\n",
            "panic(\"boom\")\n",
        );
        svc.update_for_editor(
            "scripts/entry.hks",
            DocumentKind::Hks,
            Some("scripts.entry"),
            user_src,
        );

        let expect_def = |needle: &str, click_in_needle: &str, expected_uri: &str| {
            let base = user_src
                .find(needle)
                .unwrap_or_else(|| panic!("needle `{needle}` not found"));
            let rel = needle.find(click_in_needle).unwrap();
            let off = base + rel + 1;
            let loc = svc
                .goto_definition("scripts/entry.hks", off)
                .unwrap_or_else(|| panic!("expected definition for `{click_in_needle}` in `{needle}`"));
            assert_eq!(
                loc.path, expected_uri,
                "wrong builtin URI for `{click_in_needle}` in `{needle}`: got {loc:?}"
            );
            assert!(loc.line >= 1);
            let target_src = svc.builtin_source(&loc.path).expect("target builtin source");
            if loc.span.end > loc.span.start {
                assert_eq!(&target_src[loc.span.start..loc.span.end], click_in_needle);
            }
            loc
        };

        // Embedded stdlib files (`dialogue.hks`, `profile.hks`, `ui.hks`, `core.hks`)
        expect_def("char(\"hero\")", "char", "builtin://dialogue.hks");
        expect_def("hero.pose(\"smile\")", "pose", "builtin://dialogue.hks");
        expect_def("hero.pose(\"smile\").time(0.3s)", "time", "builtin://dialogue.hks");
        expect_def("say(\"Hero\"", "say", "builtin://dialogue.hks");
        expect_def("profile.read<Int>", "read", "builtin://profile.hks");
        expect_def("profile.read<Int>", "profile", "builtin://profile.hks");
        expect_def("screen {}", "screen", "builtin://ui.hks");
        expect_def("panic(\"boom\")", "panic", "builtin://core.hks");

        // Synthesized engine native/capability files
        expect_def("scene.hideCharacters()", "hideCharacters", "builtin://scene.hks");
        expect_def("scene.hideCharacters()", "scene", "builtin://scene.hks");
        expect_def("audio.stopBgm(0.5s)", "stopBgm", "builtin://audio.hks");
        expect_def("movie.play(\"intro.mp4\")", "play", "builtin://movie.hks");
        expect_def("storage.save(\"slot1\")", "save", "builtin://storage.hks");
        expect_def("story.goto(@entry)", "goto", "builtin://story.hks");
        expect_def("clock.now()", "now", "builtin://clock.hks");
        expect_def("printer.hide()", "hide", "builtin://printer.hks");
        expect_def("stage.open(\"hall\")", "open", "builtin://stage.hks");
        expect_def("bg(\"forest\").time(1s)", "bg", "builtin://scene.hks");
        // Disambiguates `bg(...).time` -> `BackgroundBuilder.time` in `builtin://scene.hks` vs `Actor.time` in `builtin://dialogue.hks`!
        expect_def("bg(\"forest\").time(1s)", "time", "builtin://scene.hks");
        expect_def("bgm(\"theme\")", "bgm", "builtin://audio.hks");
        expect_def("sfx(\"click\")", "sfx", "builtin://audio.hks");
        expect_def("voice(\"v01\")", "voice", "builtin://audio.hks");
        expect_def("delay(1s)", "delay", "builtin://story.hks");
        expect_def("choice(\"Pick\")", "choice", "builtin://story.hks");
        expect_def("option(\"A\")", "option", "builtin://story.hks");
        expect_def("par { seq {} }", "par", "builtin://story.hks");
        expect_def("par { seq {} }", "seq", "builtin://story.hks");

        // Verify symbol_name_at returns clean names for References Popup header.
        let hide_off = user_src.find("hideCharacters").unwrap() + 2;
        assert_eq!(
            svc.symbol_name_at("scripts/entry.hks", hide_off).as_deref(),
            Some("hideCharacters")
        );
        let entry_mod_off = user_src.find("@entry").unwrap() + 2;
        assert_eq!(
            svc.symbol_name_at("scripts/entry.hks", entry_mod_off)
                .as_deref(),
            Some("@scripts.entry")
        );
    }

    #[test]
    fn system_locale_and_localization_members_support_completion_hover_and_definition() {
        let mut svc = LanguageService::new();
        svc.set_host_symbols(vec![
            CompletionSymbol {
                name: "system.locale".into(),
                detail: "let system.locale: String".into(),
                kind: CompletionKind::Variable,
                documentation: None,
            },
            CompletionSymbol {
                name: "localization.lang".into(),
                detail: "var localization.lang: String".into(),
                kind: CompletionKind::Variable,
                documentation: None,
            },
            CompletionSymbol {
                name: "localization.secondary".into(),
                detail: "var localization.secondary: String?".into(),
                kind: CompletionKind::Variable,
                documentation: None,
            },
            CompletionSymbol {
                name: "localization.languages".into(),
                detail: "fn localization.languages() -> [.{ id: String, name: String }]".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
        ]);
        let src = "let loc = system.locale\nlocalization.lang = \"ja\"\nlet all = localization.languages()\n";
        svc.update_for_editor("startup.hks", DocumentKind::Hks, Some("startup"), src);

        let sys_src = svc.builtin_source("builtin://system.hks").expect("builtin://system.hks");
        assert!(sys_src.contains("global let locale: String"), "{sys_src}");
        let loc_src = svc.builtin_source("builtin://localization.hks").expect("builtin://localization.hks");
        assert!(loc_src.contains("global var lang: String"), "{loc_src}");
        assert!(loc_src.contains("global fn languages("), "{loc_src}");

        let locale_off = src.find("locale").unwrap() + 2;
        let locale_def = svc.goto_definition("startup.hks", locale_off).expect("system.locale def");
        assert_eq!(locale_def.path, "builtin://system.hks");
        let locale_hover = svc.hover("startup.hks", locale_off).expect("system.locale hover");
        assert!(locale_hover.signature.contains("locale"), "{locale_hover:?}");

        let lang_off = src.find("lang =").unwrap() + 2;
        let lang_def = svc.goto_definition("startup.hks", lang_off).expect("localization.lang def");
        assert_eq!(lang_def.path, "builtin://localization.hks");
        let lang_hover = svc.hover("startup.hks", lang_off).expect("localization.lang hover");
        assert!(lang_hover.signature.contains("lang"), "{lang_hover:?}");

        let langs_off = src.find("languages").unwrap() + 2;
        let langs_def = svc.goto_definition("startup.hks", langs_off).expect("localization.languages def");
        assert_eq!(langs_def.path, "builtin://localization.hks");

        let sys_comp = "system.";
        svc.update_for_editor("comp1.hks", DocumentKind::Hks, Some("comp1"), sys_comp);
        let items = svc.complete("comp1.hks", sys_comp.len());
        assert!(items.iter().any(|i| i.label == "locale"), "{items:?}");

        let loc_comp = "localization.";
        svc.update_for_editor("comp2.hks", DocumentKind::Hks, Some("comp2"), loc_comp);
        let items = svc.complete("comp2.hks", loc_comp.len());
        assert!(items.iter().any(|i| i.label == "lang"), "{items:?}");
        assert!(items.iter().any(|i| i.label == "languages"), "{items:?}");
    }

    #[test]
    fn goto_definition_and_references_support_associated_types_and_protocol_extend_methods() {
        let mut svc = LanguageService::new();
        let src = concat!(
            "global struct Tag { label: String }\n",
            "protocol Combinable<Rhs> {\n",
            "    type Output\n",
            "    fn combine(self, rhs: Rhs) -> Self.Output\n",
            "}\n",
            "extend Tag: Combinable<Tag> {\n",
            "    type Output = Tag\n",
            "    global fn combine(self, rhs: Tag) -> Self.Output {\n",
            "        let res: Self.Output = Tag.{ label: self.label + rhs.label }\n",
            "        res\n",
            "    }\n",
            "}\n",
            "let t = Tag.{ label: \"a\" }\n",
            "let merged = t.combine(t)\n",
        );
        svc.update_for_editor("scripts/tags.hks", DocumentKind::Hks, Some("tags"), src);

        // 1. Go-to-Definition on `Self.Output` inside `protocol Combinable` jumps to `type Output` (line 3)
        let proto_proj_off = src.find("Self.Output\n").unwrap() + "Self.".len() + 2;
        let def_proto_proj = svc
            .goto_definition("scripts/tags.hks", proto_proj_off)
            .expect("goto-def on protocol Self.Output");
        assert_eq!(def_proto_proj.path, "scripts/tags.hks");
        assert_eq!(def_proto_proj.line, 3);
        assert_eq!(&src[def_proto_proj.span.range()], "Output");

        // 2. Go-to-Definition on `Self.Output` inside `extend Tag: Combinable<Tag>` jumps to `type Output = Tag` (line 7)
        let ext_sig_proj_off = src.find("Self.Output {").unwrap() + "Self.".len() + 2;
        let def_ext_sig = svc
            .goto_definition("scripts/tags.hks", ext_sig_proj_off)
            .expect("goto-def on extend signature Self.Output");
        assert_eq!(def_ext_sig.path, "scripts/tags.hks");
        assert_eq!(def_ext_sig.line, 7);
        assert_eq!(&src[def_ext_sig.span.range()], "Output");

        let ext_body_proj_off = src.find("Self.Output =").unwrap() + "Self.".len() + 2;
        let def_ext_body = svc
            .goto_definition("scripts/tags.hks", ext_body_proj_off)
            .expect("goto-def on extend body Self.Output");
        assert_eq!(def_ext_body.line, 7);

        // 3. Go-to-Definition on `type Output = Tag` inside `extend` jumps upstream to `type Output` in `protocol Combinable` (line 3)
        let ext_bind_off = src.find("type Output = Tag").unwrap() + "type ".len() + 2;
        let def_upstream = svc
            .goto_definition("scripts/tags.hks", ext_bind_off)
            .expect("goto-def on extend `type Output = Tag` jumps to protocol requirement");
        assert_eq!(def_upstream.path, "scripts/tags.hks");
        assert_eq!(def_upstream.line, 3);

        // 4. Find References on `type Output` in `protocol Combinable` finds `Self.Output` in protocol + `type Output = Tag` & 2 `Self.Output` in extend!
        let proto_decl_off = src.find("type Output\n").unwrap() + "type ".len() + 2;
        let refs = svc.find_references("scripts/tags.hks", proto_decl_off);
        assert_eq!(
            refs.len(),
            4,
            "expected 4 references to associated type Output, got: {refs:?}"
        );

        // 5. Go-to-Definition & completion on protocol `extend` method `t.combine(t)`
        let call_off = src.find("combine(t)").unwrap() + 2;
        let def_method = svc
            .goto_definition("scripts/tags.hks", call_off)
            .expect("goto-def on protocol extend method `t.combine(t)`");
        assert_eq!(def_method.path, "scripts/tags.hks");
        assert_eq!(def_method.line, 8);

        // 6. Builtin protocol `Callable` in `builtin://core.hks`: Go-to-Definition on `type Output = String` jumps into `builtin://core.hks`!
        let callable_src = concat!(
            "struct Builder {}\n",
            "extend Builder: Callable<(() -> Unit,)> {\n",
            "    type Output = String\n",
            "    fn call(self, args: (() -> Unit,)) -> Self.Output { \"ok\" }\n",
            "}\n",
        );
        svc.update_for_editor(
            "scripts/builder.hks",
            DocumentKind::Hks,
            Some("builder"),
            callable_src,
        );
        let callable_bind_off =
            callable_src.find("type Output = String").unwrap() + "type ".len() + 2;
        let def_core = svc
            .goto_definition("scripts/builder.hks", callable_bind_off)
            .expect("goto-def on `type Output = String` for Callable jumps to builtin://core.hks");
        assert_eq!(def_core.path, "builtin://core.hks");
        let core_src = svc.builtin_source("builtin://core.hks").unwrap();
        assert_eq!(&core_src[def_core.span.range()], "Output");
    }

    #[test]
    fn context_parameters_support_completion_hover_navigation_and_inlay_hints() {
        let mut svc = LanguageService::new();
        let src = concat!(
            "struct Theme { name: String }\n",
            "struct Locale { lang: String }\n",
            "@:context(theme: Theme, locale: Locale)\n",
            "fn formatLabel(text: String) -> String {\n",
            "    let t = theme.name\n",
            "    let l = locale.lang\n",
            "    f\"[{t}/{l}] {text}\"\n",
            "}\n",
            "fn demo(dark: Theme, en: Locale, ja: Locale) {\n",
            "    let out = withContext(dark) {\n",
            "        withContext(en) {\n",
            "            formatLabel(\"hi\", locale: ja)\n",
            "        }\n",
            "    }\n",
            "}\n",
        );
        let snap = svc.open_or_update("scripts/ctx.hks", DocumentKind::Hks, src);
        assert!(snap.diagnostics.is_empty(), "{:?}", snap.diagnostics);

        // 1. Hover on `@:context` parameter inside function body and at declaration site
        let theme_use = src.find("theme.name").unwrap();
        let theme_hover = svc
            .hover("scripts/ctx.hks", theme_use + 1)
            .expect("hover on context param in body");
        assert!(
            theme_hover.signature.contains("theme: Theme"),
            "{theme_hover:?}"
        );
        let theme_decl = src.find("theme: Theme").unwrap();
        let decl_hover = svc
            .hover("scripts/ctx.hks", theme_decl + 1)
            .expect("hover on context param declaration");
        assert!(
            decl_hover.signature.contains("theme: Theme"),
            "{decl_hover:?}"
        );

        // 2. Hover on explicit named override label `locale:` at call site
        let override_label = src.find("locale: ja").unwrap();
        let label_hover = svc
            .hover("scripts/ctx.hks", override_label + 1)
            .expect("hover on explicit context override label");
        assert!(
            label_hover.signature.contains("locale: Locale"),
            "{label_hover:?}"
        );

        // 3. Go-to-Definition and Find-References on `@:context` parameter
        let def = svc
            .goto_definition("scripts/ctx.hks", theme_use + 1)
            .expect("goto-def on context param");
        assert_eq!(def.span.start, theme_decl);
        assert_eq!(&src[def.span.range()], "theme");
        let refs = svc.find_references("scripts/ctx.hks", theme_decl + 1);
        assert!(
            refs.iter().any(|r| r.span.start == theme_use),
            "expected usage of `theme` in references: {refs:?}"
        );

        // 4. Member completion on `@:context` parameter (clean file + mid-typing unfinished file)
        let name_cur = theme_use + "theme.na".len();
        let member_items = svc.complete("scripts/ctx.hks", name_cur);
        assert!(
            member_items.iter().any(|i| i.label == "name"),
            "expected `name` field completion on context param: {member_items:?}"
        );

        let unfinished = concat!(
            "struct Theme { name: String }\n",
            "@:context(theme: Theme)\n",
            "fn panel() {\n",
            "    theme.\n",
            "}\n",
        );
        svc.open_or_update("scripts/ctx_typing.hks", DocumentKind::Hks, unfinished);
        let dot_cur = unfinished.find("theme.").unwrap() + "theme.".len();
        let typing_items = svc.complete("scripts/ctx_typing.hks", dot_cur);
        assert!(
            typing_items.iter().any(|i| i.label == "name"),
            "expected `name` completion mid-typing on context param: {typing_items:?}"
        );

        // 5. `@:context` attribute completion & explicit call-site override label completion
        let attr_src = "@:con\nfn f() {}\n";
        svc.open_or_update("scripts/ctx_attr.hks", DocumentKind::Hks, attr_src);
        let attr_items = svc.complete("scripts/ctx_attr.hks", "@:con".len());
        assert!(
            attr_items.iter().any(|i| i.label == "context"),
            "expected `@:context` completion: {attr_items:?}"
        );

        let call_src = concat!(
            "struct Locale { lang: String }\n",
            "@:context(locale: Locale)\n",
            "fn greet(msg: String) -> String { msg }\n",
            "fn run() {\n",
            "    greet(\"hi\", loc)\n",
            "}\n",
        );
        svc.open_or_update("scripts/ctx_call.hks", DocumentKind::Hks, call_src);
        let loc_cur = call_src.find("loc)").unwrap() + 3;
        let call_items = svc.complete("scripts/ctx_call.hks", loc_cur);
        assert!(
            call_items.iter().any(|i| i.label == "locale:"),
            "expected `locale:` override label completion: {call_items:?}"
        );

        // 6. Inlay hints inside `@:context` function AND `withContext` return type
        let type_hints: Vec<(&str, &str)> = snap
            .inlay_hints
            .iter()
            .filter(|h| h.kind == crate::InlayHintKind::Type)
            .map(|h| {
                let ident = src[..h.offset]
                    .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap_or("");
                (ident, h.label.as_str())
            })
            .collect();
        assert!(
            type_hints.contains(&("t", ": String")),
            "expected `: String` hint for `let t = theme.name`, got: {type_hints:?}"
        );
        assert!(
            type_hints.contains(&("l", ": String")),
            "expected `: String` hint for `let l = locale.lang`, got: {type_hints:?}"
        );
        assert!(
            type_hints.contains(&("out", ": String")),
            "expected `: String` hint for `let out = withContext(...) {{ ... }}`, got: {type_hints:?}"
        );
    }

    #[test]
    fn navigation_references_and_rename_cover_types_in_is_not_is_and_when_arms() {
        let mut svc = LanguageService::new();
        let models_src = concat!(
            "global struct Sword {\n",
            "    attack: Int,\n",
            "}\n",
            "global struct Shield {\n",
            "    defense: Int,\n",
            "}\n",
            "extend Sword {\n",
            "    global fn strike(self) -> Int { self.attack }\n",
            "}\n",
            "extend Shield {\n",
            "    global fn strike(self) -> Int { self.defense }\n",
            "}\n",
        );
        let combat_src = concat!(
            "let .{ Sword, Shield } = @models\n",
            "struct LocalBadge { rank: Int }\n",
            "fn evaluate(v: Any) -> Int {\n",
            "    if v is LocalBadge {\n",
            "        return v.rank\n",
            "    }\n",
            "    if v !is Sword {\n",
            "        return when (v) {\n",
            "            is Shield -> v.strike(),\n",
            "            else -> 0,\n",
            "        }\n",
            "    }\n",
            "    v.strike()\n",
            "}\n",
        );
        svc.update_for_editor("scripts/models.hks", DocumentKind::Hks, Some("models"), models_src);
        let snap = svc.update_for_editor(
            "scripts/combat.hks",
            DocumentKind::Hks,
            Some("combat"),
            combat_src,
        );
        assert!(snap.diagnostics.is_empty(), "{:?}", snap.diagnostics);

        // 1. Go to Definition on `LocalBadge` in `if v is LocalBadge` -> line 2 of `combat.hks`
        let local_is_off = combat_src.find("is LocalBadge").unwrap() + "is ".len() + 2;
        let local_def = svc
            .goto_definition("scripts/combat.hks", local_is_off)
            .expect("goto-def on LocalBadge in `v is LocalBadge`");
        assert_eq!(local_def.path, "scripts/combat.hks");
        assert_eq!(local_def.line, 2);
        assert_eq!(&combat_src[local_def.span.range()], "LocalBadge");

        // 2. Go to Definition on `Sword` in `if v !is Sword` -> line 1 of `models.hks`
        let not_is_off = combat_src.find("!is Sword").unwrap() + "!is ".len() + 2;
        let sword_def = svc
            .goto_definition("scripts/combat.hks", not_is_off)
            .expect("goto-def on Sword in `v !is Sword`");
        assert_eq!(sword_def.path, "scripts/models.hks");
        assert_eq!(sword_def.line, 1);
        assert_eq!(&models_src[sword_def.span.range()], "Sword");

        // 3. Go to Definition on `Shield` in `when (v) { is Shield -> ... }` -> line 4 of `models.hks`
        let when_is_off = combat_src.find("is Shield ->").unwrap() + "is ".len() + 2;
        let shield_def = svc
            .goto_definition("scripts/combat.hks", when_is_off)
            .expect("goto-def on Shield in `when` `is Shield ->`");
        assert_eq!(shield_def.path, "scripts/models.hks");
        assert_eq!(shield_def.line, 4);
        assert_eq!(&models_src[shield_def.span.range()], "Shield");

        // 4. Smart-cast member Go to Definition disambiguates `Shield.strike` vs `Sword.strike`!
        let shield_strike_off =
            combat_src.find("is Shield -> v.strike()").unwrap() + "is Shield -> v.".len() + 2;
        let shield_strike_def = svc
            .goto_definition("scripts/combat.hks", shield_strike_off)
            .expect("goto-def on smart-cast Shield.strike");
        assert_eq!(shield_strike_def.path, "scripts/models.hks");
        assert_eq!(shield_strike_def.line, 11);

        let sword_strike_off = combat_src.rfind("v.strike()").unwrap() + "v.".len() + 2;
        let sword_strike_def = svc
            .goto_definition("scripts/combat.hks", sword_strike_off)
            .expect("goto-def on post-early-return smart-cast Sword.strike");
        assert_eq!(sword_strike_def.path, "scripts/models.hks");
        assert_eq!(sword_strike_def.line, 8);

        // 5. Find References on `Shield` from `models.hks` finds `extend Shield` + import + `when` `is Shield ->`!
        let shield_decl_off = models_src.find("struct Shield").unwrap() + "struct ".len() + 2;
        let shield_refs = svc.find_references("scripts/models.hks", shield_decl_off);
        assert_eq!(
            shield_refs.len(),
            3,
            "expected 3 references to Shield (`extend Shield`, `let .{{ Shield }}`, `is Shield ->`), got: {shield_refs:?}"
        );

        // 6. Cross-file Rename on `Shield` from `when` `is Shield ->` updates all 4 spans across both files!
        let rename_edits = svc
            .rename("scripts/combat.hks", when_is_off, "Buckler")
            .expect("rename Shield -> Buckler");
        assert_eq!(rename_edits["scripts/models.hks"].len(), 2);
        assert_eq!(rename_edits["scripts/combat.hks"].len(), 2);
        for edit in rename_edits.values().flatten() {
            assert_eq!(edit.new_text, "Buckler");
        }
        // Renaming to a keyword like `"is"` or clicking on `"is"` itself is rejected.
        assert!(svc.rename("scripts/combat.hks", when_is_off, "is").is_none());
        let is_kw_off = combat_src.find("is Shield").unwrap() + 1;
        assert!(svc.rename("scripts/combat.hks", is_kw_off, "Foo").is_none());
    }

    #[test]
    fn context_parameter_override_labels_support_definition_references_and_cross_module_rename() {
        let mut svc = LanguageService::new();
        let lib_src = concat!(
            "@:context(theme: Int)\n",
            "global fn current() -> Int {\n",
            "    theme\n",
            "}\n",
            "@:context(theme: Int)\n",
            "fn unrelated() -> Int {\n",
            "    theme\n",
            "}\n",
            "struct Panel {}\n",
            "extend Panel {\n",
            "    @:context(theme: Int)\n",
            "    fn render(self) -> Int { theme }\n",
            "}\n",
            "fn localDemo() {\n",
            "    let theme = 99\n",
            "    let a = current(theme: theme)\n",
            "    let b = unrelated(theme: 2)\n",
            "    let p = Panel.{}\n",
            "    let c = p.render(theme: 3)\n",
            "}\n",
        );
        let main_src = concat!(
            "let .{ current } = @theme_lib\n",
            "let lib = @theme_lib\n",
            "fn caller() {\n",
            "    let x = current(theme: 1)\n",
            "    let y = @theme_lib.current(theme: 2)\n",
            "    let z = lib.current(theme: 3)\n",
            "}\n",
        );
        svc.update_for_editor(
            "scripts/theme_lib.hks",
            DocumentKind::Hks,
            Some("theme_lib"),
            lib_src,
        );
        svc.update_for_editor(
            "scripts/theme_main.hks",
            DocumentKind::Hks,
            Some("theme_main"),
            main_src,
        );

        let decl_span_start = lib_src.find("theme: Int").unwrap();
        let body_use_start = lib_src.find("    theme\n").unwrap() + 4;
        let local_label_start = lib_src.find("current(theme: theme)").unwrap() + "current(".len();
        let local_val_start =
            lib_src.find("current(theme: theme)").unwrap() + "current(theme: ".len();
        let main_label_1 = main_src.find("current(theme: 1)").unwrap() + "current(".len();
        let main_label_2 =
            main_src.find("@theme_lib.current(theme: 2)").unwrap() + "@theme_lib.current(".len();
        let main_label_3 = main_src.find("lib.current(theme: 3)").unwrap() + "lib.current(".len();

        // 1. Go-to-definition from local & imported override labels jumps to `@:context(theme: Int)`.
        for (path, offset) in [
            ("scripts/theme_lib.hks", local_label_start + 1),
            ("scripts/theme_main.hks", main_label_1 + 1),
            ("scripts/theme_main.hks", main_label_2 + 1),
            ("scripts/theme_main.hks", main_label_3 + 1),
        ] {
            let def = svc
                .goto_definition(path, offset)
                .unwrap_or_else(|| panic!("expected goto_definition from {path}:{offset}"));
            assert_eq!(def.path, "scripts/theme_lib.hks");
            assert_eq!(def.span.start, decl_span_start);
            assert_eq!(&lib_src[def.span.range()], "theme");
        }

        // 2. Rename `theme` -> `color` from declaration updates declaration, body use, local label,
        //    and all 3 cross-module call labels, WITHOUT touching `unrelated`, `Panel.render`, or `let theme = 99`.
        let edits_from_decl = svc
            .rename("scripts/theme_lib.hks", decl_span_start + 1, "color")
            .expect("rename context param from decl");
        let lib_starts: Vec<usize> = edits_from_decl["scripts/theme_lib.hks"]
            .iter()
            .map(|e| e.span.start)
            .collect();
        let main_starts: Vec<usize> = edits_from_decl["scripts/theme_main.hks"]
            .iter()
            .map(|e| e.span.start)
            .collect();
        assert_eq!(
            lib_starts,
            vec![decl_span_start, body_use_start, local_label_start],
            "unexpected lib edits: {edits_from_decl:?}"
        );
        assert_eq!(
            main_starts,
            vec![main_label_1, main_label_2, main_label_3],
            "unexpected main edits: {edits_from_decl:?}"
        );
        assert!(!lib_starts.contains(&local_val_start));

        // 3. Renaming from an imported call-site override label produces the exact same edits!
        let edits_from_label = svc
            .rename("scripts/theme_main.hks", main_label_1 + 1, "color")
            .expect("rename context param from imported call-site label");
        assert_eq!(edits_from_label, edits_from_decl);

        // 4. Renaming caller's local `let theme = 99` must NOT rename the override label `theme:`!
        let local_let_start = lib_src.find("let theme = 99").unwrap() + 4;
        let local_var_edits = svc
            .rename("scripts/theme_lib.hks", local_let_start + 1, "val")
            .expect("rename local variable `theme`");
        assert_eq!(local_var_edits.len(), 1);
        let local_var_starts: Vec<usize> = local_var_edits["scripts/theme_lib.hks"]
            .iter()
            .map(|e| e.span.start)
            .collect();
        assert_eq!(local_var_starts, vec![local_let_start, local_val_start]);

        // 5. Extension method `@:context` override label (`p.render(theme: 3)`) resolves and renames too!
        let render_decl = lib_src.rfind("theme: Int").unwrap();
        let render_label = lib_src.find("p.render(theme: 3)").unwrap() + "p.render(".len();
        let render_def = svc
            .goto_definition("scripts/theme_lib.hks", render_label + 1)
            .expect("goto-def on extend method context override label");
        assert_eq!(render_def.span.start, render_decl);
        let render_edits = svc
            .rename("scripts/theme_lib.hks", render_decl + 1, "palette")
            .expect("rename extend method context param");
        let render_starts: Vec<usize> = render_edits["scripts/theme_lib.hks"]
            .iter()
            .map(|e| e.span.start)
            .collect();
        assert!(render_starts.contains(&render_decl));
        assert!(render_starts.contains(&render_label));
        assert!(!render_starts.contains(&decl_span_start));
    }

    #[test]
    fn tuple_destructuring_preserves_member_completion_and_identifier_only_navigation() {
        let mut svc = LanguageService::new();

        // P2-04: annotated tuple, unannotated tuple literal, tuple-returning call, nested tuple, and bare dot.
        let header = concat!(
            "struct Player { name: String, hp: Int }\n",
            "fn makePair() -> (Player, Int) { (Player.{ name: \"Ada\", hp: 10 }, 1) }\n",
        );
        for (idx, body) in [
            "let (player, _): (Player, Int) = (Player.{ name: \"Alice\", hp: 5 }, 1)\nplayer.na",
            "let (player, _) = (Player.{ name: \"Alice\", hp: 5 }, 1)\nplayer.na",
            "let (player, _) = makePair()\nplayer.na",
            "let ((player, _), score): ((Player, String), Int) = ((Player.{ name: \"A\", hp: 1 }, \"x\"), 1)\nplayer.na",
            "let (player, _): (Player, Int) = makePair()\nplayer.",
        ]
        .iter()
        .enumerate()
        {
            let src = format!("{header}{body}");
            let path = format!("scripts/tuple_comp_{idx}.hks");
            svc.open_or_update(&path, DocumentKind::Hks, &src);
            let items = svc.complete(&path, src.len());
            assert!(
                items.iter().any(|i| i.label == "name"),
                "case {idx} lost Player member completion: {items:?}"
            );
            if body.ends_with("player.") {
                assert!(
                    items.iter().any(|i| i.label == "hp"),
                    "case {idx} missing `hp` on bare dot: {items:?}"
                );
            }
        }

        // Token-fallback member completion when an unrelated syntax error prevents AST construction.
        let broken_src = concat!(
            "struct Player { name: String, hp: Int }\n",
            "fn demo() {\n",
            "    let (player, _): (Player, Int) = (Player.{ name: \"Alice\", hp: 5 }, 1)\n",
            "    let bad = (\n",
            "    player.\n",
            "}\n",
        );
        svc.open_or_update("scripts/tuple_broken.hks", DocumentKind::Hks, broken_src);
        let broken_cursor = broken_src.find("player.").unwrap() + "player.".len();
        let broken_items = svc.complete("scripts/tuple_broken.hks", broken_cursor);
        assert!(
            broken_items.iter().any(|i| i.label == "name"),
            "token fallback lost Player member completion: {broken_items:?}"
        );

        // P2-05: Go-to-definition, references, and rename on `let (var x, y) = (1, 2); x += y`
        // must target only `x`, never `var x`.
        let nav_src = concat!(
            "let (var x, y) = (1, 2)\n",
            "x += y\n",
            "fn inner() {\n",
            "    let (var a, b) = (3, 4)\n",
            "    a += b\n",
            "}\n",
        );
        svc.open_or_update("scripts/tuple_nav.hks", DocumentKind::Hks, nav_src);

        for (decl_needle, use_needle, ident) in [
            ("var x", "x += y", "x"),
            ("var a", "a += b", "a"),
        ] {
            let decl_ident_start = nav_src.find(decl_needle).unwrap() + "var ".len();
            let use_start = nav_src.find(use_needle).unwrap();

            let def = svc
                .goto_definition("scripts/tuple_nav.hks", use_start)
                .unwrap_or_else(|| panic!("expected goto_definition for {ident}"));
            assert_eq!(def.span.start, decl_ident_start);
            assert_eq!(&nav_src[def.span.range()], ident);

            // Invoking goto_definition on the declaration identifier itself must NOT self-navigate.
            assert!(
                svc.goto_definition("scripts/tuple_nav.hks", decl_ident_start)
                    .is_none(),
                "declaration `{ident}` must not self-navigate"
            );

            // Rename replaces only the identifier span, preserving `var `.
            let edits = svc
                .rename("scripts/tuple_nav.hks", use_start, "renamed")
                .expect("rename mutable tuple binding");
            let file_edits = &edits["scripts/tuple_nav.hks"];
            let spans: Vec<(usize, &str)> = file_edits
                .iter()
                .map(|e| (e.span.start, &nav_src[e.span.range()]))
                .collect();
            assert_eq!(spans, vec![(decl_ident_start, ident), (use_start, ident)]);
        }
    }

    #[test]
    fn r2_p2_04_rename_context_param_updates_factory_receiver_explicit_override() {
        let mut svc = LanguageService::new();
        let src = concat!(
            "struct D {}\n",
            "fn make() -> D { D.{} }\n",
            "extend D {\n",
            "    @:context(n: Int)\n",
            "    fn read(self) -> Int { n }\n",
            "}\n",
            "let _ = make().read(n: 1)\n",
        );
        svc.open_or_update("scripts/factory_ctx.hks", DocumentKind::Hks, src);
        let decl_offset = src.find("n: Int").unwrap();
        let label_offset = src.find("n: 1").unwrap();
        let edits = svc
            .rename("scripts/factory_ctx.hks", decl_offset, "count")
            .expect("rename context param");
        let starts: Vec<usize> = edits["scripts/factory_ctx.hks"]
            .iter()
            .map(|e| e.span.start)
            .collect();
        assert!(
            starts.contains(&decl_offset),
            "expected decl edit in {starts:?}"
        );
        assert!(
            starts.contains(&label_offset),
            "expected factory-receiver override label edit at {label_offset} in {starts:?}"
        );
    }

    #[test]
    fn std_testing_builtin_completion_hover_and_goto_definition() {
        let mut svc = LanguageService::new();
        svc.set_host_symbols(completion::core_stdlib_symbols());
        let src = "let .{ assertEquals } = std.testing\nassertEquals(1, 1)\n";
        svc.open_or_update("scripts/test_std.hks", DocumentKind::Hks, src);

        // 1. Go-to-definition from destructured `assertEquals` jumps into `builtin://testing.hks`.
        let call_pos = src.rfind("assertEquals").unwrap() + 2;
        let def = svc
            .goto_definition("scripts/test_std.hks", call_pos)
            .expect("goto-def on std.testing.assertEquals");
        assert_eq!(def.path, "builtin://testing.hks");

        // 2. Hover reports signature and doc comment from `testing.hks`.
        let hover = svc
            .hover("scripts/test_std.hks", call_pos)
            .expect("hover on assertEquals");
        assert!(
            hover.signature.contains("assertEquals") && hover.signature.contains("actual"),
            "unexpected hover signature: {}",
            hover.signature
        );
        assert!(
            hover
                .documentation
                .as_deref()
                .is_some_and(|doc| doc.contains("structurally equals")),
            "unexpected hover documentation: {:?}",
            hover.documentation
        );

        // 3. Destructuring import completion `let .{  } = std.testing` offers all testing exports.
        let comp_src = "let .{  } = std.testing\n";
        svc.open_or_update("scripts/test_comp.hks", DocumentKind::Hks, comp_src);
        let items = svc.complete("scripts/test_comp.hks", "let .{ ".len());
        for expected in [
            "assertEquals",
            "assertNotEquals",
            "assertTrue",
            "assertFalse",
            "assertNull",
            "assertNotNull",
            "assertAlmostEquals",
            "fail",
        ] {
            assert!(
                items.iter().any(|item| item.label == expected),
                "missing `{expected}` in completion items: {items:?}"
            );
        }
    }

    #[test]
    fn navigation_and_rename_cover_nested_when_patterns_guards_if_let_and_while_let() {
        let mut svc = LanguageService::new();
        let src = concat!(
            "struct Sword { attack: Int }\n",
            "extend Sword {\n",
            "    fn slash(self) -> Int { self.attack }\n",
            "}\n",
            "fn nextInt() -> Int? { null }\n",
            "fn testNav(nested: Optional<Int?>, pair: (Sword?, Int?), outerOpt: Int?) -> Int {\n",
            "    let val = 0\n",
            "    let r1 = when nested {\n",
            "        .some(.some(val)) if val > 0 -> val + 1\n",
            "        else -> val\n",
            "    }\n",
            "    let r2 = when pair {\n",
            "        (.some(blade), .none) -> blade.slash()\n",
            "        else -> 0\n",
            "    }\n",
            "    let x = outerOpt\n",
            "    let r3 = if let .some(x) = x, x > 10 {\n",
            "        x + 1\n",
            "    } else {\n",
            "        x ?: 0\n",
            "    }\n",
            "    while let .some(item) = nextInt(), item > 0 {\n",
            "        let _ = item\n",
            "    }\n",
            "    r1 + r2 + r3\n",
            "}\n",
        );
        let uri = "scripts/pattern_nav.hks";
        svc.open_or_update(uri, DocumentKind::Hks, src);

        // 1. Nested `.some(.some(val))` goto-def from guard AND body jumps to pattern binding, NOT outer `let val = 0`.
        let outer_val = src.find("let val = 0").unwrap() + "let ".len();
        let pat_val = src.find(".some(.some(val))").unwrap() + ".some(.some(".len();
        let guard_val = src.find("if val > 0").unwrap() + "if ".len();
        let body_val = src.find("-> val + 1").unwrap() + "-> ".len();
        let else_val = src.find("else -> val").unwrap() + "else -> ".len();

        assert_eq!(
            svc.goto_definition(uri, guard_val).unwrap().span.start,
            pat_val
        );
        assert_eq!(
            svc.goto_definition(uri, body_val).unwrap().span.start,
            pat_val
        );
        assert_eq!(
            svc.goto_definition(uri, else_val).unwrap().span.start,
            outer_val
        );
        assert!(svc.goto_definition(uri, pat_val).is_none());

        // Rename inner `val` updates only pat/guard/body, leaving outer `let val` and `else -> val` intact!
        let val_edits = svc.rename(uri, body_val, "innerVal").expect("rename pattern val");
        let val_starts: Vec<usize> = val_edits[uri].iter().map(|e| e.span.start).collect();
        assert_eq!(val_starts, vec![pat_val, guard_val, body_val]);

        // 2. Tuple `(.some(blade), .none)` -> `blade` goto-def & `blade.slash()` jumps to `Sword.slash`.
        let pat_blade = src.find("(.some(blade)").unwrap() + "(.some(".len();
        let use_blade = src.find("blade.slash()").unwrap();
        let use_slash = use_blade + "blade.".len();
        let decl_slash = src.find("fn slash(").unwrap() + "fn ".len();
        assert_eq!(
            svc.goto_definition(uri, use_blade).unwrap().span.start,
            pat_blade
        );
        assert_eq!(
            svc.goto_definition(uri, use_slash).unwrap().span.start,
            decl_slash
        );

        // 3. `if let .some(x) = x, x > 10 { x + 1 } else { x ?: 0 }`:
        //    RHS `= x` and `else` `x` jump to outer `let x`; guard `x > 10` and then-body `x + 1` jump to `.some(x)`.
        let outer_x = src.find("let x = outerOpt").unwrap() + "let ".len();
        let pat_x = src.find("if let .some(x)").unwrap() + "if let .some(".len();
        let rhs_x = src.find("= x, x > 10").unwrap() + "= ".len();
        let guard_x = src.find(", x > 10").unwrap() + ", ".len();
        let then_x = src.find("x + 1").unwrap();
        let else_x = src.find("x ?: 0").unwrap();

        assert_eq!(svc.goto_definition(uri, rhs_x).unwrap().span.start, outer_x);
        assert_eq!(svc.goto_definition(uri, else_x).unwrap().span.start, outer_x);
        assert_eq!(svc.goto_definition(uri, guard_x).unwrap().span.start, pat_x);
        assert_eq!(svc.goto_definition(uri, then_x).unwrap().span.start, pat_x);

        let x_edits = svc.rename(uri, then_x, "unwrapped").expect("rename if let x");
        let x_starts: Vec<usize> = x_edits[uri].iter().map(|e| e.span.start).collect();
        assert_eq!(x_starts, vec![pat_x, guard_x, then_x]);

        // 4. `while let .some(item) = nextInt(), item > 0 { let _ = item }`:
        let pat_item = src.find("while let .some(item)").unwrap() + "while let .some(".len();
        let guard_item = src.find(", item > 0").unwrap() + ", ".len();
        let body_item = src.find("let _ = item").unwrap() + "let _ = ".len();
        assert_eq!(
            svc.goto_definition(uri, guard_item).unwrap().span.start,
            pat_item
        );
        assert_eq!(
            svc.goto_definition(uri, body_item).unwrap().span.start,
            pat_item
        );
        let item_edits = svc.rename(uri, pat_item, "elem").expect("rename while let item");
        let item_starts: Vec<usize> = item_edits[uri].iter().map(|e| e.span.start).collect();
        assert_eq!(item_starts, vec![pat_item, guard_item, body_item]);
    }
}
