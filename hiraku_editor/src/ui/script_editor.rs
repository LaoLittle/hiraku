//! Full-window Script Code Editor workspace (`WorkbenchWorkspaceTab::Script`).
//!
//! Layout:
//! - Left pane: Hierarchical Project File Explorer (`.hks` scripts & `.hson` data files)
//!   with search filter, dirty/diagnostic badges, and create/rename/delete actions.
//! - Center pane: Virtualized, syntax-highlighted Code Editor powered directly in-process
//!   by `hiraku_lsp::LanguageService` (zero JSON-RPC overhead) with live autocomplete,
//!   mouse drag/word/line selection, IME preedit/commit, clipboard copy/cut/paste,
//!   auto-indent, comment toggle, undo/redo, diagnostics, and formatting.
//! - Right pane: Intentionally empty per workspace design.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use bevy::{
    clipboard::{Clipboard, ClipboardRead},
    feathers::{
        constants::{fonts, size},
        controls::{FeathersTextInput, FeathersTextInputContainer, FeathersToolButton},
    },
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput},
        mouse::{MouseScrollUnit, MouseWheel},
    },
    input_focus::{FocusCause, FocusedInput, InputFocus, tab_navigation::TabIndex},
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{
        ComputedTextBlock, EditableText, FontSource, FontSourceTemplate, TextEditChange,
        TextLayoutInfo,
    },
    ui_widgets::Activate,
    window::{Ime, PrimaryWindow, RequestRedraw, SystemCursorIcon},
};
use hiraku_lsp::{
    BuiltinLibraryFile, CompletionItem, CompletionKind, CompletionSymbol, Diagnostic,
    DocumentHighlight, DocumentHighlightKind, DocumentKind, HighlightKind, HighlightToken,
    HoverInfo, LanguageService, NavigationLocation, Severity, builtin_uri_for_name,
    highlight_range, is_builtin_uri,
};
use hiraku_script::{FunctionSignature, ScriptType, SymbolManifest, format::FormatOptions};

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{
    EditorProject,
    code_buffer::{
        BracketPairMatch, CodeBuffer, LineHighlightSegment, clamp_to_char_boundary,
        find_bracket_pair, slice_highlights_for_line, visual_width_of,
    },
};
use crate::theme::{EditorPalette, ThemeLockedColor, ThemeManager, colors};
use crate::ui::{
    quick_jump::{
        CreateModalState, RenameModalState, suggest_next_folder_path, suggest_next_script_path,
    },
    start_screen::AppViewMode,
};

const CODE_FONT_SIZE: f32 = 13.0;
const CODE_LINE_HEIGHT: f32 = 20.0;
const CODE_GUTTER_WIDTH: f32 = 54.0;
const CODE_PAD_X: f32 = 10.0;
const CODE_PAD_Y: f32 = 8.0;
const DEFAULT_CELL_WIDTH: f32 = 7.8;
const VISIBLE_OVERSCAN_LINES: usize = 6;
const MAX_AUTOCOMPLETE_VISIBLE: usize = 10;
const EXPLORER_MIN_WIDTH: f32 = 180.0;
const EXPLORER_MAX_WIDTH: f32 = 440.0;
const EXPLORER_DEFAULT_WIDTH: f32 = 248.0;
/// Files above this size use instant viewport-scoped lexing on keystroke and debounce full
/// AST/diagnostic analysis so typing in 5,000–20,000-line scripts stays sub-millisecond.
const LARGE_SCRIPT_FAST_PATH_BYTES: usize = 8_192;
const LSP_DEBOUNCE_SECS: f32 = 0.16;
const PROJECT_SYNC_DEBOUNCE_SECS: f32 = 0.28;

// ---------------------------------------------------------------------------
// Marker components
// ---------------------------------------------------------------------------

#[derive(Component, Default, Clone, Copy)]
pub struct ScriptWorkspaceRoot;

/// Marker on the focusable center code editor surface; checked by global shortcut guards
/// alongside `EditableText` so typing in the code editor never triggers workbench hotkeys.
#[derive(Component, Default, Clone, Copy)]
pub struct CodeEditorSurface;

#[derive(Component, Default, Clone, Copy)]
struct FileExplorerPane;

#[derive(Component, Default, Clone, Copy)]
struct FileExplorerSplitter;

#[derive(Component, Default, Clone, Copy)]
struct FileExplorerSearchInput;

#[derive(Component, Default, Clone, Copy)]
struct FileExplorerScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct FileExplorerTreeList;

#[derive(Component, Default, Clone, Copy)]
struct FileExplorerNewFileBtn;

#[derive(Component, Default, Clone, Copy)]
struct FileExplorerNewFolderBtn;

#[derive(Component, Default, Clone, Copy)]
struct FileExplorerRefreshBtn;

#[derive(Component, Clone, Default)]
struct FileTreeFolderRow {
    folder_path: String,
}

#[derive(Component, Clone, Default)]
struct FileTreeFolderNewFileBtn {
    folder_path: String,
}

#[derive(Component, Clone, Default)]
struct FileTreeFileRow {
    file_path: String,
}

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorTabsRow;

#[derive(Component, Clone, Default)]
struct CodeEditorTabBtn {
    file_path: String,
}

#[derive(Component, Clone, Default)]
struct CodeEditorTabCloseBtn {
    file_path: String,
}

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorGutterLayer;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorTextViewport;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorContentLayer;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorActiveLineBar;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorOverlayLayer;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorCaretNode;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorScrollbarTrack;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorScrollbarThumb;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorMetricProbe;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorLineText;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorStatusLeft;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorStatusRight;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorCompletionPopup;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorHoverPopup;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReadOnlyBanner;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReadOnlyBannerIcon;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReadOnlyBannerText;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReferencesBackdrop;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReferencesPopup;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReferencesHeader;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReferencesTitle;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReferencesCloseBtn;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReferencesScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct CodeEditorReferencesList;

#[derive(Component, Clone, Copy, Default)]
struct CodeEditorReferenceRow(usize);

#[derive(Component, Clone, Copy, Default)]
struct CodeEditorCompletionRow(usize);

#[derive(Component, Default, Clone, Copy)]
struct FileContextMenuPopup;

#[derive(Component, Clone)]
enum FileContextAction {
    OpenFile(String),
    OpenInStory(String),
    RenameFile(String),
    DeleteFile(String),
    NewFileInFolder(String),
    NewFolderInFolder(String),
    RenameFolder(String),
    DeleteFolder(String),
    JumpToLocation(NavigationLocation),
    OpenReferencesPopup {
        symbol_name: String,
        references: Vec<NavigationLocation>,
    },
    CopySelection,
    CutSelection,
    PasteClipboard,
    SelectAll,
    FormatActiveDocument,
}

// ---------------------------------------------------------------------------
// State & Plugin
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct OpenCodeBuffer {
    kind: DocumentKind,
    buffer: CodeBuffer,
    diagnostics: Vec<Diagnostic>,
    highlights: Vec<HighlightToken>,
    /// True when `LanguageService` holds the latest `buffer.text()` (full diagnostics & highlights).
    /// While `false` during rapid typing on large scripts, viewport highlighting uses fast
    /// `hiraku_lsp::highlight_range` until the short LSP debounce flushes.
    lsp_synced: bool,
    /// True when `.hks` edits have been flushed into `EditorProject::documents`.
    project_synced: bool,
    /// Monotonic counter incremented whenever `diagnostics` changes.
    diag_revision: u64,
    dirty: bool,
    /// True for read-only virtual built-in library previews (`builtin://*.hks`).
    read_only: bool,
    scroll_x: f32,
    scroll_y: f32,
    /// Last revision pushed into `EditorProject` (for `.hks` files).
    synced_project_revision: u64,
    /// Source saved to disk (for standalone `.hson` buffers).
    disk_source: String,
}

#[derive(Clone, Debug)]
struct PooledCodeRow {
    line_idx: usize,
    gutter_row: Entity,
    gutter_dot: Entity,
    gutter_text: Entity,
    line_root: Entity,
    content_hash: u64,
    is_active: bool,
    diag_severity: Option<Severity>,
    top_px: f32,
    left_px: f32,
}

#[derive(Default)]
struct CodeViewportPool {
    rows: Vec<PooledCodeRow>,
    placeholder: Option<Entity>,
    cached_code_font: Option<FontSource>,
    cached_mono_font: Option<FontSource>,
    last_active_file: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct StatusBarKey {
    active_file: Option<String>,
    buffer_rev: u64,
    cursor: usize,
    anchor: usize,
    diag_rev: u64,
    read_only: bool,
}

#[derive(Clone, Debug)]
struct FileContextMenuState {
    target_path: String,
    is_folder: bool,
    pos_logical: Vec2,
}

#[derive(Clone, Debug)]
struct CodeContextMenuState {
    pos_logical: Vec2,
    active_file: String,
    symbol_name: String,
    definition: Option<NavigationLocation>,
    references: Vec<NavigationLocation>,
    read_only: bool,
}

/// Floating/modal VS Code-style References Popup state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferencesPopupState {
    pub open: bool,
    pub symbol_name: String,
    pub origin_file: String,
    pub references: Vec<NavigationLocation>,
    pub selected: usize,
    pub dirty: bool,
}

impl ReferencesPopupState {
    pub fn open_for(
        &mut self,
        symbol_name: impl Into<String>,
        origin_file: impl Into<String>,
        references: Vec<NavigationLocation>,
    ) {
        self.open = true;
        self.symbol_name = symbol_name.into();
        self.origin_file = origin_file.into();
        self.references = references;
        self.selected = 0;
        self.dirty = true;
    }

    pub fn close(&mut self) {
        if self.open || !self.references.is_empty() {
            self.open = false;
            self.symbol_name.clear();
            self.origin_file.clear();
            self.references.clear();
            self.selected = 0;
            self.dirty = true;
        }
    }

    pub fn select_next(&mut self) {
        if !self.references.is_empty() {
            self.selected = (self.selected + 1) % self.references.len();
            self.dirty = true;
        }
    }

    pub fn select_prev(&mut self) {
        if !self.references.is_empty() {
            self.selected = if self.selected == 0 {
                self.references.len() - 1
            } else {
                self.selected - 1
            };
            self.dirty = true;
        }
    }

    pub fn selected_location(&self) -> Option<&NavigationLocation> {
        self.references.get(self.selected)
    }
}

#[derive(Clone, Debug)]
enum ScriptContextMenuState {
    FileTree(FileContextMenuState),
    CodeEditor(CodeContextMenuState),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum MouseSelectMode {
    #[default]
    Char,
    Word(std::ops::Range<usize>),
    Line(std::ops::Range<usize>),
}

#[derive(Clone, Debug, Default)]
struct CodeCompletionState {
    open: bool,
    items: Vec<CompletionItem>,
    selected: usize,
    anchor_byte: usize,
}

impl CodeCompletionState {
    fn close(&mut self) {
        self.open = false;
        self.items.clear();
        self.selected = 0;
    }
}

const CODE_HOVER_DWELL_SECS: f64 = 0.28;

#[derive(Clone, Debug, Default)]
struct CodeHoverState {
    /// Active file, buffer revision, and hovered word range being dwelled on.
    pending_key: Option<(String, u64, std::ops::Range<usize>)>,
    /// Elapsed real-time timestamp (seconds) when hovering `pending_key` began.
    started_at_secs: f64,
    /// True once `LanguageService::hover` has already been queried for `pending_key`.
    queried: bool,
    /// Currently visible hover signature & documentation.
    active: Option<HoverInfo>,
    /// File + buffer revision for which `active` was computed.
    active_file_rev: Option<(String, u64)>,
    /// Anchor position `(token_left_px, token_top_px)` relative to `CodeEditorSurface`.
    anchor_px: Vec2,
    /// True whenever the popup entity needs to be rebuilt or hidden.
    dirty: bool,
}

impl CodeHoverState {
    fn clear(&mut self) {
        self.pending_key = None;
        self.started_at_secs = 0.0;
        self.queried = false;
        if self.active.is_some() {
            self.active = None;
            self.active_file_rev = None;
            self.dirty = true;
        }
    }
}

#[derive(Resource)]
pub struct ScriptEditorState {
    pub service: LanguageService,
    host_symbols_loaded: bool,
    indexed_project_root: Option<std::path::PathBuf>,
    indexed_project_revision: u64,

    pub open_tabs: Vec<String>,
    pub active_file: Option<String>,
    buffers: HashMap<String, OpenCodeBuffer>,

    /// Discovered project `.hson` relative paths (e.g. `project.hson`, `characters/.../*.hson`).
    project_hson_files: Vec<String>,
    hson_scan_revision: u64,

    explorer_width: f32,
    dragging_splitter: bool,
    explorer_filter: String,
    collapsed_folders: BTreeSet<String>,
    selected_folder: Option<String>,
    context_menu: Option<ScriptContextMenuState>,

    /// Measured monospace character advance in logical px (calibrated from `TextLayoutInfo`).
    cell_width: f32,
    /// Mouse drag selection state inside `CodeEditorSurface`.
    mouse_selecting: bool,
    mouse_select_mode: MouseSelectMode,
    mouse_drag_pos: Vec2,
    dragging_vscroll: bool,
    last_click_secs: f64,
    last_click_pos: Vec2,
    click_streak: u8,

    /// Memoized semantic occurrence highlights (`@module`, functions, methods, identifiers).
    cached_doc_highlights_key: Option<(String, u64, u64, usize)>,
    cached_doc_highlights: Vec<DocumentHighlight>,

    /// Memoized matching bracket pair (`()`, `[]`, `{}`) for the active cursor.
    cached_bracket_pair_key: Option<(String, u64, usize)>,
    cached_bracket_pair: Option<BracketPairMatch>,

    /// Caret blink timer (resets to 0 on movement/typing).
    caret_blink_timer: f32,
    caret_visible: bool,

    /// Pending async clipboard paste (used on `wasm32`, resolves immediately on native).
    pending_paste: Option<ClipboardRead>,

    /// Debounce timer before running full AST/LSP analysis after rapid typing on large scripts.
    pending_lsp_refresh: Option<f32>,

    /// Debounce timer before flushing `.hks` edits to `EditorProject` and rebuilding the graph.
    pending_project_refresh: Option<f32>,

    /// Live `hiraku_lsp` autocomplete state.
    completion: CodeCompletionState,

    /// Live `hiraku_lsp` hover signature & documentation popup state.
    hover: CodeHoverState,

    /// Floating/modal `Go to References` popup state.
    pub references_popup: ReferencesPopupState,
    /// One-frame guard set by `handle_references_popup_input` so `Enter`/`Escape` closing the
    /// popup never leaks into `handle_code_editor_keyboard_and_ime` on the same frame.
    references_popup_consumed_input: bool,

    /// Reusable pooled viewport line/gutter entities to avoid despawning & re-shaping unchanged lines.
    viewport_pool: CodeViewportPool,
    /// Tracks whether `CodeEditorOverlayLayer` currently has dynamic selection/underline children.
    overlay_has_children: bool,
    /// Tracks whether we were on the `Script` tab on the previous frame (for flushing edits on leave).
    was_on_script_tab: bool,
    /// Memoization key for `sync_code_editor_status_bar`.
    last_status_key: StatusBarKey,
    /// Last seen `ThemeManager::revision` so popups and banners re-theme live.
    last_theme_rev: u64,

    // Dirty flags to avoid redundant UI rebuilds
    tree_dirty: bool,
    tabs_dirty: bool,
    banner_dirty: bool,
    content_dirty: bool,
    overlay_dirty: bool,
    completion_dirty: bool,
    context_menu_dirty: bool,
    last_visible_range: (usize, usize),
    last_scroll_snapshot: (f32, f32),
    last_active_line: usize,
    last_selected_line_range: (usize, usize),
    last_focus_active: bool,
}

impl Default for ScriptEditorState {
    fn default() -> Self {
        Self {
            service: LanguageService::new(),
            host_symbols_loaded: false,
            indexed_project_root: None,
            indexed_project_revision: u64::MAX,
            open_tabs: Vec::new(),
            active_file: None,
            buffers: HashMap::new(),
            project_hson_files: Vec::new(),
            hson_scan_revision: u64::MAX,
            explorer_width: EXPLORER_DEFAULT_WIDTH,
            dragging_splitter: false,
            explorer_filter: String::new(),
            collapsed_folders: BTreeSet::new(),
            selected_folder: None,
            context_menu: None,
            cell_width: DEFAULT_CELL_WIDTH,
            mouse_selecting: false,
            mouse_select_mode: MouseSelectMode::Char,
            mouse_drag_pos: Vec2::ZERO,
            dragging_vscroll: false,
            last_click_secs: -10.0,
            last_click_pos: Vec2::ZERO,
            click_streak: 0,
            cached_doc_highlights_key: None,
            cached_doc_highlights: Vec::new(),
            cached_bracket_pair_key: None,
            cached_bracket_pair: None,
            caret_blink_timer: 0.0,
            caret_visible: true,
            pending_paste: None,
            pending_lsp_refresh: None,
            pending_project_refresh: None,
            completion: CodeCompletionState::default(),
            hover: CodeHoverState::default(),
            references_popup: ReferencesPopupState::default(),
            references_popup_consumed_input: false,
            viewport_pool: CodeViewportPool::default(),
            overlay_has_children: false,
            was_on_script_tab: false,
            last_status_key: StatusBarKey::default(),
            last_theme_rev: 0,
            tree_dirty: true,
            tabs_dirty: true,
            banner_dirty: true,
            content_dirty: true,
            overlay_dirty: true,
            completion_dirty: true,
            context_menu_dirty: true,
            last_visible_range: (usize::MAX, usize::MAX),
            last_scroll_snapshot: (-1.0, -1.0),
            last_active_line: usize::MAX,
            last_selected_line_range: (usize::MAX, usize::MAX),
            last_focus_active: false,
        }
    }
}

impl ScriptEditorState {
    /// Returns `true` when the currently active tab is a read-only buffer (e.g. `builtin://*.hks`).
    pub fn is_active_read_only(&self) -> bool {
        self.active_entry().is_some_and(|(_, b)| b.read_only)
    }

    /// Loads embedded stdlib sources (`dialogue.hks`, `ui.hks`, `profile.hks`) and the full
    /// engine/host completion catalog into the in-process `LanguageService`.
    pub fn load_host_catalog(&mut self) {
        self.service.set_builtin_sources(build_host_builtin_sources());
        self.service.set_host_symbols(build_host_completion_symbols());
        self.host_symbols_loaded = true;
    }

    /// Returns true if any open editable buffer (`.hson` or un-flushed `.hks`) has unsaved edits.
    pub fn has_dirty_hson_buffers(&self) -> bool {
        self.buffers.values().any(|b| {
            !b.read_only && b.dirty && (b.kind == DocumentKind::Hson || !b.project_synced)
        })
    }

    /// Immediately flushes any debounced `.hks` edits from the Script Code Editor back into
    /// `EditorProject::documents` and refreshes the story graph so Save / Play / Story tab
    /// always observe 100% up-to-date script text.
    pub fn flush_pending_edits(&mut self, project: &mut EditorProject) -> bool {
        self.pending_project_refresh = None;
        let dirty_paths: Vec<String> = self
            .buffers
            .iter()
            .filter(|(p, b)| {
                !b.read_only
                    && !is_builtin_uri(p)
                    && b.kind == DocumentKind::Hks
                    && !b.project_synced
            })
            .map(|(p, _)| p.clone())
            .collect();
        if dirty_paths.is_empty() {
            return false;
        }
        let mut any_changed = false;
        for path in &dirty_paths {
            let Some(text) = self.buffers.get(path).map(|e| e.buffer.text().to_string()) else {
                continue;
            };
            if sync_edit_to_project(project, path, &text) {
                project.refresh_script_cache(path);
                any_changed = true;
            }
        }
        if any_changed {
            if let Some(active) = project.active_tab.clone()
                && let Some(doc) = project.documents.get_mut(&active)
            {
                doc.ensure_parsed();
            }
            project.rebuild_graph();
        }
        for path in &dirty_paths {
            if let Some(entry) = self.buffers.get_mut(path) {
                entry.project_synced = true;
                entry.synced_project_revision = project.revision;
            }
        }
        self.indexed_project_revision = project.revision;
        any_changed
    }

    /// Ensures the active document has up-to-date full LSP AST/diagnostics in `self.service`.
    pub fn ensure_active_lsp_synced(&mut self) {
        let Some(path) = self.active_file.clone() else {
            return;
        };
        let needs_sync = self
            .buffers
            .get(&path)
            .is_some_and(|e| !e.lsp_synced);
        if !needs_sync {
            return;
        }
        let Some((kind, text)) = self
            .buffers
            .get(&path)
            .map(|e| (e.kind, e.buffer.text().to_string()))
        else {
            return;
        };
        let mod_name = (kind == DocumentKind::Hks)
            .then(|| canonical_module_name(&path))
            .flatten();
        let snap = self
            .service
            .update_for_editor(&path, kind, mod_name.as_deref(), &text);
        let new_diags = snap.diagnostics.clone();
        let new_highlights = snap.highlights.clone();
        let mut diag_counts_changed = false;
        if let Some(entry) = self.buffers.get_mut(&path) {
            let old_counts = diag_error_warn_counts(&entry.diagnostics);
            let new_counts = diag_error_warn_counts(&new_diags);
            diag_counts_changed = old_counts != new_counts;
            entry.diagnostics = new_diags;
            entry.highlights = new_highlights;
            entry.lsp_synced = true;
            entry.diag_revision = entry.diag_revision.wrapping_add(1);
        }
        self.pending_lsp_refresh = None;
        self.content_dirty = true;
        self.overlay_dirty = true;
        if diag_counts_changed {
            self.tree_dirty = true;
        }
    }

    /// Saves all dirty standalone `.hson` buffers to disk (or VFS overlay on wasm32).
    pub fn save_dirty_hson_buffers(&mut self, project: &mut EditorProject) -> Result<usize, String> {
        let mut saved = 0usize;
        let mut saved_character_file = false;
        // Defer propagating a write error until earlier successful saves are reflected in the UI.
        let result: Result<(), String> = self.buffers.iter_mut().try_for_each(|(rel, buf)| {
            if buf.read_only || is_builtin_uri(rel) || buf.kind != DocumentKind::Hson || !buf.dirty
            {
                return Ok(());
            }
            let text = buf.buffer.text().to_string();
            #[cfg(target_arch = "wasm32")]
            {
                project.psd_overlay.insert_text(rel, text.clone());
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let full = project.root.join(rel);
                if let Some(parent) = full.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
                }
                std::fs::write(&full, &text)
                    .map_err(|e| format!("Failed writing {}: {e}", full.display()))?;
            }
            buf.disk_source = text;
            buf.dirty = false;
            saved += 1;
            if rel.starts_with("characters/") {
                saved_character_file = true;
            }
            Ok(())
        });
        if saved > 0 {
            self.tabs_dirty = true;
            self.tree_dirty = true;
            if saved_character_file {
                project.refresh_assets();
            }
            project.log_info(format!("Saved {saved} data file(s)"));
        }
        result.map(|()| saved)
    }

    /// Opens a file (`.hks`, `.hson`, or read-only `builtin://*.hks`) in the code editor and
    /// optionally jumps to a 1-based line.
    pub fn open_file(&mut self, project: &EditorProject, rel_path: &str, line_1based: Option<usize>) {
        let rel = rel_path.trim().replace('\\', "/");
        if rel.is_empty() {
            return;
        }
        let is_builtin = is_builtin_uri(&rel);
        let kind = if is_builtin {
            DocumentKind::Hks
        } else {
            document_kind_for_path(&rel)
        };
        if !self.buffers.contains_key(&rel) {
            let source = if is_builtin {
                let Some(src) = self.service.builtin_source(&rel) else {
                    return;
                };
                src.to_string()
            } else {
                load_file_source(project, &rel, kind)
            };
            let mod_name = if is_builtin {
                self.service
                    .builtin_canonical_module(&rel)
                    .map(str::to_string)
            } else {
                (kind == DocumentKind::Hks)
                    .then(|| canonical_module_name(&rel))
                    .flatten()
            };
            let snap = self
                .service
                .update_for_editor(&rel, kind, mod_name.as_deref(), &source);
            let diagnostics = snap.diagnostics.clone();
            let highlights = snap.highlights.clone();
            let dirty = if is_builtin {
                false
            } else {
                match kind {
                    DocumentKind::Hks => project.documents.get(&rel).is_some_and(|d| d.dirty),
                    DocumentKind::Hson => false,
                }
            };
            let buf = if is_builtin {
                CodeBuffer::new_read_only(source.clone())
            } else {
                CodeBuffer::new(source.clone())
            };
            self.buffers.insert(
                rel.clone(),
                OpenCodeBuffer {
                    kind,
                    buffer: buf,
                    diagnostics,
                    highlights,
                    lsp_synced: true,
                    project_synced: true,
                    diag_revision: 1,
                    dirty,
                    read_only: is_builtin,
                    scroll_x: 0.0,
                    scroll_y: 0.0,
                    synced_project_revision: project.revision,
                    disk_source: source,
                },
            );
        }
        if !self.open_tabs.contains(&rel) {
            self.open_tabs.push(rel.clone());
        }
        self.active_file = Some(rel.clone());
        if !is_builtin
            && let Some(parent) = parent_folder(&rel)
        {
            self.selected_folder = Some(parent);
        }
        if let Some(line) = line_1based
            && let Some(entry) = self.buffers.get_mut(&rel)
        {
            entry.buffer.jump_to_line_col(line, 0);
            let target_y = (line.saturating_sub(1) as f32 * CODE_LINE_HEIGHT - 120.0).max(0.0);
            entry.scroll_y = target_y;
        }
        self.completion.close();
        self.reset_caret_blink();
        self.tree_dirty = true;
        self.tabs_dirty = true;
        self.banner_dirty = true;
        self.content_dirty = true;
        self.overlay_dirty = true;
        self.completion_dirty = true;
    }

    pub fn close_tab(&mut self, rel_path: &str) {
        self.open_tabs.retain(|p| p != rel_path);
        // Keep dirty HSON buffers in memory so unsaved edits aren't lost; drop clean/read-only ones.
        let remove_buf = self
            .buffers
            .get(rel_path)
            .is_some_and(|b| b.read_only || !b.dirty);
        if remove_buf {
            self.buffers.remove(rel_path);
            self.service.close(rel_path);
        }
        if self.active_file.as_deref() == Some(rel_path) {
            self.active_file = self.open_tabs.last().cloned();
        }
        self.completion.close();
        self.tabs_dirty = true;
        self.banner_dirty = true;
        self.tree_dirty = true;
        self.content_dirty = true;
        self.overlay_dirty = true;
        self.completion_dirty = true;
    }

    fn reset_caret_blink(&mut self) {
        self.caret_blink_timer = 0.0;
        self.caret_visible = true;
    }

    fn active_entry(&self) -> Option<(&str, &OpenCodeBuffer)> {
        let path = self.active_file.as_deref()?;
        self.buffers.get(path).map(|b| (path, b))
    }

    fn active_entry_mut(&mut self) -> Option<(String, &mut OpenCodeBuffer)> {
        let path = self.active_file.clone()?;
        self.buffers.get_mut(&path).map(|b| (path, b))
    }

    /// Returns memoized occurrence highlights for the symbol/module/function under the cursor.
    fn active_document_highlights(&mut self) -> &[DocumentHighlight] {
        let Some(path) = self.active_file.clone() else {
            self.cached_doc_highlights.clear();
            self.cached_doc_highlights_key = None;
            return &[];
        };
        let Some(entry) = self.buffers.get(&path) else {
            self.cached_doc_highlights.clear();
            self.cached_doc_highlights_key = None;
            return &[];
        };
        if entry.kind != DocumentKind::Hks || !entry.lsp_synced {
            self.cached_doc_highlights.clear();
            self.cached_doc_highlights_key = None;
            return &[];
        }
        // Highlight occurrences for a collapsed caret OR a single-line selection (e.g. double-click).
        let query_offset = match entry.buffer.selection_range() {
            None => entry.buffer.cursor,
            Some(sel) => {
                if sel.len() <= 128 && !entry.buffer.text()[sel.clone()].contains('\n') {
                    sel.start
                } else {
                    self.cached_doc_highlights.clear();
                    self.cached_doc_highlights_key = None;
                    return &[];
                }
            }
        };
        let key = (
            path.clone(),
            entry.buffer.revision(),
            entry.diag_revision,
            query_offset,
        );
        if self.cached_doc_highlights_key.as_ref() != Some(&key) {
            self.cached_doc_highlights = self.service.document_highlights(&path, query_offset);
            self.cached_doc_highlights_key = Some(key);
        }
        &self.cached_doc_highlights
    }

    /// Returns the memoized matching bracket pair (or unmatched adjacent bracket) at the caret.
    fn active_bracket_pair(&mut self) -> Option<BracketPairMatch> {
        let Some(path) = self.active_file.clone() else {
            self.cached_bracket_pair = None;
            self.cached_bracket_pair_key = None;
            return None;
        };
        let Some(entry) = self.buffers.get(&path) else {
            self.cached_bracket_pair = None;
            self.cached_bracket_pair_key = None;
            return None;
        };
        if !entry.buffer.is_collapsed() {
            return None;
        }
        let cursor = entry.buffer.cursor;
        let key = (path, entry.buffer.revision(), cursor);
        if self.cached_bracket_pair_key.as_ref() != Some(&key) {
            self.cached_bracket_pair = find_bracket_pair(entry.buffer.text(), cursor);
            self.cached_bracket_pair_key = Some(key);
        }
        self.cached_bracket_pair
    }
}

pub struct ScriptEditorPlugin;

impl Plugin for ScriptEditorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ScriptEditorState>()
            .add_systems(
                Update,
                (
                    sync_lsp_and_project_files,
                    calibrate_code_cell_width,
                    handle_references_popup_input,
                    handle_code_editor_keyboard_and_ime,
                    poll_pending_clipboard_paste,
                    handle_code_editor_mouse_drag_and_scroll,
                    handle_explorer_splitter_and_scroll,
                    tick_caret_blink_and_debounce,
                    rebuild_file_explorer_tree,
                    rebuild_code_editor_tabs,
                    sync_code_editor_readonly_banner,
                    rebuild_code_editor_viewport,
                    update_code_editor_overlays,
                    rebuild_code_completion_popup,
                    update_code_editor_hover,
                    rebuild_code_hover_popup,
                    rebuild_file_context_menu,
                    rebuild_code_references_popup,
                    sync_code_editor_status_bar,
                )
                    .chain(),
            );
    }
}

// ---------------------------------------------------------------------------
// Workspace Scene (`WorkbenchScriptBody` child)
// ---------------------------------------------------------------------------

pub fn script_workspace_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Stretch,
            overflow: Overflow::clip(),
        }
        ScriptWorkspaceRoot
        Children [
            // Left Pane: Project File Explorer
            Node {
                width: px(EXPLORER_DEFAULT_WIDTH),
                min_width: px(EXPLORER_MIN_WIDTH),
                max_width: px(EXPLORER_MAX_WIDTH),
                height: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            FileExplorerPane
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // File Explorer Header
                Node {
                    width: percent(100),
                    height: px(30),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(8)),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        @{icons::icon(Icon::FolderTree, 13.0, colors::TEXT_MUTED)}
                        --
                        Text("Files")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(2),
                    }
                    Children [
                        @FeathersToolButton
                        FileExplorerNewFileBtn
                        Node { width: px(22), height: px(22), justify_content: JustifyContent::Center, align_items: AlignItems::Center }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("New Script File")
                        on(on_explorer_new_file_clicked)
                        Children [ @{icons::button_icon(Icon::FilePlus, 13.0)} ]
                        --
                        @FeathersToolButton
                        FileExplorerNewFolderBtn
                        Node { width: px(22), height: px(22), justify_content: JustifyContent::Center, align_items: AlignItems::Center }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("New Folder")
                        on(on_explorer_new_folder_clicked)
                        Children [ @{icons::button_icon(Icon::FolderPlus, 13.0)} ]
                        --
                        @FeathersToolButton
                        FileExplorerRefreshBtn
                        Node { width: px(22), height: px(22), justify_content: JustifyContent::Center, align_items: AlignItems::Center }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Refresh Files")
                        on(on_explorer_refresh_clicked)
                        Children [ @{icons::button_icon(Icon::RefreshCw, 12.5)} ]
                    ]
                ]
                --
                // Search / Filter input
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(6)),
                    flex_shrink: 0.0,
                    border: UiRect::bottom(px(1)),
                }
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @FeathersTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(24),
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        padding: UiRect::horizontal(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        @{icons::icon(Icon::Search, 11.5, colors::TEXT_MUTED)}
                        --
                        @FeathersTextInput
                        FileExplorerSearchInput
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        on(on_explorer_search_changed)
                    ]
                ]
                --
                // Scrollable File Tree
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::scroll_y(),
                }
                FileExplorerScrollArea
                ScrollPosition::default()
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::axes(px(4), px(4)),
                        row_gap: px(1),
                    }
                    FileExplorerTreeList
                ]
            ]
            --
            // Vertical Splitter between File Explorer and Code Editor
            Node {
                width: px(6),
                height: percent(100),
                flex_shrink: 0.0,
            }
            FileExplorerSplitter
            BackgroundColor({Color::NONE})
            EntityCursor::System(SystemCursorIcon::ColResize)
            on(on_explorer_splitter_press)
            --
            // Center Pane: Syntax-Highlighted Code Editor (Right side intentionally empty)
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::CODE_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // Top Tabs & Compact Actions Bar
                Node {
                    width: percent(100),
                    height: px(30),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(6)),
                    column_gap: px(6),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        flex_grow: 1.0,
                        flex_shrink: 1.0,
                        min_width: px(0),
                        height: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorTabsRow
                ]
                --
                // Yellow Read-Only Built-in Library Banner (shown only on read-only tabs)
                Node {
                    width: percent(100),
                    height: px(26),
                    flex_shrink: 0.0,
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::horizontal(px(10)),
                    column_gap: px(7),
                    border: UiRect::bottom(px(1)),
                }
                CodeEditorReadOnlyBanner
                ThemeLockedColor
                BackgroundColor({Color::srgb(0.32, 0.25, 0.06)})
                BorderColor::all(Color::srgb(0.76, 0.58, 0.12))
                Children [
                    Text({String::from(Icon::Lock.unicode())})
                    CodeEditorReadOnlyBannerIcon
                    ThemeLockedColor
                    TextFont {
                        font: FontSourceTemplate::Handle(icons::LUCIDE_FONT),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({Color::srgb(1.0, 0.92, 0.62)})
                    icons::LucideIconGlyph
                    Pickable::IGNORE
                    --
                    Text("Read-only built-in library")
                    CodeEditorReadOnlyBannerText
                    ThemeLockedColor
                    TextLayout::no_wrap()
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({Color::srgb(1.0, 0.92, 0.62)})
                    Pickable::IGNORE
                ]
                --
                // Main Focusable Code Editor Surface (Gutter + Highlighted Text + Overlays + Autocomplete)
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    overflow: Overflow::clip(),
                }
                CodeEditorSurface
                TabIndex(0)
                BackgroundColor({colors::CODE_BG})
                EntityCursor::System(SystemCursorIcon::Text)
                on(on_code_surface_press)
                on(on_code_surface_focused_key)
                Children [
                    // Hidden 20-char monospace metric probe for exact subpixel cell width calibration
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(-2000),
                        top: px(-2000),
                    }
                    Pickable::IGNORE
                    Children [
                        Text("01234567890123456789")
                        CodeEditorMetricProbe
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(CODE_FONT_SIZE),
                        }
                        TextColor({Color::NONE})
                        Pickable::IGNORE
                    ]
                    --
                    // Line Numbers & Diagnostic Marker Gutter
                    Node {
                        width: px(CODE_GUTTER_WIDTH),
                        height: percent(100),
                        flex_shrink: 0.0,
                        border: UiRect::right(px(1)),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorGutterLayer
                    BackgroundColor({colors::CODE_GUTTER_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Pickable::IGNORE
                    --
                    // Text Viewport (Selection/Underline Overlays + Highlighted Lines + Blinking Caret)
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        height: percent(100),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorTextViewport
                    Pickable::IGNORE
                    Children [
                        // Persistent Active Line Highlight Bar (moved in-place, zero despawns!)
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: percent(100),
                            height: px(CODE_LINE_HEIGHT),
                            display: Display::None,
                        }
                        CodeEditorActiveLineBar
                        BackgroundColor({colors::CODE_ACTIVE_LINE_BG})
                        Pickable::IGNORE
                        --
                        // Layer 0: Dynamic selection rects, diagnostic underlines & IME underline
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: percent(100),
                            height: percent(100),
                        }
                        CodeEditorOverlayLayer
                        Pickable::IGNORE
                        --
                        // Layer 1: Virtualized syntax-highlighted text lines
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: percent(100),
                            height: percent(100),
                        }
                        CodeEditorContentLayer
                        Pickable::IGNORE
                        --
                        // Layer 2: Blinking Caret
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(CODE_PAD_X),
                            top: px(CODE_PAD_Y),
                            width: px(2),
                            height: px(CODE_LINE_HEIGHT - 2.0),
                            display: Display::None,
                        }
                        CodeEditorCaretNode
                        BackgroundColor({colors::CODE_CARET})
                        Pickable::IGNORE
                        --
                        // Layer 2b: Vertical Scrollbar Track & Thumb
                        Node {
                            position_type: PositionType::Absolute,
                            right: px(2),
                            top: px(2),
                            bottom: px(2),
                            width: px(10),
                        }
                        CodeEditorScrollbarTrack
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_code_vscroll_press)
                        Children [
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(2),
                                top: px(0),
                                width: px(6),
                                height: px(36),
                                border_radius: BorderRadius::all(px(3)),
                                display: Display::None,
                            }
                            CodeEditorScrollbarThumb
                            BackgroundColor({Color::srgba(0.55, 0.60, 0.70, 0.38)})
                            Pickable::IGNORE
                        ]
                    ]
                    --
                    // Layer 3: Floating LSP Autocomplete Popup (absolute inside CodeEditorSurface)
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(CODE_GUTTER_WIDTH + CODE_PAD_X),
                        top: px(CODE_PAD_Y + CODE_LINE_HEIGHT),
                        min_width: px(250),
                        max_width: px(420),
                        max_height: px(240),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(3)),
                        row_gap: px(1),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorCompletionPopup
                    ZIndex(60)
                    BackgroundColor({Color::srgba(0.115, 0.122, 0.136, 0.97)})
                    BorderColor::all(colors::ROW_SELECTED_BORDER)
                    --
                    // Layer 4: Floating LSP Hover Popup (signature + extracted documentation)
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(CODE_GUTTER_WIDTH + CODE_PAD_X),
                        top: px(CODE_PAD_Y),
                        min_width: px(180),
                        max_width: px(500),
                        max_height: px(280),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::axes(px(10), px(8)),
                        row_gap: px(6),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(6)),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorHoverPopup
                    ZIndex(65)
                    BackgroundColor({colors::PANEL_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Pickable::IGNORE
                ]
                --
                // Bottom Code Editor Status Strip
                Node {
                    width: percent(100),
                    height: px(22),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(10)),
                    column_gap: px(12),
                    border: UiRect::top(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Text("Select a file from the left explorer")
                    CodeEditorStatusLeft
                    TextLayout::no_wrap()
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                    --
                    Text("Ln 1, Col 1   Spaces: 4   UTF-8")
                    CodeEditorStatusRight
                    TextLayout::no_wrap()
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            ]
            --
            // Right-Click Context Menu Popup for File Explorer & Code Editor
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                min_width: px(164),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(4)),
                row_gap: px(2),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            FileContextMenuPopup
            ZIndex(80)
            BackgroundColor({Color::srgba(0.12, 0.128, 0.144, 0.97)})
            BorderColor::all(colors::PANEL_BORDER)
            --
            // Floating / Modal Go to References Popup Overlay
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
                display: Display::None,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: UiRect::all(px(24)),
            }
            CodeEditorReferencesBackdrop
            ZIndex(90)
            BackgroundColor({Color::srgba(0.02, 0.03, 0.05, 0.42)})
            on(on_references_backdrop_press)
            Children [
                Node {
                    width: px(580),
                    max_width: percent(92),
                    max_height: px(420),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(8)),
                    overflow: Overflow::clip(),
                }
                CodeEditorReferencesPopup
                BackgroundColor({colors::PANEL_BG})
                BorderColor::all(colors::ROW_SELECTED_BORDER)
                on(on_references_card_press)
                Children [
                    // Header: Symbol name + count + Close button
                    Node {
                        width: percent(100),
                        height: px(34),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::horizontal(px(12)),
                        column_gap: px(8),
                        border: UiRect::bottom(px(1)),
                    }
                    CodeEditorReferencesHeader
                    BackgroundColor({colors::PANEL_HEADER_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(7),
                        }
                        Pickable::IGNORE
                        Children [
                            @{icons::icon(Icon::Search, 13.0, colors::SYN_FUNCTION)}
                            --
                            Text("References")
                            CodeEditorReferencesTitle
                            TextLayout::no_wrap()
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            width: px(22),
                            height: px(22),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(px(4)),
                        }
                        CodeEditorReferencesCloseBtn
                        BackgroundColor({Color::NONE})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_references_close_over)
                        on(on_references_close_out)
                        on(on_references_close_press)
                        Children [
                            @{icons::icon(Icon::X, 13.0, colors::TEXT_MUTED)}
                        ]
                    ]
                    --
                    // Scrollable Reference Rows
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::scroll_y(),
                    }
                    CodeEditorReferencesScrollArea
                    ScrollPosition::default()
                    Children [
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::all(px(6)),
                            row_gap: px(3),
                        }
                        CodeEditorReferencesList
                    ]
                ]
            ]
        ]
    }
}

// ---------------------------------------------------------------------------
// LSP Catalog & Project Sync
// ---------------------------------------------------------------------------

fn format_script_type(ty: &ScriptType, syms: &SymbolManifest) -> String {
    match ty {
        ScriptType::Never => "Never".into(),
        ScriptType::Any => "Any".into(),
        ScriptType::Unit => "()".into(),
        ScriptType::Ellipsis => "...".into(),
        ScriptType::Bool => "Bool".into(),
        ScriptType::Int => "Int".into(),
        ScriptType::UInt => "UInt".into(),
        ScriptType::Float => "Float".into(),
        ScriptType::Percent => "Percent".into(),
        ScriptType::Duration => "Duration".into(),
        ScriptType::String => "String".into(),
        ScriptType::TextTemplate => "TextTemplate".into(),
        ScriptType::Symbol => "Symbol".into(),
        ScriptType::Selector => "Selector".into(),
        ScriptType::Module => "Module".into(),
        ScriptType::Function => "Fn".into(),
        ScriptType::Task => "Task".into(),
        ScriptType::Tuple => "Tuple".into(),
        ScriptType::TypeParameter(id) | ScriptType::Named(id) => {
            syms.resolve(*id).unwrap_or("Handle").to_string()
        }
        ScriptType::Optional(inner) => format!("{}?", format_script_type(inner, syms)),
        ScriptType::List(inner) => format!("[{}]", format_script_type(inner, syms)),
        ScriptType::TupleOf(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|t| format_script_type(t, syms))
                .collect();
            format!("({})", parts.join(", "))
        }
        ScriptType::Union(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|t| format_script_type(t, syms))
                .collect();
            parts.join(" | ")
        }
        ScriptType::Callable {
            receiver,
            parameters,
            result,
        } => {
            let params: Vec<String> = parameters
                .iter()
                .map(|t| format_script_type(t, syms))
                .collect();
            let ret = format_script_type(result, syms);
            if let Some(receiver) = receiver {
                format!(
                    "{}.({}) -> {ret}",
                    format_script_type(receiver, syms),
                    params.join(", ")
                )
            } else {
                format!("({}) -> {ret}", params.join(", "))
            }
        }
        ScriptType::Enum { name, arguments, .. } | ScriptType::Struct { name, arguments, .. } => {
            let base = syms.resolve(*name).unwrap_or("Type");
            if arguments.is_empty() {
                base.to_string()
            } else {
                let args: Vec<String> = arguments
                    .iter()
                    .map(|t| format_script_type(t, syms))
                    .collect();
                format!("{base}<{}>", args.join(", "))
            }
        }
        ScriptType::Record(_) | ScriptType::PartialRecord(_) => "Record".into(),
        ScriptType::Map(k, v) => format!(
            "Map<{}, {}>",
            format_script_type(k, syms),
            format_script_type(v, syms)
        ),
    }
}

fn format_native_signature(
    name: &str,
    sig: &FunctionSignature,
    syms: &SymbolManifest,
) -> String {
    let mut params: Vec<String> = sig
        .parameters
        .iter()
        .map(|p| format_script_type(p, syms))
        .collect();
    if let Some(var) = &sig.variadic {
        params.push(format!("...{}", format_script_type(var, syms)));
    }
    let ret = format_script_type(&sig.result, syms);
    if ret == "()" {
        format!("fn {name}({})", params.join(", "))
    } else {
        format!("fn {name}({}) -> {ret}", params.join(", "))
    }
}

fn build_host_builtin_sources() -> Vec<BuiltinLibraryFile> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for is_ui in [false, true] {
        let api = hiraku_engine::authoring::script_api(is_ui);
        for src in api.sources {
            let uri = if src.path.ends_with("/ui/widgets.hks") {
                builtin_uri_for_name("ui.hks")
            } else {
                builtin_uri_for_name(&src.path)
            };
            if seen.insert(uri.clone()) {
                out.push(BuiltinLibraryFile::new(uri, src.namespace, src.source));
            }
        }
    }
    out
}

fn build_host_completion_symbols() -> Vec<CompletionSymbol> {
    let mut map: BTreeMap<String, CompletionSymbol> = BTreeMap::new();

    // 0. Extract HKS core standard library symbols & doc comments automatically from `core.hks`.
    for sym in hiraku_lsp::completion::core_stdlib_symbols() {
        map.entry(sym.name.clone()).or_insert(sym);
    }

    // 1. Extract engine Story & UI stdlib `.hks` symbols (with automatically extracted `///`
    //    and `/** ... */` doc comments) and typed native signatures from the manifest.
    for is_ui in [false, true] {
        let api = hiraku_engine::authoring::script_api(is_ui);
        for src in &api.sources {
            for sym in hiraku_lsp::completion::exported_symbols_for_module(
                src.namespace.as_deref(),
                &src.source,
            ) {
                map.entry(sym.name.clone())
                    .and_modify(|existing| {
                        if existing.documentation.is_none() && sym.documentation.is_some() {
                            *existing = sym.clone();
                        }
                    })
                    .or_insert(sym);
            }
        }
        let syms = api.manifest.symbols();
        for (name, id) in api.manifest.names() {
            if name.starts_with("intrinsics") {
                continue;
            }
            if let Some((owner, prop)) = name.split_once("::get#") {
                if owner.is_empty() || prop.is_empty() || prop.contains('#') || prop.contains("::") {
                    continue;
                }
                let qualified = format!("{owner}.{prop}");
                let writable = api
                    .manifest
                    .resolve(&format!("{owner}::set#{prop}"))
                    .is_some();
                let ty = api
                    .manifest
                    .signature(id)
                    .map(|sig| format_script_type(&sig.result, syms))
                    .unwrap_or_else(|| "Any".to_string());
                let kw = if writable { "var" } else { "let" };
                map.entry(qualified.clone()).or_insert(CompletionSymbol {
                    name: qualified.clone(),
                    detail: format!("{kw} {qualified}: {ty}"),
                    kind: CompletionKind::Variable,
                    documentation: None,
                });
                continue;
            }
            if name.contains('#') || name.contains("::") {
                continue;
            }
            if let Some(sig) = api.manifest.signature(id)
                && matches!(sig.receiver, Some(ScriptType::String))
            {
                let qualified = format!("String.{name}");
                let detail = format_native_signature(&qualified, sig, syms);
                map.entry(qualified.clone()).or_insert(CompletionSymbol {
                    name: qualified,
                    detail,
                    kind: CompletionKind::Function,
                    documentation: None,
                });
                continue;
            }
            let detail = api
                .manifest
                .signature(id)
                .map(|sig| format_native_signature(name, sig, syms))
                .unwrap_or_else(|| format!("fn {name}(...)"));
            map.entry(name.to_string()).or_insert(CompletionSymbol {
                name: name.to_string(),
                detail,
                kind: CompletionKind::Function,
                documentation: None,
            });
        }
        for selector in api.manifest.selectors() {
            if selector.starts_with("intrinsics") || selector.contains('#') {
                continue;
            }
            if let Some(methods) = api.manifest.selectors_for(selector) {
                for (method, id) in methods {
                    if method.contains('#') || method.contains("::") {
                        continue;
                    }
                    let qualified = format!("{selector}.{method}");
                    let detail = api
                        .manifest
                        .signature(id)
                        .map(|sig| format_native_signature(&qualified, sig, syms))
                        .unwrap_or_else(|| format!("fn {qualified}(...)"));
                    map.entry(qualified.clone()).or_insert(CompletionSymbol {
                        name: qualified,
                        detail,
                        kind: CompletionKind::Function,
                        documentation: None,
                    });
                }
            }
        }
    }

    // 2. Register fluent constructors and their builder methods (e.g. `char.pose`, `bg.fade`)
    //    so dot-completion after `char("hero").` or `char("hero").pose("smile").` works out of the box!
    //    Preserve any doc comments already extracted from `.hks` stdlib declarations (e.g. `Actor.*`).
    let schema = hiraku_engine::authoring::fluent_api_schema();
    for ctor in &schema.constructors {
        let params: Vec<String> = ctor
            .params
            .iter()
            .map(|p| format_fluent_param_type(&p.kind, p.optional))
            .collect();
        let detail = format!(
            "fn {}({}) -> {}",
            ctor.callee,
            params.join(", "),
            ctor.builder_type
        );
        let existing_doc = map
            .get(&ctor.callee)
            .and_then(|s| s.documentation.clone());
        let existing_detail = map
            .get(&ctor.callee)
            .filter(|s| s.documentation.is_some())
            .map(|s| s.detail.clone());
        map.insert(
            ctor.callee.clone(),
            CompletionSymbol {
                name: ctor.callee.clone(),
                detail: existing_detail.unwrap_or(detail),
                kind: CompletionKind::Function,
                documentation: existing_doc,
            },
        );
        if let Some(builder) = schema.builder(&ctor.builder_type) {
            for m in &builder.methods {
                let m_params: Vec<String> = m
                    .params
                    .iter()
                    .map(|p| format_fluent_param_type(&p.kind, p.optional))
                    .collect();
                let m_detail =
                    format!("fn {}({}) -> {}", m.name, m_params.join(", "), m.return_type);
                let qualified = format!("{}.{}", ctor.callee, m.name);
                // Inherit extracted `.hks` docs from `Actor.<method>` when the constructor is `char`.
                let inherited = if ctor.callee == "char" {
                    map.get(&format!("Actor.{}", m.name)).cloned()
                } else {
                    None
                };
                map.entry(qualified.clone()).or_insert(CompletionSymbol {
                    name: qualified,
                    detail: inherited
                        .as_ref()
                        .map_or(m_detail, |s| s.detail.clone()),
                    kind: CompletionKind::Function,
                    documentation: inherited.and_then(|s| s.documentation),
                });
            }
        }
    }

    // 3. Common UI component builders & control flow helpers for `.hks` files.
    for (name, detail) in [
        ("Column", "fn Column(children) -> UiNode"),
        ("Row", "fn Row(children) -> UiNode"),
        ("Stack", "fn Stack(children) -> UiNode"),
        ("Panel", "fn Panel(children) -> UiNode"),
        ("Scroll", "fn Scroll(children) -> UiNode"),
        ("Text", "fn Text(text: String) -> UiNode"),
        ("Image", "fn Image(asset: String) -> UiNode"),
        ("Button", "fn Button(label: String) -> UiNode"),
        ("Slider", "fn Slider(value: Float) -> UiNode"),
        ("Checkbox", "fn Checkbox(checked: Bool) -> UiNode"),
        ("TextInput", "fn TextInput(value: String) -> UiNode"),
        ("Spacer", "fn Spacer() -> UiNode"),
        ("par", "fn par(block) -> Task"),
        ("seq", "fn seq(block) -> Task"),
        ("await", "fn await(task: Task)"),
        ("wait", "fn wait(duration: Duration)"),
    ] {
        map.entry(name.to_string()).or_insert(CompletionSymbol {
            name: name.to_string(),
            detail: detail.to_string(),
            kind: CompletionKind::Function,
            documentation: None,
        });
    }

    map.into_values().collect()
}

fn format_fluent_param_type(
    kind: &hiraku_engine::authoring::FluentParamKind,
    optional: bool,
) -> String {
    use hiraku_engine::authoring::FluentParamKind;
    let base: String = match kind {
        FluentParamKind::String { .. } => "String".into(),
        FluentParamKind::Float => "Float".into(),
        FluentParamKind::Int => "Int".into(),
        FluentParamKind::Bool => "Bool".into(),
        FluentParamKind::Duration => "Duration".into(),
        FluentParamKind::Enum { enum_names } => {
            if enum_names.is_empty() {
                "Enum".into()
            } else {
                enum_names.join(" | ")
            }
        }
        FluentParamKind::Handle { type_name } => type_name.clone(),
        FluentParamKind::Any => "Any".into(),
    };
    if optional {
        format!("{base}?")
    } else {
        base
    }
}

/// Prevents `bevy_input_focus::tab_navigation::handle_tab_navigation` from stealing `Tab`
/// away from the focused `CodeEditorSurface` so `Tab` always indents or accepts LSP completions.
fn on_code_surface_focused_key(mut ev: On<FocusedInput<KeyboardInput>>) {
    if matches!(
        ev.input.key_code,
        KeyCode::Tab | KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape
    ) {
        ev.propagate(false);
    }
}

fn canonical_module_name(rel_path: &str) -> Option<String> {
    let trimmed = rel_path.strip_suffix(".hks")?;
    let segments: Vec<String> = trimmed
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('-', "_"))
        .collect();
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("."))
    }
}

fn document_kind_for_path(rel_path: &str) -> DocumentKind {
    if rel_path.ends_with(".hson") {
        DocumentKind::Hson
    } else {
        DocumentKind::Hks
    }
}

fn load_file_source(project: &EditorProject, rel_path: &str, kind: DocumentKind) -> String {
    if kind == DocumentKind::Hks
        && let Some(doc) = project.documents.get(rel_path)
    {
        return doc.source.clone();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let full = project.root.join(rel_path);
        if let Ok(text) = std::fs::read_to_string(&full) {
            return text;
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(bytes) = project.psd_overlay.files.get(rel_path)
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            return text.to_string();
        }
    }
    String::new()
}

fn scan_project_hson_files(project: &EditorProject) -> Vec<String> {
    let mut found = BTreeSet::new();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let root = &project.root;
        fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut BTreeSet<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with('.') || name_str == "temp" || name_str == "target" || name_str == "build" {
                    continue;
                }
                if path.is_dir() {
                    walk(root, &path, out);
                } else if path.extension().and_then(|e| e.to_str()) == Some("hson")
                    && let Ok(rel) = path.strip_prefix(root)
                {
                    out.insert(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        walk(root, root, &mut found);
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = project;
        found.insert("project.hson".to_string());
    }
    found.into_iter().collect()
}

fn diag_error_warn_counts(diags: &[Diagnostic]) -> (usize, usize) {
    let mut errs = 0usize;
    let mut warns = 0usize;
    for d in diags {
        match d.severity {
            Severity::Error => errs += 1,
            Severity::Warning => warns += 1,
        }
    }
    (errs, warns)
}

fn sync_lsp_and_project_files(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
) {
    if *view_mode != AppViewMode::Workbench {
        return;
    }

    if let Some(tm) = theme_mgr.as_deref()
        && state.last_theme_rev != tm.revision
    {
        state.last_theme_rev = tm.revision;
        state.banner_dirty = true;
        state.context_menu_dirty = true;
        state.references_popup.dirty = true;
        state.hover.dirty = true;
        state.tabs_dirty = true;
        state.content_dirty = true;
        state.overlay_dirty = true;
    }

    let on_script_tab = *workspace_tab == WorkbenchWorkspaceTab::Script;
    if !on_script_tab {
        if state.was_on_script_tab {
            state.was_on_script_tab = false;
            // Flush any debounced code edits immediately when leaving the Script tab so
            // Story / UI / Characters / Play always see the latest buffer contents.
            state.flush_pending_edits(&mut project);
            state.references_popup.close();
        }
        return;
    }
    if !state.was_on_script_tab {
        state.was_on_script_tab = true;
        state.banner_dirty = true;
    }

    if !state.host_symbols_loaded {
        state.load_host_catalog();
    }

    // Reset state if the user opened a different project.
    if state.indexed_project_root.as_ref() != Some(&project.root) {
        state.indexed_project_root = Some(project.root.clone());
        state.indexed_project_revision = u64::MAX;
        state.hson_scan_revision = u64::MAX;
        state.open_tabs.clear();
        state.active_file = None;
        state.buffers.clear();
        state.collapsed_folders.clear();
        for folder in ["textures", "bgm", "sfx", "voices", "movies", "fonts"] {
            state.collapsed_folders.insert(folder.to_string());
        }
        state.selected_folder = None;
        state.completion.close();
        state.context_menu = None;
        state.references_popup.close();
        state.pending_lsp_refresh = None;
        state.pending_project_refresh = None;
        state.service.clear_project_modules();
        state.tree_dirty = true;
        state.tabs_dirty = true;
        state.banner_dirty = true;
        state.content_dirty = true;
        state.overlay_dirty = true;
    }

    // Incrementally re-index only changed project modules when `EditorProject` changes.
    if state.indexed_project_revision != project.revision {
        state.indexed_project_revision = project.revision;

        // Re-scan `.hson` files when assets or project structure changed.
        if state.hson_scan_revision != project.assets_revision {
            state.project_hson_files = scan_project_hson_files(&project);
            state.hson_scan_revision = project.assets_revision;
        }

        // Drop deleted modules without wiping & reparsing all surviving files!
        state
            .service
            .retain_project_modules(|p| project.documents.contains_key(p));
        for (path, doc) in &project.documents {
            // Skip files that currently have un-flushed edits in the code editor buffer.
            if state
                .buffers
                .get(path)
                .is_some_and(|e| !e.project_synced)
            {
                continue;
            }
            let module = canonical_module_name(path);
            state
                .service
                .set_project_module_source(path, module.as_deref(), &doc.source);
        }

        // Remove deleted `.hks` files from open tabs/buffers (never closing virtual `builtin://` tabs!),
        // and pull external edits (e.g. from Story Inspector, UI Editor, Save, or Undo).
        let stale_tabs: Vec<String> = state
            .open_tabs
            .iter()
            .filter(|p| {
                !is_builtin_uri(p)
                    && document_kind_for_path(p) == DocumentKind::Hks
                    && !project.documents.contains_key(*p)
            })
            .cloned()
            .collect();
        for stale in stale_tabs {
            state.open_tabs.retain(|p| p != &stale);
            state.buffers.remove(&stale);
            state.service.close(&stale);
            if state.active_file.as_deref() == Some(stale.as_str()) {
                state.active_file = state.open_tabs.last().cloned();
            }
        }

        let open_hks: Vec<String> = state
            .buffers
            .iter()
            .filter(|(p, b)| !b.read_only && !is_builtin_uri(p) && b.kind == DocumentKind::Hks)
            .map(|(p, _)| p.clone())
            .collect();
        let mut any_reloaded = false;
        for path in open_hks {
            let Some(doc) = project.documents.get(&path) else {
                continue;
            };
            let need_reload = state.buffers.get(&path).is_some_and(|entry| {
                entry.project_synced
                    && entry.synced_project_revision != project.revision
                    && entry.buffer.text() != doc.source
            });
            let dirty_changed = state
                .buffers
                .get(&path)
                .is_some_and(|entry| entry.project_synced && entry.dirty != doc.dirty);
            if need_reload {
                let mod_name = canonical_module_name(&path);
                let snap = state.service.update_for_editor(
                    &path,
                    DocumentKind::Hks,
                    mod_name.as_deref(),
                    &doc.source,
                );
                let new_diags = snap.diagnostics.clone();
                let new_highlights = snap.highlights.clone();
                if let Some(entry) = state.buffers.get_mut(&path) {
                    entry.buffer.replace_all_text(&doc.source, false);
                    entry.diagnostics = new_diags;
                    entry.highlights = new_highlights;
                    entry.lsp_synced = true;
                    entry.project_synced = true;
                    entry.diag_revision = entry.diag_revision.wrapping_add(1);
                    entry.dirty = doc.dirty;
                    entry.synced_project_revision = project.revision;
                    any_reloaded = true;
                }
            } else if dirty_changed && let Some(entry) = state.buffers.get_mut(&path) {
                entry.dirty = doc.dirty;
                entry.synced_project_revision = project.revision;
            }
        }
        state.tree_dirty = true;
        state.tabs_dirty = true;
        if any_reloaded {
            state.content_dirty = true;
            state.overlay_dirty = true;
        }
    }

    // When entering the Script tab with nothing open yet, automatically open the project's
    // currently active script (or the first script in the project).
    if state.active_file.is_none() {
        let candidate = project
            .active_tab
            .clone()
            .filter(|p| project.documents.contains_key(p))
            .or_else(|| project.documents.keys().next().cloned())
            .or_else(|| state.project_hson_files.first().cloned());
        if let Some(path) = candidate {
            state.open_file(&project, &path, None);
        }
    }
}

// ---------------------------------------------------------------------------
// Monospace Cell Width Calibration
// ---------------------------------------------------------------------------

fn calibrate_code_cell_width(
    q_probe: Query<(&TextLayoutInfo, &ComputedNode), With<CodeEditorMetricProbe>>,
    q_changed_lines: Query<(), (With<CodeEditorLineText>, Changed<TextLayoutInfo>)>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok((info, computed)) = q_probe.single()
        && info.size.x > 1.0
    {
        let inv_scale = computed.inverse_scale_factor();
        let measured = (info.size.x * inv_scale) / 20.0;
        if (4.0..=16.0).contains(&measured) && (measured - state.cell_width).abs() > 0.02 {
            state.cell_width = measured;
            state.overlay_dirty = true;
            state.completion_dirty = true;
            redraw.write(RequestRedraw);
        }
    }
    // Whenever Bevy's TextPipeline finishes shaping any visible code line (after typing,
    // scrolling, font load, or DPI change), re-sync caret/selection/highlights to exact
    // Parley glyph advances.
    if !q_changed_lines.is_empty() {
        state.overlay_dirty = true;
        if state.completion.open {
            state.completion_dirty = true;
        }
        redraw.write(RequestRedraw);
    }
}

// ---------------------------------------------------------------------------
// File Explorer Interactions & Tree Rebuild
// ---------------------------------------------------------------------------

fn on_explorer_search_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q: Query<&EditableText, With<FileExplorerSearchInput>>,
    mut state: ResMut<ScriptEditorState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    if let Ok(editable) = q.get(change.event_target()) {
        let next = editable.value().to_string();
        if state.explorer_filter != next {
            state.explorer_filter = next;
            state.tree_dirty = true;
        }
    }
}

fn on_explorer_new_file_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    state: Res<ScriptEditorState>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let suggested = suggest_next_script_path(&project, state.selected_folder.as_deref());
    create_modal.open_for_script(suggested, None);
}

fn on_explorer_new_folder_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    state: Res<ScriptEditorState>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let suggested = suggest_next_folder_path(&project, state.selected_folder.as_deref());
    create_modal.open_for_folder(suggested, None);
}

fn on_explorer_refresh_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
) {
    project.refresh_assets();
    state.project_hson_files = scan_project_hson_files(&project);
    state.hson_scan_revision = project.assets_revision;
    state.tree_dirty = true;
}

fn on_explorer_splitter_press(
    mut press: On<PointerPress>,
    mut state: ResMut<ScriptEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.dragging_splitter = true;
    press.propagate(false);
}

fn on_folder_row_press(
    mut press: On<PointerPress>,
    q: Query<&FileTreeFolderRow>,
    mut state: ResMut<ScriptEditorState>,
) {
    let Ok(row) = q.get(press.event_target()) else {
        return;
    };
    if press.button == PointerButton::Primary {
        let path = row.folder_path.clone();
        if state.collapsed_folders.contains(&path) {
            state.collapsed_folders.remove(&path);
        } else {
            state.collapsed_folders.insert(path.clone());
        }
        state.selected_folder = Some(path);
        state.context_menu = None;
        state.tree_dirty = true;
        state.context_menu_dirty = true;
        press.propagate(false);
    } else if press.button == PointerButton::Secondary {
        state.selected_folder = Some(row.folder_path.clone());
        state.context_menu = Some(ScriptContextMenuState::FileTree(FileContextMenuState {
            target_path: row.folder_path.clone(),
            is_folder: true,
            pos_logical: press.pointer.position,
        }));
        state.context_menu_dirty = true;
        press.propagate(false);
    }
}

fn on_folder_new_file_press(
    mut press: On<PointerPress>,
    q: Query<&FileTreeFolderNewFileBtn>,
    project: Res<EditorProject>,
    mut create_modal: ResMut<CreateModalState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q.get(press.event_target()) {
        let suggested = suggest_next_script_path(&project, Some(&btn.folder_path));
        create_modal.open_for_script(suggested, None);
        press.propagate(false);
    }
}

fn on_file_row_press(
    mut press: On<PointerPress>,
    q: Query<&FileTreeFileRow>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut focus: ResMut<InputFocus>,
) {
    let Ok(row) = q.get(press.event_target()) else {
        return;
    };
    if press.button == PointerButton::Primary {
        let path = row.file_path.clone();
        state.open_file(&project, &path, None);
        if project.documents.contains_key(&path) {
            project.open_script(&path);
        }
        if let Ok(surface) = q_surface.single() {
            focus.set(surface, FocusCause::Pressed);
        }
        state.context_menu = None;
        state.context_menu_dirty = true;
        press.propagate(false);
    } else if press.button == PointerButton::Secondary {
        state.context_menu = Some(ScriptContextMenuState::FileTree(FileContextMenuState {
            target_path: row.file_path.clone(),
            is_folder: false,
            pos_logical: press.pointer.position,
        }));
        state.context_menu_dirty = true;
        press.propagate(false);
    }
}

fn jump_to_navigation_location(
    state: &mut ScriptEditorState,
    project: &mut EditorProject,
    loc: &NavigationLocation,
) {
    state.open_file(project, &loc.path, Some(loc.line));
    if !is_builtin_uri(&loc.path) && project.documents.contains_key(&loc.path) {
        project.open_script(&loc.path);
    }
    if let Some(entry) = state.buffers.get_mut(&loc.path) {
        let start = clamp_to_char_boundary(entry.buffer.text(), loc.span.start);
        let end = clamp_to_char_boundary(entry.buffer.text(), loc.span.end);
        if end > start && !entry.buffer.text()[start..end].contains('\n') {
            // Select the matched token while keeping `cursor == start` for caret & navigation tests.
            entry.buffer.set_selection_range(end, start);
        } else {
            entry.buffer.set_cursor(start, false);
        }
        let (line, _) = entry.buffer.offset_to_line_col(start);
        entry.scroll_y = (line as f32 * CODE_LINE_HEIGHT - 120.0).max(0.0);
    }
    state.references_popup.close();
    state.reset_caret_blink();
    state.completion.close();
    state.hover.clear();
    state.content_dirty = true;
    state.overlay_dirty = true;
    state.tabs_dirty = true;
    state.banner_dirty = true;
    state.tree_dirty = true;
}

fn active_palette(theme_mgr: Option<&ThemeManager>) -> EditorPalette {
    theme_mgr
        .map(|tm| tm.active.clone())
        .unwrap_or_else(EditorPalette::dark)
}

fn on_context_menu_row_over(
    over: On<PointerOver>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut q_bg: Query<&mut BackgroundColor, With<FileContextAction>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(over.event_target()) {
        bg.0 = active_palette(theme_mgr.as_deref()).row_hover;
    }
}

fn on_context_menu_row_out(
    out: On<PointerOut>,
    mut q_bg: Query<&mut BackgroundColor, With<FileContextAction>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

#[allow(clippy::too_many_arguments)]
fn on_context_menu_action_press(
    mut press: On<PointerPress>,
    q: Query<&FileContextAction>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut clipboard: ResMut<Clipboard>,
    mut project: ResMut<EditorProject>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut state: ResMut<ScriptEditorState>,
    mut create_modal: ResMut<CreateModalState>,
    mut rename_modal: ResMut<RenameModalState>,
    mut focus: ResMut<InputFocus>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(action) = q.get(press.event_target()) else {
        return;
    };
    match action.clone() {
        FileContextAction::OpenFile(path) => {
            state.open_file(&project, &path, None);
            if project.documents.contains_key(&path) {
                project.open_script(&path);
            }
        }
        FileContextAction::OpenInStory(path) => {
            if project.documents.contains_key(&path) {
                project.open_script(&path);
                *workspace_tab = WorkbenchWorkspaceTab::Story;
            }
        }
        FileContextAction::RenameFile(path) => {
            rename_modal.open_for_script(path);
        }
        FileContextAction::DeleteFile(path) => {
            if project.delete_script(&path) {
                state.close_tab(&path);
                state.tree_dirty = true;
            }
        }
        FileContextAction::NewFileInFolder(folder) => {
            let suggested = suggest_next_script_path(&project, Some(&folder));
            create_modal.open_for_script(suggested, None);
        }
        FileContextAction::NewFolderInFolder(folder) => {
            let suggested = suggest_next_folder_path(&project, Some(&folder));
            create_modal.open_for_folder(suggested, None);
        }
        FileContextAction::RenameFolder(folder) => {
            let rel = folder.strip_prefix("scripts/").unwrap_or(&folder);
            if !rel.is_empty() && rel != "scripts" && rel != "ui" {
                rename_modal.open_for_folder(rel.to_string());
            }
        }
        FileContextAction::DeleteFolder(folder) => {
            let rel = folder.strip_prefix("scripts/").unwrap_or(&folder);
            if !rel.is_empty() && rel != "scripts" && rel != "ui" {
                let removed = project.delete_folder(rel);
                if removed > 0 {
                    state.tree_dirty = true;
                    state.tabs_dirty = true;
                }
            }
        }
        FileContextAction::JumpToLocation(loc) => {
            jump_to_navigation_location(&mut state, &mut project, &loc);
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::OpenReferencesPopup {
            symbol_name,
            references,
        } => {
            let origin = state.active_file.clone().unwrap_or_default();
            state.references_popup.open_for(symbol_name, origin, references);
            state.completion.close();
            state.hover.clear();
        }
        FileContextAction::CopySelection => {
            if let Some((_, entry)) = state.active_entry() {
                let text_to_copy = entry
                    .buffer
                    .selected_text()
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
                        format!("{}\n", entry.buffer.line_str(line))
                    });
                let _ = clipboard.set_text(text_to_copy);
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::CutSelection => {
            if !state.is_active_read_only() {
                let mut mutated = false;
                if let Some((_, entry)) = state.active_entry_mut() {
                    if let Some(sel) = entry.buffer.selected_text() {
                        let _ = clipboard.set_text(sel.to_string());
                        entry.buffer.backspace();
                        mutated = true;
                    } else {
                        let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
                        let line_text = format!("{}\n", entry.buffer.line_str(line));
                        let _ = clipboard.set_text(line_text);
                        entry.buffer.select_line_at(entry.buffer.cursor);
                        entry.buffer.backspace();
                        mutated = true;
                    }
                }
                if mutated {
                    after_buffer_mutated(&mut state, &mut project, false, false);
                }
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::PasteClipboard => {
            if !state.is_active_read_only() {
                let mut read = clipboard.fetch_text();
                match read.poll_result() {
                    Some(Ok(text)) => {
                        if let Some((_, entry)) = state.active_entry_mut() {
                            entry.buffer.insert_text(&text);
                        }
                        after_buffer_mutated(&mut state, &mut project, false, false);
                    }
                    None => {
                        state.pending_paste = Some(read);
                    }
                    Some(Err(_)) => {}
                }
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::SelectAll => {
            if let Some((_, entry)) = state.active_entry_mut() {
                entry.buffer.select_all();
                state.overlay_dirty = true;
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::FormatActiveDocument => {
            if !state.is_active_read_only() {
                format_active_code_buffer(&mut state, &mut project);
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
    }
    state.context_menu = None;
    state.context_menu_dirty = true;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

#[derive(Default)]
struct FileTreeNode {
    folders: BTreeMap<String, FileTreeNode>,
    files: Vec<String>,
}

impl FileTreeNode {
    fn insert_file(&mut self, full_path: &str) {
        let parts: Vec<&str> = full_path.split('/').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return;
        }
        let mut cursor = self;
        for dir in &parts[..parts.len() - 1] {
            cursor = cursor.folders.entry((*dir).to_string()).or_default();
        }
        cursor.files.push(full_path.to_string());
    }
}

fn rebuild_file_explorer_tree(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    project: Res<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    q_list: Query<Entity, With<FileExplorerTreeList>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.tree_dirty {
        return;
    }
    let Ok(list_ent) = q_list.single() else {
        return;
    };
    state.tree_dirty = false;
    commands.entity(list_ent).despawn_children();

    let filter = state.explorer_filter.trim().to_ascii_lowercase();

    // Count diagnostics per file path from both project diagnostics/warnings and open buffers.
    let mut diag_counts: HashMap<String, (usize, usize)> = HashMap::new();
    for d in &project.diagnostics {
        let entry = diag_counts.entry(d.path.clone()).or_default();
        entry.0 += 1;
    }
    for w in &project.warnings {
        let entry = diag_counts.entry(w.path.clone()).or_default();
        entry.1 += 1;
    }
    for (path, buf) in &state.buffers {
        if !buf.diagnostics.is_empty() {
            let (errs, warns) = diag_error_warn_counts(&buf.diagnostics);
            let entry = diag_counts.entry(path.clone()).or_default();
            entry.0 = entry.0.max(errs);
            entry.1 = entry.1.max(warns);
        }
    }

    let mut root = FileTreeNode::default();
    for path in project.documents.keys() {
        if filter.is_empty() || path.to_ascii_lowercase().contains(&filter) {
            root.insert_file(path);
        }
    }
    for path in &state.project_hson_files {
        if filter.is_empty() || path.to_ascii_lowercase().contains(&filter) {
            root.insert_file(path);
        }
    }

    let mut row_count = 0usize;
    spawn_tree_node(
        &mut commands,
        list_ent,
        &root,
        "",
        0,
        !filter.is_empty(),
        &project,
        &state,
        &diag_counts,
        &mut row_count,
    );

    if row_count == 0 {
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(12)),
                }
                Children [
                    Text("No matching project files")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(list_ent).add_child(empty);
    }
    redraw.write(RequestRedraw);
}

#[allow(clippy::too_many_arguments)]
fn spawn_tree_node(
    commands: &mut Commands,
    parent: Entity,
    node: &FileTreeNode,
    prefix: &str,
    depth: usize,
    force_expand: bool,
    project: &EditorProject,
    state: &ScriptEditorState,
    diag_counts: &HashMap<String, (usize, usize)>,
    row_count: &mut usize,
) {
    let indent_px = 6.0 + depth as f32 * 14.0;
    for (folder_name, child) in &node.folders {
        let full_folder = if prefix.is_empty() {
            folder_name.clone()
        } else {
            format!("{prefix}/{folder_name}")
        };
        let collapsed = !force_expand && state.collapsed_folders.contains(&full_folder);
        let chevron = if collapsed {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        };
        let folder_icon = if collapsed {
            Icon::Folder
        } else {
            Icon::FolderOpen
        };
        let folder_color = if full_folder == "ui" || full_folder.starts_with("ui/") {
            colors::CMD_SEQUENCE
        } else if full_folder == "scripts" || full_folder.starts_with("scripts/") {
            colors::CALL_CYAN
        } else {
            colors::PAUSE_AMBER
        };
        let is_selected = state.selected_folder.as_deref() == Some(full_folder.as_str());
        let bg = if is_selected {
            Color::srgba(0.20, 0.25, 0.34, 0.45)
        } else {
            Color::NONE
        };
        let folder_label = folder_name.clone();
        let row_path = full_folder.clone();
        let btn_path = full_folder.clone();
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(24),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect {
                        left: px(indent_px),
                        right: px(6),
                        top: px(0),
                        bottom: px(0),
                    },
                    border_radius: BorderRadius::all(px(4)),
                }
                FileTreeFolderRow { folder_path: {row_path} }
                BackgroundColor({bg})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_folder_row_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        flex_grow: 1.0,
                        min_width: px(0),
                        overflow: Overflow::clip(),
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(chevron, 11.5, colors::TEXT_MUTED)}
                        --
                        @{icons::icon(folder_icon, 13.0, folder_color)}
                        --
                        Text({folder_label})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        width: px(18),
                        height: px(18),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border_radius: BorderRadius::all(px(3)),
                    }
                    FileTreeFolderNewFileBtn { folder_path: {btn_path} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("New Script Here")
                    on(on_folder_new_file_press)
                    Children [
                        @{icons::icon(Icon::Plus, 11.0, colors::TEXT_MUTED)}
                    ]
                ]
            })
            .id();
        commands.entity(parent).add_child(row);
        *row_count += 1;

        if !collapsed {
            spawn_tree_node(
                commands,
                parent,
                child,
                &full_folder,
                depth + 1,
                force_expand,
                project,
                state,
                diag_counts,
                row_count,
            );
        }
    }

    let mut files = node.files.clone();
    files.sort();
    for file_path in files {
        let file_name = file_path
            .rsplit('/')
            .next()
            .unwrap_or(&file_path)
            .to_string();
        let active = state.active_file.as_deref() == Some(file_path.as_str());
        let dirty = state
            .buffers
            .get(&file_path)
            .map(|b| b.dirty)
            .unwrap_or_else(|| {
                project
                    .documents
                    .get(&file_path)
                    .is_some_and(|d| d.dirty)
            });
        let (errs, warns) = diag_counts.get(&file_path).copied().unwrap_or((0, 0));
        let (file_icon, icon_color) = if file_path.ends_with(".hson") {
            (Icon::Braces, colors::PAUSE_AMBER)
        } else if project.is_ui_script(&file_path) {
            (Icon::LayoutGrid, colors::CMD_SEQUENCE)
        } else {
            (Icon::FileCode, colors::SYN_FUNCTION)
        };
        let bg = if active {
            colors::ROW_SELECTED_BG
        } else {
            Color::NONE
        };
        let border = if active {
            colors::ROW_SELECTED_BORDER
        } else {
            Color::NONE
        };
        let text_color = if errs > 0 {
            colors::ERROR_RED
        } else if active {
            colors::TEXT_PRIMARY
        } else {
            Color::srgb(0.82, 0.84, 0.88)
        };
        let badge_text = if errs > 0 {
            format!("{errs}")
        } else if warns > 0 {
            format!("{warns}")
        } else {
            String::new()
        };
        let badge_color = if errs > 0 {
            colors::ERROR_RED
        } else {
            colors::PAUSE_AMBER
        };
        let row_file = file_path.clone();
        let file_indent = indent_px + 12.0;

        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(24),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect {
                        left: px(file_indent),
                        right: px(6),
                        top: px(0),
                        bottom: px(0),
                    },
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                FileTreeFileRow { file_path: {row_file} }
                BackgroundColor({bg})
                BorderColor::all(border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_file_row_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        flex_grow: 1.0,
                        min_width: px(0),
                        overflow: Overflow::clip(),
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(file_icon, 12.5, icon_color)}
                        --
                        Text({file_name})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({text_color})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        flex_shrink: 0.0,
                    }
                    Pickable::IGNORE
                    Children [
                        Node {
                            width: px(6),
                            height: px(6),
                            border_radius: BorderRadius::all(px(3)),
                            display: {if dirty { Display::Flex } else { Display::None }},
                        }
                        BackgroundColor({colors::DIRTY_DOT})
                        Pickable::IGNORE
                        --
                        Text({badge_text})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({badge_color})
                        Pickable::IGNORE
                    ]
                ]
            })
            .id();
        commands.entity(parent).add_child(row);
        *row_count += 1;
    }
}

fn format_compact_location(active_file: &str, loc: &NavigationLocation) -> String {
    if loc.path == active_file {
        format!("Ln {}", loc.line)
    } else {
        let name = loc.path.rsplit('/').next().unwrap_or(&loc.path);
        format!("{name}:{}", loc.line)
    }
}

fn spawn_context_menu_row(
    commands: &mut Commands,
    popup_ent: Entity,
    ic: Icon,
    label: String,
    hint: Option<String>,
    col: Color,
    hint_col: Color,
    action: FileContextAction,
) {
    let hint_text = hint.unwrap_or_default();
    let has_hint = !hint_text.is_empty();
    let btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(25),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(8)),
                column_gap: px(12),
                border_radius: BorderRadius::all(px(4)),
            }
            action
            BackgroundColor({Color::NONE})
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_context_menu_row_over)
            on(on_context_menu_row_out)
            on(on_context_menu_action_press)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                }
                Pickable::IGNORE
                Children [
                    @{icons::icon(ic, 12.0, col)}
                    --
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({col})
                    Pickable::IGNORE
                ]
            ]
        })
        .id();
    if has_hint {
        let hint_ent = commands
            .spawn_scene(bsn! {
                Text({hint_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({hint_col})
                Pickable::IGNORE
            })
            .id();
        commands.entity(btn).add_child(hint_ent);
    }
    commands.entity(popup_ent).add_child(btn);
}

fn spawn_context_menu_separator(commands: &mut Commands, popup_ent: Entity, border_col: Color) {
    let sep = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(1),
                margin: UiRect::vertical(px(3)),
            }
            BackgroundColor({border_col})
            Pickable::IGNORE
        })
        .id();
    commands.entity(popup_ent).add_child(sep);
}

#[allow(clippy::too_many_arguments)]
fn rebuild_file_context_menu(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    project: Res<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    q_root: Query<(&ComputedNode, &UiGlobalTransform), With<ScriptWorkspaceRoot>>,
    mut q_popup: Query<
        (Entity, &mut Node, &mut BackgroundColor, &mut BorderColor),
        With<FileContextMenuPopup>,
    >,
    mut commands: Commands,
) {
    if !state.context_menu_dirty {
        return;
    }
    state.context_menu_dirty = false;
    let Ok((popup_ent, mut node, mut popup_bg, mut popup_border)) = q_popup.single_mut() else {
        return;
    };
    commands.entity(popup_ent).despawn_children();
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        node.display = Display::None;
        return;
    }
    let Some(menu) = state.context_menu.clone() else {
        node.display = Display::None;
        return;
    };
    node.display = Display::Flex;

    let palette = active_palette(theme_mgr.as_deref());
    popup_bg.0 = if palette.is_dark {
        Color::srgba(0.12, 0.128, 0.144, 0.98)
    } else {
        Color::srgba(0.988, 0.991, 0.996, 0.99)
    };
    *popup_border = BorderColor::all(palette.panel_border);

    let (root_left, root_top, root_w, root_h) = q_root
        .single()
        .map(|(c, tf)| {
            let inv = c.inverse_scale_factor();
            let size = c.size() * inv;
            let (_, _, center_phys) = tf.to_scale_angle_translation();
            let center = center_phys * inv;
            (
                center.x - size.x * 0.5,
                center.y - size.y * 0.5,
                size.x,
                size.y,
            )
        })
        .unwrap_or((0.0, 36.0, 1280.0, 720.0));

    match menu {
        ScriptContextMenuState::FileTree(file_menu) => {
            node.min_width = px(164);
            node.max_width = Val::Auto;
            let items: Vec<(Icon, &str, Color, FileContextAction)> = if file_menu.is_folder {
                let mut v = vec![
                    (
                        Icon::FilePlus,
                        "New Script",
                        palette.text_primary,
                        FileContextAction::NewFileInFolder(file_menu.target_path.clone()),
                    ),
                    (
                        Icon::FolderPlus,
                        "New Subfolder",
                        palette.text_primary,
                        FileContextAction::NewFolderInFolder(file_menu.target_path.clone()),
                    ),
                ];
                if file_menu.target_path.starts_with("scripts/")
                    && file_menu.target_path != "scripts"
                {
                    v.push((
                        Icon::Pencil,
                        "Rename Folder",
                        palette.text_primary,
                        FileContextAction::RenameFolder(file_menu.target_path.clone()),
                    ));
                    v.push((
                        Icon::Trash2,
                        "Delete Folder",
                        colors::ERROR_RED,
                        FileContextAction::DeleteFolder(file_menu.target_path.clone()),
                    ));
                }
                v
            } else {
                let is_hks = project.documents.contains_key(&file_menu.target_path);
                let mut v = vec![(
                    Icon::FileCode,
                    "Open",
                    palette.text_primary,
                    FileContextAction::OpenFile(file_menu.target_path.clone()),
                )];
                if is_hks {
                    v.push((
                        Icon::Workflow,
                        "Open in Story Tab",
                        palette.text_primary,
                        FileContextAction::OpenInStory(file_menu.target_path.clone()),
                    ));
                    v.push((
                        Icon::Pencil,
                        "Rename",
                        palette.text_primary,
                        FileContextAction::RenameFile(file_menu.target_path.clone()),
                    ));
                    v.push((
                        Icon::Trash2,
                        "Delete",
                        colors::ERROR_RED,
                        FileContextAction::DeleteFile(file_menu.target_path.clone()),
                    ));
                }
                v
            };

            let est_w = 188.0;
            let est_h = items.len() as f32 * 27.0 + 12.0;
            let rel_x =
                (file_menu.pos_logical.x - root_left).clamp(8.0, (root_w - est_w - 8.0).max(8.0));
            let rel_y =
                (file_menu.pos_logical.y - root_top).clamp(8.0, (root_h - est_h - 8.0).max(8.0));
            node.left = px(rel_x);
            node.top = px(rel_y);

            for (ic, label, col, action) in items {
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    ic,
                    label.to_string(),
                    None,
                    col,
                    palette.text_muted,
                    action,
                );
            }
        }
        ScriptContextMenuState::CodeEditor(code_menu) => {
            let has_nav = code_menu.definition.is_some() || !code_menu.references.is_empty();
            let row_count = usize::from(code_menu.definition.is_some())
                + usize::from(!code_menu.references.is_empty())
                + if code_menu.read_only { 2 } else { 5 };
            let sep_count = usize::from(has_nav) + usize::from(!code_menu.read_only);
            let est_w = 248.0;
            let est_h = 12.0 + row_count as f32 * 27.0 + sep_count as f32 * 7.0;

            node.min_width = px(224.0);
            node.max_width = px(320.0);
            let rel_x =
                (code_menu.pos_logical.x - root_left).clamp(8.0, (root_w - est_w - 8.0).max(8.0));
            let rel_y =
                (code_menu.pos_logical.y - root_top).clamp(8.0, (root_h - est_h - 8.0).max(8.0));
            node.left = px(rel_x);
            node.top = px(rel_y);

            if let Some(def) = code_menu.definition {
                let badge = format!(
                    "{}  F12",
                    format_compact_location(&code_menu.active_file, &def)
                );
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::ArrowRight,
                    "Go to Definition".to_string(),
                    Some(badge),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::JumpToLocation(def),
                );
            }

            // Single clean IDE-style `Go to References` action opening the References Popup.
            if !code_menu.references.is_empty() {
                let shortcut = if cfg!(target_os = "macos") {
                    "⇧F12"
                } else {
                    "Shift+F12"
                };
                let badge = format!("({})  {shortcut}", code_menu.references.len());
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::Search,
                    "Go to References".to_string(),
                    Some(badge),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::OpenReferencesPopup {
                        symbol_name: code_menu.symbol_name,
                        references: code_menu.references,
                    },
                );
            }

            if has_nav {
                spawn_context_menu_separator(&mut commands, popup_ent, palette.panel_border);
            }

            let is_mac = cfg!(target_os = "macos");
            if !code_menu.read_only {
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::Scissors,
                    "Cut".to_string(),
                    Some(if is_mac { "⌘X" } else { "Ctrl+X" }.to_string()),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::CutSelection,
                );
            }
            spawn_context_menu_row(
                &mut commands,
                popup_ent,
                Icon::Copy,
                "Copy".to_string(),
                Some(if is_mac { "⌘C" } else { "Ctrl+C" }.to_string()),
                palette.text_primary,
                palette.text_muted,
                FileContextAction::CopySelection,
            );
            if !code_menu.read_only {
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::Clipboard,
                    "Paste".to_string(),
                    Some(if is_mac { "⌘V" } else { "Ctrl+V" }.to_string()),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::PasteClipboard,
                );
            }
            spawn_context_menu_row(
                &mut commands,
                popup_ent,
                Icon::Check,
                "Select All".to_string(),
                Some(if is_mac { "⌘A" } else { "Ctrl+A" }.to_string()),
                palette.text_primary,
                palette.text_muted,
                FileContextAction::SelectAll,
            );

            if !code_menu.read_only {
                spawn_context_menu_separator(&mut commands, popup_ent, palette.panel_border);
                let shortcut = if is_mac { "⌘⇧F" } else { "Ctrl+Shift+F" };
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::Sparkles,
                    "Format Document".to_string(),
                    Some(shortcut.to_string()),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::FormatActiveDocument,
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Floating / Modal Go to References Popup
// ---------------------------------------------------------------------------

fn on_references_backdrop_press(
    mut press: On<PointerPress>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if state.references_popup.open {
        state.references_popup.close();
        redraw.write(RequestRedraw);
        press.propagate(false);
    }
}

fn on_references_card_press(mut press: On<PointerPress>) {
    // Stop clicks inside the popup card from bubbling up to the backdrop dismiss handler.
    press.propagate(false);
}

fn on_references_close_over(
    over: On<PointerOver>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut q_bg: Query<&mut BackgroundColor, With<CodeEditorReferencesCloseBtn>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(over.event_target()) {
        bg.0 = active_palette(theme_mgr.as_deref()).row_hover;
    }
}

fn on_references_close_out(
    out: On<PointerOut>,
    mut q_bg: Query<&mut BackgroundColor, With<CodeEditorReferencesCloseBtn>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

fn on_references_close_press(
    mut press: On<PointerPress>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button == PointerButton::Primary {
        state.references_popup.close();
        redraw.write(RequestRedraw);
        press.propagate(false);
    }
}

fn on_reference_row_over(
    over: On<PointerOver>,
    theme_mgr: Option<Res<ThemeManager>>,
    state: Res<ScriptEditorState>,
    mut q_row: Query<(&CodeEditorReferenceRow, &mut BackgroundColor)>,
) {
    if let Ok((row, mut bg)) = q_row.get_mut(over.event_target()) {
        let palette = active_palette(theme_mgr.as_deref());
        bg.0 = if row.0 == state.references_popup.selected {
            palette.row_selected_bg
        } else {
            palette.row_hover
        };
    }
}

fn on_reference_row_out(
    out: On<PointerOut>,
    theme_mgr: Option<Res<ThemeManager>>,
    state: Res<ScriptEditorState>,
    mut q_row: Query<(&CodeEditorReferenceRow, &mut BackgroundColor)>,
) {
    if let Ok((row, mut bg)) = q_row.get_mut(out.event_target()) {
        let palette = active_palette(theme_mgr.as_deref());
        bg.0 = if row.0 == state.references_popup.selected {
            palette.row_selected_bg
        } else {
            Color::NONE
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn on_reference_row_press(
    mut press: On<PointerPress>,
    q_row: Query<&CodeEditorReferenceRow>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut focus: ResMut<InputFocus>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(row) = q_row.get(press.event_target()) else {
        return;
    };
    if let Some(loc) = state.references_popup.references.get(row.0).cloned() {
        jump_to_navigation_location(&mut state, &mut project, &loc);
        if let Ok(surface) = q_surface.single() {
            focus.set(surface, FocusCause::Pressed);
        }
        redraw.write(RequestRedraw);
    }
    press.propagate(false);
}

/// Splits a trimmed preview line into `(before, matched, after)` around `symbol_name` so the
/// References Popup can highlight the matched symbol token inside the code preview.
fn split_preview_match<'a>(preview: &'a str, symbol_name: &str) -> (&'a str, &'a str, &'a str) {
    let needle = symbol_name.trim();
    if needle.is_empty() {
        return (preview, "", "");
    }
    let candidate = if preview.contains(needle) {
        needle
    } else if let Some(stripped) = needle.strip_prefix('@')
        && !stripped.is_empty()
        && preview.contains(stripped)
    {
        stripped
    } else if let Some(leaf) = needle.rsplit('.').next()
        && !leaf.is_empty()
        && preview.contains(leaf)
    {
        leaf
    } else {
        return (preview, "", "");
    };

    // Prefer an identifier-boundary match when possible.
    let mut best_idx = None;
    let mut search_from = 0usize;
    while let Some(rel) = preview[search_from..].find(candidate) {
        let idx = search_from + rel;
        let end = idx + candidate.len();
        let left_ok = idx == 0
            || preview[..idx]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let right_ok = end == preview.len()
            || preview[end..]
                .chars()
                .next()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if left_ok && right_ok {
            best_idx = Some(idx);
            break;
        }
        if best_idx.is_none() {
            best_idx = Some(idx);
        }
        search_from = end;
    }

    match best_idx {
        Some(idx) => (
            &preview[..idx],
            &preview[idx..idx + candidate.len()],
            &preview[idx + candidate.len()..],
        ),
        None => (preview, "", ""),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_references_popup_input(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<CodeEditorReferencesScrollArea>,
    >,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut focus: ResMut<InputFocus>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.references_popup.open {
        wheel.read().for_each(drop);
        return;
    }

    // Prevent any keystroke handled while the modal is open (including `Enter`/`Escape` that
    // close it and refocus `CodeEditorSurface`) from leaking into the code editor on this frame.
    state.references_popup_consumed_input = true;

    if keys.just_pressed(KeyCode::Escape) {
        state.references_popup.close();
        if let Ok(surface) = q_surface.single() {
            focus.set(surface, FocusCause::Navigated);
        }
        redraw.write(RequestRedraw);
        return;
    }
    if keys.just_pressed(KeyCode::ArrowDown) {
        state.references_popup.select_next();
        redraw.write(RequestRedraw);
        return;
    }
    if keys.just_pressed(KeyCode::ArrowUp) {
        state.references_popup.select_prev();
        redraw.write(RequestRedraw);
        return;
    }
    if keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter) {
        if let Some(loc) = state.references_popup.selected_location().cloned() {
            jump_to_navigation_location(&mut state, &mut project, &loc);
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Navigated);
            }
            redraw.write(RequestRedraw);
        }
        return;
    }

    let events: Vec<MouseWheel> = wheel.read().copied().collect();
    if events.is_empty() {
        return;
    }
    let Ok((scroll_ent, computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|hits| {
        hits.keys()
            .any(|&e| e == scroll_ent || parents.iter_ancestors(e).any(|a| a == scroll_ent))
    });
    if !hovered {
        return;
    }
    let mut dy = 0.0f32;
    for ev in events {
        dy += match ev.unit {
            MouseScrollUnit::Line => ev.y * 34.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    let inv = computed.inverse_scale_factor();
    let max_y = ((computed.content_size().y - computed.size().y) * inv).max(0.0);
    let next_y = (scroll_pos.y - dy).clamp(0.0, max_y);
    if (next_y - scroll_pos.y).abs() > 0.01 {
        scroll_pos.y = next_y;
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn rebuild_code_references_popup(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    asset_server: Res<AssetServer>,
    mut state: ResMut<ScriptEditorState>,
    mut q_backdrop: Query<
        (&mut Node, &mut BackgroundColor),
        (
            With<CodeEditorReferencesBackdrop>,
            Without<CodeEditorReferencesPopup>,
            Without<CodeEditorReferencesHeader>,
        ),
    >,
    mut q_card: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (
            With<CodeEditorReferencesPopup>,
            Without<CodeEditorReferencesBackdrop>,
            Without<CodeEditorReferencesHeader>,
        ),
    >,
    mut q_header: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (
            With<CodeEditorReferencesHeader>,
            Without<CodeEditorReferencesBackdrop>,
            Without<CodeEditorReferencesPopup>,
        ),
    >,
    mut q_title: Query<(&mut Text, &mut TextColor), With<CodeEditorReferencesTitle>>,
    mut q_scroll: Query<&mut ScrollPosition, With<CodeEditorReferencesScrollArea>>,
    q_list: Query<Entity, With<CodeEditorReferencesList>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.references_popup.dirty {
        return;
    }
    state.references_popup.dirty = false;

    let Ok((mut backdrop_node, mut backdrop_bg)) = q_backdrop.single_mut() else {
        return;
    };
    let Ok(list_ent) = q_list.single() else {
        return;
    };
    commands.entity(list_ent).despawn_children();

    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.references_popup.open {
        backdrop_node.display = Display::None;
        return;
    }

    let palette = active_palette(theme_mgr.as_deref());
    backdrop_node.display = Display::Flex;
    backdrop_bg.0 = if palette.is_dark {
        Color::srgba(0.02, 0.03, 0.05, 0.48)
    } else {
        Color::srgba(0.10, 0.14, 0.22, 0.24)
    };
    if let Ok((mut card_bg, mut card_border)) = q_card.single_mut() {
        card_bg.0 = palette.panel_bg;
        *card_border = BorderColor::all(palette.row_selected_border);
    }
    if let Ok((mut header_bg, mut header_border)) = q_header.single_mut() {
        header_bg.0 = palette.panel_header_bg;
        *header_border = BorderColor::all(palette.panel_border);
    }
    if let Ok((mut title_text, mut title_col)) = q_title.single_mut() {
        let sym = if state.references_popup.symbol_name.is_empty() {
            "symbol"
        } else {
            state.references_popup.symbol_name.as_str()
        };
        title_text.0 = format!(
            "References: {sym} ({})",
            state.references_popup.references.len()
        );
        title_col.0 = palette.text_primary;
    }
    if let Ok(mut scroll) = q_scroll.single_mut() {
        if state.references_popup.selected == 0 {
            scroll.y = 0.0;
        }
    }

    let mono_font = FontSource::from(asset_server.load::<Font>(fonts::MONO));
    let symbol_name = state.references_popup.symbol_name.clone();
    let selected_idx = state.references_popup.selected;
    let loc_col = palette.syn_module;
    let col_badge = palette.text_muted;
    let match_col = palette.syn_function;
    let preview_col = palette.text_primary;

    for (idx, r) in state.references_popup.references.iter().enumerate() {
        let is_selected = idx == selected_idx;
        let row_bg = if is_selected {
            palette.row_selected_bg
        } else {
            Color::NONE
        };
        let row_border = if is_selected {
            palette.row_selected_border
        } else {
            Color::NONE
        };
        let loc_label = format!("{}:{}", r.path, r.line);
        let col_label = format!("Col {}", r.column + 1);
        let (before, matched, after) = split_preview_match(&r.preview, &symbol_name);

        let row_ent = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::axes(px(10), px(6)),
                    row_gap: px(2),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                CodeEditorReferenceRow(idx)
                BackgroundColor({row_bg})
                BorderColor::all(row_border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_reference_row_over)
                on(on_reference_row_out)
                on(on_reference_row_press)
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(8),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({loc_label})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({loc_col})
                        Pickable::IGNORE
                        --
                        Text({col_label})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({col_badge})
                        Pickable::IGNORE
                    ]
                ]
            })
            .id();

        let preview_root = commands
            .spawn((
                Text::new(""),
                TextLayout::no_wrap(),
                TextFont {
                    font: mono_font.clone(),
                    font_size: FontSize::Px(11.0),
                    ..default()
                },
                TextColor(preview_col),
                Pickable::IGNORE,
            ))
            .id();

        if matched.is_empty() {
            let span_ent = commands
                .spawn((
                    TextSpan::new(r.preview.clone()),
                    TextFont {
                        font: mono_font.clone(),
                        font_size: FontSize::Px(11.0),
                        ..default()
                    },
                    TextColor(preview_col),
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(preview_root).add_child(span_ent);
        } else {
            for (part, col) in [
                (before, palette.text_muted),
                (matched, match_col),
                (after, palette.text_muted),
            ] {
                if part.is_empty() {
                    continue;
                }
                let span_ent = commands
                    .spawn((
                        TextSpan::new(part.to_string()),
                        TextFont {
                            font: mono_font.clone(),
                            font_size: FontSize::Px(11.0),
                            ..default()
                        },
                        TextColor(col),
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(preview_root).add_child(span_ent);
            }
        }

        commands.entity(row_ent).add_child(preview_root);
        commands.entity(list_ent).add_child(row_ent);
    }

    redraw.write(RequestRedraw);
}

// ---------------------------------------------------------------------------
// Yellow Read-Only Built-in Library Banner
// ---------------------------------------------------------------------------

#[allow(clippy::type_complexity)]
fn sync_code_editor_readonly_banner(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut state: ResMut<ScriptEditorState>,
    mut q_banner: Query<
        (&mut Node, &mut BackgroundColor, &mut BorderColor),
        With<CodeEditorReadOnlyBanner>,
    >,
    mut q_icon: Query<
        &mut TextColor,
        (
            With<CodeEditorReadOnlyBannerIcon>,
            Without<CodeEditorReadOnlyBannerText>,
        ),
    >,
    mut q_text: Query<
        (&mut Text, &mut TextColor),
        (
            With<CodeEditorReadOnlyBannerText>,
            Without<CodeEditorReadOnlyBannerIcon>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((mut node, mut bg, mut border)) = q_banner.single_mut() else {
        return;
    };

    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        node.display = Display::None;
        return;
    }

    if !state.banner_dirty {
        return;
    }
    state.banner_dirty = false;

    let Some((path, entry)) = state.active_entry() else {
        node.display = Display::None;
        return;
    };

    if !entry.read_only {
        node.display = Display::None;
        return;
    }

    let palette = active_palette(theme_mgr.as_deref());
    let (banner_bg, banner_border, banner_fg) = if palette.is_dark {
        (
            Color::srgb(0.32, 0.25, 0.06),
            Color::srgb(0.76, 0.58, 0.12),
            Color::srgb(1.0, 0.92, 0.62),
        )
    } else {
        (
            Color::srgb(0.996, 0.953, 0.780),
            Color::srgb(0.85, 0.65, 0.14),
            Color::srgb(0.42, 0.26, 0.02),
        )
    };

    node.display = Display::Flex;
    bg.0 = banner_bg;
    *border = BorderColor::all(banner_border);
    if let Ok(mut ic_col) = q_icon.single_mut() {
        ic_col.0 = banner_fg;
    }
    if let Ok((mut txt, mut txt_col)) = q_text.single_mut() {
        txt.0 = format!("Read-only built-in library ({path})");
        txt_col.0 = banner_fg;
    }
    redraw.write(RequestRedraw);
}

// ---------------------------------------------------------------------------
// Open Tabs Bar & Top Actions
// ---------------------------------------------------------------------------

fn on_code_tab_press(
    mut press: On<PointerPress>,
    q: Query<&CodeEditorTabBtn>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut focus: ResMut<InputFocus>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(tab) = q.get(press.event_target()) {
        let path = tab.file_path.clone();
        state.open_file(&project, &path, None);
        if !is_builtin_uri(&path) && project.documents.contains_key(&path) {
            project.open_script(&path);
        }
        if let Ok(surface) = q_surface.single() {
            focus.set(surface, FocusCause::Pressed);
        }
        press.propagate(false);
    }
}

fn on_code_tab_close_press(
    mut press: On<PointerPress>,
    q: Query<&CodeEditorTabCloseBtn>,
    mut state: ResMut<ScriptEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q.get(press.event_target()) {
        let path = btn.file_path.clone();
        state.close_tab(&path);
        press.propagate(false);
    }
}

fn format_active_code_buffer(state: &mut ScriptEditorState, project: &mut EditorProject) {
    let Some(path) = state.active_file.clone() else {
        return;
    };
    if state.buffers.get(&path).is_some_and(|e| e.read_only) {
        return;
    }
    state.ensure_active_lsp_synced();
    match state.service.format(&path, FormatOptions::default()) {
        Ok(formatted) => {
            let mut changed_kind = None;
            if let Some(entry) = state.buffers.get_mut(&path)
                && entry.buffer.text() != formatted
            {
                entry.buffer.replace_all_text(&formatted, true);
                entry.dirty = true;
                changed_kind = Some(entry.kind);
            }
            if let Some(kind) = changed_kind {
                let updated = state.buffers[&path].buffer.text().to_string();
                let mod_name = (kind == DocumentKind::Hks)
                    .then(|| canonical_module_name(&path))
                    .flatten();
                let snap = state
                    .service
                    .update_for_editor(&path, kind, mod_name.as_deref(), &updated);
                let new_diags = snap.diagnostics.clone();
                let new_highlights = snap.highlights.clone();
                if let Some(entry) = state.buffers.get_mut(&path) {
                    entry.diagnostics = new_diags;
                    entry.highlights = new_highlights;
                    entry.lsp_synced = true;
                    entry.diag_revision = entry.diag_revision.wrapping_add(1);
                    if kind == DocumentKind::Hks {
                        sync_edit_to_project(project, &path, &updated);
                        entry.project_synced = true;
                        entry.synced_project_revision = project.revision;
                    }
                }
                if kind == DocumentKind::Hks {
                    state.indexed_project_revision = project.revision;
                }
                state.pending_lsp_refresh = None;
                state.completion.close();
                state.reset_caret_blink();
                state.tabs_dirty = true;
                state.tree_dirty = true;
                state.content_dirty = true;
                state.overlay_dirty = true;
                state.completion_dirty = true;
            }
        }
        Err(err) => {
            project.log_warn(format!("Format skipped ({path}): {err}"));
        }
    }
}

fn rebuild_code_editor_tabs(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut state: ResMut<ScriptEditorState>,
    q_tabs: Query<Entity, With<CodeEditorTabsRow>>,
    mut commands: Commands,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.tabs_dirty {
        return;
    }
    let Ok(row_ent) = q_tabs.single() else {
        return;
    };
    state.tabs_dirty = false;
    commands.entity(row_ent).despawn_children();
    let palette = active_palette(theme_mgr.as_deref());

    for path in state.open_tabs.clone() {
        let active = state.active_file.as_deref() == Some(path.as_str());
        let read_only = state
            .buffers
            .get(&path)
            .is_some_and(|b| b.read_only);
        let dirty = !read_only && state.buffers.get(&path).is_some_and(|b| b.dirty);
        let label = path.rsplit('/').next().unwrap_or(&path).to_string();
        let bg = if active {
            palette.tab_active_bg
        } else {
            palette.tab_inactive_bg
        };
        let border = if active {
            palette.tab_active_border
        } else {
            palette.panel_border
        };
        let text_col = if active {
            palette.text_primary
        } else {
            palette.text_muted
        };
        let lock_col = if palette.is_dark {
            Color::srgb(0.95, 0.78, 0.28)
        } else {
            Color::srgb(0.68, 0.45, 0.04)
        };
        let tab_path = path.clone();
        let close_path = path.clone();

        let tab = commands
            .spawn_scene(bsn! {
                Node {
                    height: px(22),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::horizontal(px(7)),
                    column_gap: px(5),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                    flex_shrink: 0.0,
                }
                CodeEditorTabBtn { file_path: {tab_path} }
                BackgroundColor({bg})
                BorderColor::all(border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_code_tab_press)
                Children [
                    Node {
                        display: {if read_only { Display::Flex } else { Display::None }},
                        align_items: AlignItems::Center,
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(Icon::Lock, 10.5, lock_col)}
                    ]
                    --
                    Text({label})
                    TextLayout::no_wrap()
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({text_col})
                    Pickable::IGNORE
                    --
                    Node {
                        width: px(6),
                        height: px(6),
                        border_radius: BorderRadius::all(px(3)),
                        display: {if dirty { Display::Flex } else { Display::None }},
                    }
                    BackgroundColor({colors::DIRTY_DOT})
                    Pickable::IGNORE
                    --
                    Node {
                        width: px(14),
                        height: px(14),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border_radius: BorderRadius::all(px(3)),
                    }
                    CodeEditorTabCloseBtn { file_path: {close_path} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_code_tab_close_press)
                    Children [
                        @{icons::icon(Icon::X, 10.0, palette.text_muted)}
                    ]
                ]
            })
            .id();
        commands.entity(row_ent).add_child(tab);
    }
}

// ---------------------------------------------------------------------------
// Mouse Press, Drag Selection, Double/Triple Click, Scroll & Splitter
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Exact Parley Glyph Layout Measurement & Hit-Testing
// ---------------------------------------------------------------------------

fn count_tabs(s: &str) -> usize {
    s.bytes().filter(|&b| b == b'\t').count()
}

fn active_line_preedit(entry: &OpenCodeBuffer, line_idx: usize) -> Option<(usize, &str)> {
    let pre = entry.buffer.preedit.as_deref()?;
    let (active_line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    if active_line != line_idx {
        return None;
    }
    let line_r = entry.buffer.line_range(line_idx);
    let cursor = entry.buffer.cursor;
    (cursor >= line_r.start && cursor <= line_r.end).then_some((cursor - line_r.start, pre))
}

fn expected_rendered_line_len(line_text: &str, preedit_rel: Option<(usize, &str)>) -> usize {
    line_text.len() + 3 * count_tabs(line_text) + preedit_rel.map_or(0, |(_, p)| p.len())
}

/// Maps a raw UTF-8 byte offset relative to `line_text` into the rendered byte offset
/// (where `\t` is expanded to 4 spaces and optional IME `preedit` is spliced in at `pre_off`).
fn raw_byte_to_rendered_byte(
    line_text: &str,
    raw_rel_byte: usize,
    preedit_rel: Option<(usize, &str)>,
    after_preedit: bool,
) -> usize {
    let clamped = clamp_to_char_boundary(line_text, raw_rel_byte);
    let mut rendered = clamped + 3 * count_tabs(&line_text[..clamped]);
    if let Some((pre_off, pre)) = preedit_rel {
        let pre_clamped = clamp_to_char_boundary(line_text, pre_off);
        if clamped > pre_clamped || (clamped == pre_clamped && after_preedit) {
            rendered += pre.len();
        }
    }
    rendered
}

/// Maps a rendered byte offset (after `\t` -> `"    "` expansion and optional IME preedit)
/// back to a valid UTF-8 character boundary byte offset in `line_text`.
fn rendered_byte_to_raw_byte(
    line_text: &str,
    mut rendered_byte: usize,
    preedit_rel: Option<(usize, &str)>,
) -> usize {
    if let Some((pre_off, pre)) = preedit_rel {
        let pre_clamped = clamp_to_char_boundary(line_text, pre_off);
        let pre_start = pre_clamped + 3 * count_tabs(&line_text[..pre_clamped]);
        let pre_end = pre_start + pre.len();
        if rendered_byte > pre_start {
            if rendered_byte < pre_end {
                return pre_clamped;
            }
            rendered_byte -= pre.len();
        }
    }
    let mut acc = 0usize;
    for (raw_idx, ch) in line_text.char_indices() {
        let adv = if ch == '\t' { 4 } else { ch.len_utf8() };
        if rendered_byte < acc + adv {
            if ch == '\t' {
                return if rendered_byte < acc + 2 {
                    raw_idx
                } else {
                    raw_idx + 1
                };
            }
            return raw_idx;
        }
        acc += adv;
    }
    line_text.len()
}

fn find_pooled_line_root(pool: &CodeViewportPool, line_idx: usize) -> Option<Entity> {
    pool.rows
        .binary_search_by_key(&line_idx, |r| r.line_idx)
        .ok()
        .map(|i| pool.rows[i].line_root)
}

/// Measures the exact logical X offset (relative to `line_root`'s left edge) of `rendered_byte`
/// from Bevy's shaped Parley `ComputedTextBlock`. Returns `None` if the layout is stale/unshaped.
fn measure_rendered_byte_x(
    computed: &ComputedTextBlock,
    info: &TextLayoutInfo,
    rendered_byte: usize,
    expected_rendered_len: usize,
) -> Option<f32> {
    if expected_rendered_len == 0 {
        return Some(0.0);
    }
    let scale = info.scale_factor;
    if scale <= 0.001 {
        return None;
    }
    let line = computed.buffer().lines().next()?;
    // Guard against 1-frame staleness when `populate_line_spans` queued span changes this frame.
    if line.text_range().end != expected_rendered_len {
        return None;
    }
    let mut x = line.metrics().offset;
    if rendered_byte == 0 {
        return Some(x / scale);
    }
    for run in line.runs() {
        for cluster in run.visual_clusters() {
            let r = cluster.text_range();
            let adv = cluster.advance();
            if rendered_byte <= r.start {
                return Some(x / scale);
            }
            if rendered_byte < r.end {
                let frac = (rendered_byte - r.start) as f32 / (r.end - r.start).max(1) as f32;
                return Some((x + adv * frac) / scale);
            }
            x += adv;
        }
    }
    Some(x / scale)
}

/// Measures the logical X position of `raw_rel_byte` on `line_idx`, using Bevy's exact Parley
/// shaped glyph advances when available and falling back to monospace visual-width estimation.
/// Returns `(x_logical, used_exact_parley)`.
#[allow(clippy::too_many_arguments)]
fn measure_line_byte_x(
    line_idx: usize,
    raw_rel_byte: usize,
    after_preedit: bool,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_width: f32,
) -> (f32, bool) {
    let line_r = entry.buffer.line_range(line_idx);
    let line_text = &entry.buffer.text()[line_r.clone()];
    let clamped = clamp_to_char_boundary(line_text, raw_rel_byte);
    let preedit_rel = active_line_preedit(entry, line_idx);
    let expected_len = expected_rendered_line_len(line_text, preedit_rel);
    if expected_len == 0 {
        return (0.0, true);
    }
    let rendered_byte = raw_byte_to_rendered_byte(line_text, clamped, preedit_rel, after_preedit);
    if let Some(line_root) = find_pooled_line_root(pool, line_idx)
        && let Ok((computed, info)) = q_line_layouts.get(line_root)
        && let Some(x) = measure_rendered_byte_x(computed, info, rendered_byte, expected_len)
    {
        return (x, true);
    }
    // Fallback when line is off-screen or awaiting its first TextPipeline shaping pass.
    let mut vcol = visual_width_of(&line_text[..clamped]);
    if let Some((pre_off, pre)) = preedit_rel {
        let pre_clamped = clamp_to_char_boundary(line_text, pre_off);
        if clamped > pre_clamped || (clamped == pre_clamped && after_preedit) {
            vcol += visual_width_of(pre);
        }
    }
    (vcol * cell_width, false)
}

/// Hit-tests a logical X coordinate (`doc_x`, relative to `line_root`'s left edge) against the
/// exact Parley cluster geometry of `line_idx`, returning a document byte offset.
fn hit_test_line_x(
    line_idx: usize,
    doc_x: f32,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_width: f32,
) -> usize {
    let line_r = entry.buffer.line_range(line_idx);
    let line_text = &entry.buffer.text()[line_r.clone()];
    let preedit_rel = active_line_preedit(entry, line_idx);
    let expected_len = expected_rendered_line_len(line_text, preedit_rel);
    if expected_len == 0 || doc_x <= 0.0 {
        return line_r.start;
    }

    if let Some(line_root) = find_pooled_line_root(pool, line_idx)
        && let Ok((computed, info)) = q_line_layouts.get(line_root)
        && info.scale_factor > 0.001
        && let Some(line) = computed.buffer().lines().next()
        && line.text_range().end == expected_len
    {
        let scale = info.scale_factor;
        let target_phys = doc_x * scale;
        let mut x = line.metrics().offset;
        if target_phys <= x {
            return line_r.start;
        }
        for run in line.runs() {
            for cluster in run.visual_clusters() {
                let r = cluster.text_range();
                let adv = cluster.advance();
                if target_phys < x + adv {
                    let frac = ((target_phys - x) / adv.max(0.001)).clamp(0.0, 1.0);
                    let raw_start = rendered_byte_to_raw_byte(line_text, r.start, preedit_rel);
                    let raw_end = rendered_byte_to_raw_byte(line_text, r.end, preedit_rel);
                    if raw_end <= raw_start {
                        return line_r.start + raw_start;
                    }
                    let slice = &line_text[raw_start..raw_end];
                    let char_count = slice.chars().count();
                    if char_count <= 1 {
                        let chosen = if frac < 0.5 { raw_start } else { raw_end };
                        return line_r.start + chosen;
                    }
                    // Multi-character ligature cluster: snap to the closest char boundary.
                    let target_char = (frac * char_count as f32).round() as usize;
                    let rel = slice
                        .char_indices()
                        .nth(target_char)
                        .map_or(slice.len(), |(i, _)| i);
                    return line_r.start + raw_start + rel;
                }
                x += adv;
            }
        }
        return line_r.end;
    }

    let target_vcol = (doc_x / cell_width.max(1.0)).max(0.0);
    entry.buffer.line_visual_col_to_offset(line_idx, target_vcol)
}

fn pointer_to_code_offset(
    pointer_logical: Vec2,
    viewport_computed: &ComputedNode,
    viewport_tf: &UiGlobalTransform,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_width: f32,
) -> usize {
    let inv = viewport_computed.inverse_scale_factor();
    let (_, _, center_phys) = viewport_tf.to_scale_angle_translation();
    let half_phys = viewport_computed.size() * 0.5;
    let top_left = Vec2::new(
        (center_phys.x - half_phys.x) * inv,
        (center_phys.y - half_phys.y) * inv,
    );
    let local = pointer_logical - top_left;
    let doc_x = local.x - CODE_PAD_X + entry.scroll_x;
    let doc_y = local.y - CODE_PAD_Y + entry.scroll_y;
    let line = if doc_y < 0.0 {
        0
    } else {
        ((doc_y / CODE_LINE_HEIGHT).floor() as usize)
            .min(entry.buffer.line_count().saturating_sub(1))
    };
    hit_test_line_x(line, doc_x, entry, pool, q_line_layouts, cell_width)
}

#[allow(clippy::too_many_arguments)]
fn on_code_surface_press(
    mut press: On<PointerPress>,
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut project: ResMut<EditorProject>,
    mut focus: ResMut<InputFocus>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(surface_ent) = q_surface.single() else {
        return;
    };
    let Ok((vp_computed, vp_tf)) = q_vp.single() else {
        return;
    };
    let pos = press.pointer.position;

    if press.button == PointerButton::Secondary {
        focus.set(surface_ent, FocusCause::Pressed);
        let cell_w = state.cell_width;
        if let Some(active_path) = state.active_file.clone() {
            let mut clicked_offset = None;
            {
                let state_ref = &mut *state;
                let pool = &state_ref.viewport_pool;
                if let Some(entry) = state_ref.buffers.get_mut(&active_path) {
                    let offset = pointer_to_code_offset(
                        pos,
                        vp_computed,
                        vp_tf,
                        entry,
                        pool,
                        &q_line_layouts,
                        cell_w,
                    );
                    let keep_selection = entry
                        .buffer
                        .selection_range()
                        .is_some_and(|sel| offset >= sel.start && offset <= sel.end);
                    if !keep_selection {
                        entry.buffer.set_cursor(offset, false);
                    }
                    clicked_offset = Some(offset);
                }
            }
            if let Some(offset) = clicked_offset {
                state.ensure_active_lsp_synced();
                let (is_hks, read_only) = state
                    .buffers
                    .get(&active_path)
                    .map(|b| (b.kind == DocumentKind::Hks, b.read_only))
                    .unwrap_or((false, false));
                let definition = if is_hks {
                    state.service.goto_definition(&active_path, offset)
                } else {
                    None
                };
                let references = if is_hks {
                    state.service.find_references(&active_path, offset)
                } else {
                    Vec::new()
                };
                let symbol_name = if is_hks {
                    state
                        .service
                        .symbol_name_at(&active_path, offset)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                state.context_menu = Some(ScriptContextMenuState::CodeEditor(
                    CodeContextMenuState {
                        pos_logical: pos,
                        active_file: active_path,
                        symbol_name,
                        definition,
                        references,
                        read_only,
                    },
                ));
                state.context_menu_dirty = true;
                state.completion.close();
                state.hover.clear();
                state.reset_caret_blink();
                state.overlay_dirty = true;
                state.completion_dirty = true;
                redraw.write(RequestRedraw);
            }
        }
        press.propagate(false);
        return;
    }

    if state.context_menu.is_some() {
        state.context_menu = None;
        state.context_menu_dirty = true;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    focus.set(surface_ent, FocusCause::Pressed);

    let now = time.elapsed_secs_f64();
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let cmd_click = if cfg!(target_os = "macos") {
        keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight])
    } else {
        keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])
    };

    // Proper multi-click detection: require both time <= 380ms AND distance <= 6px!
    if now - state.last_click_secs <= 0.38 && pos.distance(state.last_click_pos) <= 6.0 {
        state.click_streak = (state.click_streak + 1).min(3);
    } else {
        state.click_streak = 1;
    }
    state.last_click_secs = now;
    state.last_click_pos = pos;
    let streak = state.click_streak;
    let cell_w = state.cell_width;

    // Cmd/Ctrl + Click performs quick Go to Definition on HKS symbols/modules.
    if cmd_click && !shift && streak == 1
        && let Some(active_path) = state.active_file.clone()
        && state
            .buffers
            .get(&active_path)
            .is_some_and(|b| b.kind == DocumentKind::Hks)
    {
        let offset = {
            let state_ref = &*state;
            let entry = &state_ref.buffers[&active_path];
            pointer_to_code_offset(
                pos,
                vp_computed,
                vp_tf,
                entry,
                &state_ref.viewport_pool,
                &q_line_layouts,
                cell_w,
            )
        };
        state.ensure_active_lsp_synced();
        if let Some(loc) = state.service.goto_definition(&active_path, offset) {
            jump_to_navigation_location(&mut state, &mut project, &loc);
            redraw.write(RequestRedraw);
            press.propagate(false);
            return;
        }
    }

    let mut select_mode = MouseSelectMode::Char;
    if let Some(active_path) = state.active_file.clone() {
        let state_ref = &mut *state;
        let pool = &state_ref.viewport_pool;
        if let Some(entry) = state_ref.buffers.get_mut(&active_path) {
            let offset =
                pointer_to_code_offset(pos, vp_computed, vp_tf, entry, pool, &q_line_layouts, cell_w);
            match streak {
                1 => {
                    entry.buffer.set_cursor(offset, shift);
                    select_mode = MouseSelectMode::Char;
                }
                2 => {
                    let word = entry.buffer.word_range_at(offset);
                    entry.buffer.set_selection_range(word.start, word.end);
                    select_mode = MouseSelectMode::Word(word);
                }
                _ => {
                    let line = entry.buffer.line_range_with_newline_at(offset);
                    entry.buffer.set_selection_range(line.start, line.end);
                    select_mode = MouseSelectMode::Line(line);
                }
            }
        }
    }

    state.mouse_selecting = true;
    state.mouse_select_mode = select_mode;
    state.mouse_drag_pos = pos;
    state.completion.close();
    state.hover.clear();
    state.reset_caret_blink();
    state.overlay_dirty = true;
    state.completion_dirty = true;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_code_vscroll_press(
    mut press: On<PointerPress>,
    q_track: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorScrollbarTrack>>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.dragging_vscroll = true;
    if let Ok((track_c, track_tf)) = q_track.single() {
        let vp_h = q_vp
            .single()
            .map(|c| c.size().y * c.inverse_scale_factor())
            .unwrap_or(500.0);
        apply_vscroll_pointer(press.pointer.position.y, track_c, track_tf, vp_h, &mut state);
        redraw.write(RequestRedraw);
    }
    press.propagate(false);
}

fn apply_vscroll_pointer(
    pointer_y: f32,
    track_c: &ComputedNode,
    track_tf: &UiGlobalTransform,
    vp_h: f32,
    state: &mut ScriptEditorState,
) {
    let inv = track_c.inverse_scale_factor();
    let (_, _, center) = track_tf.to_scale_angle_translation();
    let track_h = (track_c.size().y * inv).max(1.0);
    let track_top = (center.y - track_c.size().y * 0.5) * inv;
    let frac = ((pointer_y - track_top) / track_h).clamp(0.0, 1.0);
    let mut changed = false;
    if let Some((_, entry)) = state.active_entry_mut() {
        let total_h = entry.buffer.line_count() as f32 * CODE_LINE_HEIGHT + CODE_PAD_Y * 2.0;
        let max_scroll = (total_h - vp_h).max(0.0);
        let next = frac * max_scroll;
        if (next - entry.scroll_y).abs() > 0.5 {
            entry.scroll_y = next;
            changed = true;
        }
    }
    if changed {
        state.hover.clear();
        state.content_dirty = true;
        state.overlay_dirty = true;
        state.completion_dirty = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_code_editor_mouse_drag_and_scroll(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    windows: Query<&Window, With<PrimaryWindow>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    q_track: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorScrollbarTrack>>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        state.mouse_selecting = false;
        state.mouse_select_mode = MouseSelectMode::Char;
        state.dragging_vscroll = false;
        return;
    }

    if state.dragging_vscroll {
        if !buttons.pressed(MouseButton::Left) {
            state.dragging_vscroll = false;
        } else if let Ok(win) = windows.single()
            && let Some(pos) = win.cursor_position()
            && let Ok((track_c, track_tf)) = q_track.single()
        {
            let vp_h = q_vp
                .single()
                .map(|(c, _)| c.size().y * c.inverse_scale_factor())
                .unwrap_or(500.0);
            apply_vscroll_pointer(pos.y, track_c, track_tf, vp_h, &mut state);
            redraw.write(RequestRedraw);
        }
        return;
    }

    if state.mouse_selecting {
        if !buttons.pressed(MouseButton::Left) {
            state.mouse_selecting = false;
            state.mouse_select_mode = MouseSelectMode::Char;
        } else if let Ok(win) = windows.single()
            && let Some(cursor_pos) = win.cursor_position()
            && let Ok((vp_computed, vp_tf)) = q_vp.single()
        {
            let inv = vp_computed.inverse_scale_factor();
            let (_, _, center_phys) = vp_tf.to_scale_angle_translation();
            let half_phys = vp_computed.size() * 0.5;
            let vp_top = (center_phys.y - half_phys.y) * inv;
            let vp_bottom = (center_phys.y + half_phys.y) * inv;
            let vp_left = (center_phys.x - half_phys.x) * inv;
            let vp_right = (center_phys.x + half_phys.x) * inv;
            let vp_h = (vp_bottom - vp_top).max(1.0);
            let cell_w = state.cell_width;
            let prev_drag_pos = state.mouse_drag_pos;
            let select_mode = state.mouse_select_mode.clone();
            let pointer_moved = cursor_pos.distance(prev_drag_pos) > 0.5;
            let mut scrolled = false;
            let mut selection_changed = false;

            if let Some(active_path) = state.active_file.clone() {
                let state_ref = &mut *state;
                let pool = &state_ref.viewport_pool;
                if let Some(entry) = state_ref.buffers.get_mut(&active_path) {
                    // Smooth edge auto-scroll when dragging outside the text viewport.
                    let max_scroll_y = (entry.buffer.line_count() as f32 * CODE_LINE_HEIGHT
                        + CODE_PAD_Y * 2.0
                        - vp_h)
                        .max(0.0);
                    if cursor_pos.y < vp_top {
                        let speed = ((vp_top - cursor_pos.y) * 0.25).clamp(4.0, 28.0);
                        entry.scroll_y = (entry.scroll_y - speed).clamp(0.0, max_scroll_y);
                        scrolled = true;
                    } else if cursor_pos.y > vp_bottom {
                        let speed = ((cursor_pos.y - vp_bottom) * 0.25).clamp(4.0, 28.0);
                        entry.scroll_y = (entry.scroll_y + speed).clamp(0.0, max_scroll_y);
                        scrolled = true;
                    }
                    if cursor_pos.x < vp_left {
                        let speed = ((vp_left - cursor_pos.x) * 0.25).clamp(4.0, 28.0);
                        entry.scroll_x = (entry.scroll_x - speed).max(0.0);
                        scrolled = true;
                    } else if cursor_pos.x > vp_right {
                        let speed = ((cursor_pos.x - vp_right) * 0.25).clamp(4.0, 28.0);
                        entry.scroll_x = (entry.scroll_x + speed).max(0.0);
                        scrolled = true;
                    }

                    // Only mutate selection on actual drag movement or edge auto-scroll;
                    // holding still after a double/triple click must preserve the full word/line!
                    if pointer_moved || scrolled {
                        let offset = pointer_to_code_offset(
                            cursor_pos,
                            vp_computed,
                            vp_tf,
                            entry,
                            pool,
                            &q_line_layouts,
                            cell_w,
                        );
                        selection_changed = apply_drag_selection(&mut entry.buffer, &select_mode, offset);
                    }
                }
            }
            if scrolled {
        state.hover.clear();
                state.content_dirty = true;
                redraw.write(RequestRedraw);
            }
            if selection_changed {
                state.mouse_drag_pos = cursor_pos;
                state.reset_caret_blink();
                state.overlay_dirty = true;
                redraw.write(RequestRedraw);
            }
        }
    }

    let events: Vec<MouseWheel> = wheel.read().copied().collect();
    if events.is_empty() || state.references_popup.open {
        return;
    }
    let Ok(surface_ent) = q_surface.single() else {
        return;
    };
    let hovered_code = hover_map.values().any(|hits| {
        hits.keys()
            .any(|&e| e == surface_ent || parents.iter_ancestors(e).any(|a| a == surface_ent))
    });
    if !hovered_code {
        return;
    }
    let vp_h = q_vp
        .single()
        .map(|(c, _)| c.size().y * c.inverse_scale_factor())
        .unwrap_or(500.0);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);

    let mut scrolled = false;
    if let Some((_, entry)) = state.active_entry_mut() {
        let mut dy = 0.0f32;
        let mut dx = 0.0f32;
        for ev in events {
            let (sx, sy) = match ev.unit {
                MouseScrollUnit::Line => (ev.x * 32.0, ev.y * CODE_LINE_HEIGHT * 3.0),
                MouseScrollUnit::Pixel => (ev.x, ev.y),
            };
            if shift && sx.abs() < 0.01 {
                dx += sy;
            } else {
                dx += sx;
                dy += sy;
            }
        }
        let max_scroll_y =
            (entry.buffer.line_count() as f32 * CODE_LINE_HEIGHT + CODE_PAD_Y * 2.0 - vp_h)
                .max(0.0);
        let next_y = (entry.scroll_y - dy).clamp(0.0, max_scroll_y);
        let next_x = (entry.scroll_x - dx).max(0.0);
        if (next_y - entry.scroll_y).abs() > 0.01 || (next_x - entry.scroll_x).abs() > 0.01 {
            entry.scroll_y = next_y;
            entry.scroll_x = next_x;
            scrolled = true;
        }
    }
    if scrolled {
        state.hover.clear();
        state.content_dirty = true;
        state.overlay_dirty = true;
        state.completion_dirty = true;
        redraw.write(RequestRedraw);
    }
}

fn apply_drag_selection(buffer: &mut CodeBuffer, mode: &MouseSelectMode, offset: usize) -> bool {
    match mode {
        MouseSelectMode::Char => {
            if offset != buffer.cursor {
                buffer.set_cursor(offset, true);
                true
            } else {
                false
            }
        }
        MouseSelectMode::Word(base) => {
            let cur = buffer.word_range_at(offset);
            let (anchor, cursor) = if cur.start < base.start {
                (base.end, cur.start)
            } else {
                (base.start, cur.end)
            };
            if buffer.anchor != anchor || buffer.cursor != cursor {
                buffer.set_selection_range(anchor, cursor);
                true
            } else {
                false
            }
        }
        MouseSelectMode::Line(base) => {
            let cur = buffer.line_range_with_newline_at(offset);
            let (anchor, cursor) = if cur.start < base.start {
                (base.end, cur.start)
            } else {
                (base.start, cur.end)
            };
            if buffer.anchor != anchor || buffer.cursor != cursor {
                buffer.set_selection_range(anchor, cursor);
                true
            } else {
                false
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_explorer_splitter_and_scroll(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut wheel: MessageReader<MouseWheel>,
    windows: Query<&Window, With<PrimaryWindow>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_ctx: Query<Entity, With<FileContextMenuPopup>>,
    mut q_pane: Query<&mut Node, With<FileExplorerPane>>,
    mut q_scroll: Query<(Entity, &ComputedNode, &mut ScrollPosition), With<FileExplorerScrollArea>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        state.dragging_splitter = false;
        return;
    }

    // Dismiss context menu when left-clicking anywhere outside the popup.
    if state.context_menu.is_some() && buttons.just_pressed(MouseButton::Left) {
        let over_ctx = q_ctx.single().ok().is_some_and(|ctx_ent| {
            hover_map.values().any(|hits| {
                hits.keys()
                    .any(|&e| e == ctx_ent || parents.iter_ancestors(e).any(|a| a == ctx_ent))
            })
        });
        if !over_ctx {
            state.context_menu = None;
            state.context_menu_dirty = true;
            redraw.write(RequestRedraw);
        }
    }

    if state.dragging_splitter {
        if !buttons.pressed(MouseButton::Left) {
            state.dragging_splitter = false;
        } else if let Ok(win) = windows.single()
            && let Some(pos) = win.cursor_position()
        {
            let next_w = (pos.x - 6.0).clamp(EXPLORER_MIN_WIDTH, EXPLORER_MAX_WIDTH);
            if (next_w - state.explorer_width).abs() > 0.5 {
                state.explorer_width = next_w;
                if let Ok(mut node) = q_pane.single_mut() {
                    node.width = px(next_w);
                }
                redraw.write(RequestRedraw);
            }
        }
    }

    let events: Vec<MouseWheel> = wheel.read().copied().collect();
    if events.is_empty() || state.references_popup.open {
        return;
    }
    let Ok((scroll_ent, computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|hits| {
        hits.keys()
            .any(|&e| e == scroll_ent || parents.iter_ancestors(e).any(|a| a == scroll_ent))
    });
    if !hovered {
        return;
    }
    let mut dy = 0.0f32;
    for ev in events {
        dy += match ev.unit {
            MouseScrollUnit::Line => ev.y * 34.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    let inv = computed.inverse_scale_factor();
    let max_y = ((computed.content_size().y - computed.size().y) * inv).max(0.0);
    let next_y = (scroll_pos.y - dy).clamp(0.0, max_y);
    if (next_y - scroll_pos.y).abs() > 0.01 {
        scroll_pos.y = next_y;
        redraw.write(RequestRedraw);
    }
}

// ---------------------------------------------------------------------------
// Keyboard, Clipboard, IME & LSP Autocomplete
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn handle_code_editor_keyboard_and_ime(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    focus: Res<InputFocus>,
    keys: Res<ButtonInput<KeyCode>>,
    mut keyboard_events: MessageReader<KeyboardInput>,
    mut ime_events: MessageReader<Ime>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut clipboard: ResMut<Clipboard>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let surface_ent = q_surface.single().ok();
    let editor_focused = *view_mode == AppViewMode::Workbench
        && *workspace_tab == WorkbenchWorkspaceTab::Script
        && surface_ent.is_some()
        && focus.get() == surface_ent;

    if editor_focused != state.last_focus_active {
        state.last_focus_active = editor_focused;
        state.overlay_dirty = true;
        if let Ok(mut win) = windows.single_mut()
            && editor_focused
        {
            win.ime_enabled = !state.is_active_read_only();
        }
        if !editor_focused {
            state.completion.close();
            state.completion_dirty = true;
        }
        redraw.write(RequestRedraw);
    }

    let consumed_by_refs_popup = std::mem::take(&mut state.references_popup_consumed_input);
    if !editor_focused || state.references_popup.open || consumed_by_refs_popup {
        keyboard_events.read().for_each(drop);
        ime_events.read().for_each(drop);
        return;
    }

    let read_only = state.is_active_read_only();

    // Keep OS IME enabled only on editable buffers, positioned near the live caret for CJK input.
    if let Ok(mut win) = windows.single_mut() {
        win.ime_enabled = !read_only;
        if !read_only
            && let Ok((vp_computed, vp_tf)) = q_vp.single()
            && let Some((_, entry)) = state.active_entry()
        {
            let inv = vp_computed.inverse_scale_factor();
            let (_, _, center) = vp_tf.to_scale_angle_translation();
            let half = vp_computed.size() * 0.5;
            let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
            let line_r = entry.buffer.line_range(line);
            let cursor_rel = entry.buffer.cursor.saturating_sub(line_r.start);
            let (caret_doc_x, _) = measure_line_byte_x(
                line,
                cursor_rel,
                true,
                entry,
                &state.viewport_pool,
                &q_line_layouts,
                state.cell_width,
            );
            let x = (center.x - half.x) * inv + CODE_PAD_X + caret_doc_x - entry.scroll_x;
            let y = (center.y - half.y) * inv + CODE_PAD_Y + (line as f32 + 1.0) * CODE_LINE_HEIGHT - entry.scroll_y;
            win.ime_position = Vec2::new(x.max(0.0), y.max(0.0));
        }
    }

    let mut mutated_text = false;
    let mut moved_cursor = false;
    let mut auto_trigger_completion = false;
    let mut explicit_trigger_completion = false;

    // 1. Process IME preedit / commit events (strictly blocked in read-only buffers).
    if read_only {
        ime_events.read().for_each(drop);
    } else {
        for ime in ime_events.read() {
            match ime {
                Ime::Preedit { value, .. } => {
                    if let Some((_, entry)) = state.active_entry_mut() {
                        entry.buffer.preedit = if value.is_empty() {
                            None
                        } else {
                            Some(value.clone())
                        };
                        state.content_dirty = true;
                        state.overlay_dirty = true;
                        redraw.write(RequestRedraw);
                    }
                }
                Ime::Commit { value, .. } => {
                    if let Some((_, entry)) = state.active_entry_mut() {
                        entry.buffer.preedit = None;
                        if !value.is_empty() {
                            entry.buffer.insert_text(value);
                            mutated_text = true;
                        }
                    }
                }
                Ime::Disabled { .. } | Ime::Enabled { .. } => {
                    if let Some((_, entry)) = state.active_entry_mut()
                        && entry.buffer.preedit.take().is_some()
                    {
                        state.content_dirty = true;
                        redraw.write(RequestRedraw);
                    }
                }
            }
        }
    }

    let is_composing = state
        .active_entry()
        .is_some_and(|(_, e)| e.buffer.preedit.is_some());

    let cmd = keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let is_mac = cfg!(target_os = "macos");
    let word_mod = if is_mac { alt } else { ctrl };

    // 2. Process keyboard events.
    let key_events: Vec<KeyboardInput> = keyboard_events.read().cloned().collect();
    for ev in key_events {
        if ev.state != ButtonState::Pressed || is_composing {
            continue;
        }

        // Handle active completion popup keys first.
        if state.completion.open {
            match ev.key_code {
                KeyCode::ArrowDown if !cmd && !alt => {
                    let len = state.completion.items.len();
                    if len > 0 {
                        state.completion.selected = (state.completion.selected + 1) % len;
                        state.completion_dirty = true;
                        redraw.write(RequestRedraw);
                    }
                    continue;
                }
                KeyCode::ArrowUp if !cmd && !alt => {
                    let len = state.completion.items.len();
                    if len > 0 {
                        state.completion.selected = if state.completion.selected == 0 {
                            len - 1
                        } else {
                            state.completion.selected - 1
                        };
                        state.completion_dirty = true;
                        redraw.write(RequestRedraw);
                    }
                    continue;
                }
                KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Tab if !cmd && !shift => {
                    if accept_selected_completion(&mut state, &mut project) {
                        redraw.write(RequestRedraw);
                        continue;
                    }
                }
                KeyCode::Escape => {
                    state.completion.close();
                    state.completion_dirty = true;
                    redraw.write(RequestRedraw);
                    continue;
                }
                _ => {}
            }
        }

        // Manual autocomplete trigger: Ctrl+Space (blocked in read-only buffers)
        if ctrl && ev.key_code == KeyCode::Space {
            if !read_only {
                explicit_trigger_completion = true;
            }
            continue;
        }

        // Format shortcut: Cmd/Ctrl + Shift + F (blocked in read-only buffers)
        if cmd && shift && ev.key_code == KeyCode::KeyF {
            if !read_only {
                format_active_code_buffer(&mut state, &mut project);
                redraw.write(RequestRedraw);
            }
            continue;
        }

        // Go to References shortcut: Shift + F12 (works in both editable and read-only buffers)
        if !cmd && !alt && shift && ev.key_code == KeyCode::F12 {
            if let Some(active_path) = state.active_file.clone()
                && state
                    .buffers
                    .get(&active_path)
                    .is_some_and(|b| b.kind == DocumentKind::Hks)
            {
                let cursor = state.buffers[&active_path].buffer.cursor;
                state.ensure_active_lsp_synced();
                let refs = state.service.find_references(&active_path, cursor);
                if !refs.is_empty() {
                    let sym = state
                        .service
                        .symbol_name_at(&active_path, cursor)
                        .unwrap_or_default();
                    state.references_popup.open_for(sym, active_path, refs);
                    state.completion.close();
                    state.hover.clear();
                    redraw.write(RequestRedraw);
                }
            }
            continue;
        }

        // Go to Definition shortcut: F12 (works in both editable and read-only buffers)
        if !cmd && !alt && !shift && ev.key_code == KeyCode::F12 {
            if let Some(active_path) = state.active_file.clone()
                && state
                    .buffers
                    .get(&active_path)
                    .is_some_and(|b| b.kind == DocumentKind::Hks)
            {
                let cursor = state.buffers[&active_path].buffer.cursor;
                state.ensure_active_lsp_synced();
                if let Some(loc) = state.service.goto_definition(&active_path, cursor) {
                    jump_to_navigation_location(&mut state, &mut project, &loc);
                    redraw.write(RequestRedraw);
                }
            }
            continue;
        }

        // Save shortcut: Cmd/Ctrl + S (flush debounced .hks edits & save standalone `.hson`)
        if cmd && ev.key_code == KeyCode::KeyS {
            state.flush_pending_edits(&mut project);
            if let Err(err) = state.save_dirty_hson_buffers(&mut project) {
                project.log_error(err);
                project.open_logs_drawer();
                project.bump();
                redraw.write(RequestRedraw);
            }
            continue;
        }

        // Switch workspace tabs even while editor has focus (Cmd+1..4)
        if cmd && !shift && !alt {
            match ev.key_code {
                KeyCode::Digit1
                | KeyCode::Digit2
                | KeyCode::Digit3
                | KeyCode::Digit4 => continue,
                _ => {}
            }
        }

        match ev.key_code {
            KeyCode::KeyA if cmd && !alt => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    entry.buffer.select_all();
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::KeyC if cmd && !alt => {
                if let Some((_, entry)) = state.active_entry() {
                    let text_to_copy = entry
                        .buffer
                        .selected_text()
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
                            format!("{}\n", entry.buffer.line_str(line))
                        });
                    let _ = clipboard.set_text(text_to_copy);
                }
            }
            KeyCode::KeyX if cmd && !alt => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    if let Some(sel) = entry.buffer.selected_text() {
                        let _ = clipboard.set_text(sel.to_string());
                        entry.buffer.backspace();
                        mutated_text = true;
                    } else {
                        let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
                        let line_text = format!("{}\n", entry.buffer.line_str(line));
                        let _ = clipboard.set_text(line_text);
                        entry.buffer.select_line_at(entry.buffer.cursor);
                        entry.buffer.backspace();
                        mutated_text = true;
                    }
                }
            }
            KeyCode::KeyV if cmd && !alt => {
                if !read_only {
                    let mut read = clipboard.fetch_text();
                    match read.poll_result() {
                        Some(Ok(text)) => {
                            if let Some((_, entry)) = state.active_entry_mut() {
                                entry.buffer.insert_text(&text);
                                mutated_text = true;
                            }
                        }
                        None => {
                            state.pending_paste = Some(read);
                        }
                        Some(Err(_)) => {}
                    }
                }
            }
            KeyCode::KeyZ if cmd && !alt => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    let ok = if shift {
                        entry.buffer.redo()
                    } else {
                        entry.buffer.undo()
                    };
                    if ok {
                        mutated_text = true;
                    }
                }
            }
            KeyCode::KeyY if cmd && !alt => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                    && entry.buffer.redo()
                {
                    mutated_text = true;
                }
            }
            KeyCode::Slash if cmd && !alt => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    entry.buffer.toggle_line_comment();
                    mutated_text = true;
                }
            }
            KeyCode::ArrowLeft => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    if is_mac && cmd {
                        entry.buffer.move_line_start(shift);
                    } else if word_mod {
                        entry.buffer.move_word_left(shift);
                    } else {
                        entry.buffer.move_left(shift);
                    }
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::ArrowRight => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    if is_mac && cmd {
                        entry.buffer.move_line_end(shift);
                    } else if word_mod {
                        entry.buffer.move_word_right(shift);
                    } else {
                        entry.buffer.move_right(shift);
                    }
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::ArrowUp => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    if is_mac && cmd {
                        entry.buffer.move_doc_start(shift);
                    } else {
                        entry.buffer.move_up(shift);
                    }
                    moved_cursor = true;
                }
            }
            KeyCode::ArrowDown => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    if is_mac && cmd {
                        entry.buffer.move_doc_end(shift);
                    } else {
                        entry.buffer.move_down(shift);
                    }
                    moved_cursor = true;
                }
            }
            KeyCode::Home => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    if cmd {
                        entry.buffer.move_doc_start(shift);
                    } else {
                        entry.buffer.move_line_start(shift);
                    }
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::End => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    if cmd {
                        entry.buffer.move_doc_end(shift);
                    } else {
                        entry.buffer.move_line_end(shift);
                    }
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::PageUp => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    entry.buffer.page_move(-20, shift);
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::PageDown => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    entry.buffer.page_move(20, shift);
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::Backspace => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    if word_mod {
                        entry.buffer.backspace_word();
                    } else if shift {
                        entry.buffer.backspace();
                    } else {
                        entry.buffer.smart_backspace();
                    }
                    mutated_text = true;
                }
            }
            KeyCode::Delete => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    if word_mod {
                        entry.buffer.delete_word();
                    } else {
                        entry.buffer.delete();
                    }
                    mutated_text = true;
                }
            }
            KeyCode::Enter | KeyCode::NumpadEnter if !cmd => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    entry.buffer.insert_newline_auto_indent();
                    mutated_text = true;
                    state.completion.close();
                }
            }
            KeyCode::Tab if !cmd => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    if shift {
                        entry.buffer.unindent();
                    } else {
                        entry.buffer.indent_or_tab();
                    }
                    mutated_text = true;
                    state.completion.close();
                }
            }
            KeyCode::Escape => {
                if state.context_menu.is_some() {
                    state.context_menu = None;
                    state.context_menu_dirty = true;
                    redraw.write(RequestRedraw);
                    continue;
                }
                if let Some((_, entry)) = state.active_entry_mut() {
                    if !entry.buffer.is_collapsed() {
                        let cur = entry.buffer.cursor;
                        entry.buffer.set_cursor(cur, false);
                        moved_cursor = true;
                    }
                }
                state.completion.close();
                state.hover.clear();
                state.completion_dirty = true;
            }
            _ if !cmd && !alt && !read_only => {
                let inserted = match &ev.logical_key {
                    Key::Space => Some(" ".to_string()),
                    Key::Character(c) => ev
                        .text
                        .as_deref()
                        .or(Some(c.as_str()))
                        .filter(|t| !t.is_empty() && !t.chars().all(char::is_control))
                        .map(str::to_string),
                    Key::Unidentified(_) => ev
                        .text
                        .as_deref()
                        .filter(|t| !t.is_empty() && !t.chars().all(char::is_control))
                        .map(str::to_string),
                    _ => None,
                };
                if let Some(txt) = inserted {
                    if let Some((_, entry)) = state.active_entry_mut() {
                        let mut chars = txt.chars();
                        let single_char = chars.next().filter(|_| chars.next().is_none());
                        if let Some(ch) = single_char
                            && matches!(ch, '(' | '[' | '{' | '"' | ')' | ']' | '}')
                        {
                            let cursor = entry.buffer.cursor;
                            let allow_auto_close =
                                !offset_in_comment_or_string(&entry.highlights, cursor);
                            entry
                                .buffer
                                .insert_char_with_auto_pairs(ch, allow_auto_close);
                        } else {
                            entry.buffer.insert_text(&txt);
                        }
                        mutated_text = true;
                        let in_destructure_line =
                            cursor_in_destructuring_import_line(entry.buffer.text(), entry.buffer.cursor);
                        let trigger = txt == "."
                            || txt == "@"
                            || (in_destructure_line && (txt == "," || txt == "{" || txt == " "))
                            || txt
                                .chars()
                                .last()
                                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                        if trigger {
                            auto_trigger_completion = true;
                        } else {
                            auto_trigger_completion = false;
                            explicit_trigger_completion = false;
                            state.completion.close();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if mutated_text {
        state.hover.clear();
        after_buffer_mutated(
            &mut state,
            &mut project,
            auto_trigger_completion,
            explicit_trigger_completion,
        );
        ensure_caret_in_view(&mut state, &q_vp, &q_line_layouts);
        redraw.write(RequestRedraw);
    } else if moved_cursor {
        state.reset_caret_blink();
        ensure_caret_in_view(&mut state, &q_vp, &q_line_layouts);
        state.overlay_dirty = true;
        state.completion_dirty = true;
        redraw.write(RequestRedraw);
    } else if explicit_trigger_completion {
        refresh_lsp_completions(&mut state, true);
        redraw.write(RequestRedraw);
    }
}

fn poll_pending_clipboard_paste(
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(mut read) = state.pending_paste.take() else {
        return;
    };
    match read.poll_result() {
        Some(Ok(text)) => {
            if state.is_active_read_only() {
                return;
            }
            if let Some((_, entry)) = state.active_entry_mut() {
                entry.buffer.insert_text(&text);
            }
            after_buffer_mutated(&mut state, &mut project, false, false);
            ensure_caret_in_view(&mut state, &q_vp, &q_line_layouts);
            redraw.write(RequestRedraw);
        }
        Some(Err(_)) => {}
        None => {
            state.pending_paste = Some(read);
            redraw.write(RequestRedraw);
        }
    }
}

fn after_buffer_mutated(
    state: &mut ScriptEditorState,
    project: &mut EditorProject,
    auto_trigger_completion: bool,
    explicit_trigger_completion: bool,
) {
    let Some(path) = state.active_file.clone() else {
        return;
    };
    let (kind, was_dirty, text_len) = {
        let Some(entry) = state.buffers.get_mut(&path) else {
            return;
        };
        if entry.read_only {
            return;
        }
        let was_dirty = entry.dirty;
        entry.dirty = true;
        if entry.kind == DocumentKind::Hks {
            entry.project_synced = false;
        }
        (entry.kind, was_dirty, entry.buffer.text().len())
    };

    // Two-tier fast keystroke path:
    // - Small files (<= 8 KB): parse & highlight immediately via single-pass `update_for_editor`.
    // - Large files (> 8 KB): skip full AST parse on keystroke; viewport renderer uses fast
    //   lexer-only `highlight_range` (< 0.05 ms), and full AST/diagnostics run after a short pause.
    let mut diag_counts_changed = false;
    if text_len <= LARGE_SCRIPT_FAST_PATH_BYTES {
        let text = state.buffers[&path].buffer.text().to_string();
        let mod_name = (kind == DocumentKind::Hks)
            .then(|| canonical_module_name(&path))
            .flatten();
        let snap = state
            .service
            .update_for_editor(&path, kind, mod_name.as_deref(), &text);
        let new_diags = snap.diagnostics.clone();
        let new_highlights = snap.highlights.clone();
        if let Some(entry) = state.buffers.get_mut(&path) {
            let old_counts = diag_error_warn_counts(&entry.diagnostics);
            let new_counts = diag_error_warn_counts(&new_diags);
            diag_counts_changed = old_counts != new_counts;
            entry.diagnostics = new_diags;
            entry.highlights = new_highlights;
            entry.lsp_synced = true;
            entry.diag_revision = entry.diag_revision.wrapping_add(1);
        }
        state.pending_lsp_refresh = None;
    } else {
        if let Some(entry) = state.buffers.get_mut(&path) {
            entry.lsp_synced = false;
        }
        state.pending_lsp_refresh = Some(LSP_DEBOUNCE_SECS);
    }

    // Defer syncing `.hks` edits back to `EditorProject` (which bumps `project.revision` and
    // triggers Story/Graph/Inspector observers) until typing pauses, leaving the tab, or saving.
    if kind == DocumentKind::Hks {
        state.pending_project_refresh = Some(PROJECT_SYNC_DEBOUNCE_SECS);
    } else {
        let _ = project;
    }

    state.reset_caret_blink();
    state.content_dirty = true;
    state.overlay_dirty = true;
    // Only rebuild Tab Bar / File Tree when clean->dirty flips or diagnostic counts change!
    if !was_dirty {
        state.tabs_dirty = true;
        state.tree_dirty = true;
    } else if diag_counts_changed {
        state.tree_dirty = true;
    }

    if explicit_trigger_completion {
        refresh_lsp_completions(state, true);
    } else if auto_trigger_completion || state.completion.open {
        refresh_lsp_completions(state, false);
    } else {
        state.completion_dirty = true;
    }
}

/// Fast lightweight write-back to `EditorProject::documents` without rebuilding the story graph
/// on every keystroke; debounced graph/compiler diagnostics run after typing pauses.
fn sync_edit_to_project(project: &mut EditorProject, path: &str, text: &str) -> bool {
    if let Some(doc) = project.documents.get_mut(path)
        && doc.source != text
    {
        doc.source = text.to_string();
        doc.dirty = true;
        doc.parsed = false;
        project.mark_draft_dirty();
        project.revision = project.revision.wrapping_add(1);
        project.content_revision = project.content_revision.wrapping_add(1);
        return true;
    }
    false
}

fn refresh_lsp_completions(state: &mut ScriptEditorState, allow_empty_prefix: bool) {
    if state.is_active_read_only() {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }
    let Some(path) = state.active_file.clone() else {
        state.completion.close();
        state.completion_dirty = true;
        return;
    };
    let Some((kind, cursor, text_len, prev_char, in_string_or_comment, in_destructure, lsp_synced)) =
        state.buffers.get(&path).map(|e| {
            let text = e.buffer.text();
            let c = clamp_to_char_boundary(text, e.buffer.cursor);
            let prev = text[..c].chars().next_back();
            let in_lit = if e.lsp_synced {
                cursor_in_string_or_comment(text, &e.highlights, c)
            } else {
                // Fast local range lex for string/comment detection without parsing the whole file.
                let local_tokens = highlight_range(text, c.saturating_sub(256)..c.saturating_add(64));
                cursor_in_string_or_comment(text, &local_tokens, c)
            };
            let in_destr = cursor_in_destructuring_import_line(text, c);
            (e.kind, c, text.len(), prev, in_lit, in_destr, e.lsp_synced)
        })
    else {
        state.completion.close();
        state.completion_dirty = true;
        return;
    };
    if kind != DocumentKind::Hks || cursor > text_len {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }
    if !allow_empty_prefix && in_string_or_comment {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }

    let after_trigger = matches!(prev_char, Some('.') | Some('@')) || in_destructure;
    // On very large files (> 8 KB) during rapid typing, only synchronously parse for completion
    // on explicit `Ctrl+Space`, after `.` / `@`, inside `let .{ ... } =`, or when popup is open;
    // ordinary identifier typing on huge files waits for the 160ms LSP debounce!
    if !lsp_synced {
        if allow_empty_prefix || after_trigger || state.completion.open {
            state.ensure_active_lsp_synced();
        } else {
            return;
        }
    }

    let items = state.service.complete(&path, cursor);
    if items.is_empty() {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }

    // Avoid popping up on empty whitespace unless explicitly requested or after a trigger.
    let has_typed_prefix = items
        .first()
        .is_some_and(|i| i.replacement.start < cursor);
    if !allow_empty_prefix && !has_typed_prefix && !after_trigger {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }

    state.completion.open = true;
    state.completion.selected = state
        .completion
        .selected
        .min(items.len().saturating_sub(1));
    state.completion.items = items;
    state.completion.anchor_byte = cursor;
    state.completion_dirty = true;
}

fn cursor_in_destructuring_import_line(text: &str, cursor: usize) -> bool {
    let c = clamp_to_char_boundary(text, cursor);
    let line_start = text[..c].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[c..].find('\n').map_or(text.len(), |i| c + i);
    let before = &text[line_start..c];
    let after = &text[c..line_end];
    before.contains("let .{") && !before.contains('}') && after.contains("} =")
}

fn accept_selected_completion(
    state: &mut ScriptEditorState,
    project: &mut EditorProject,
) -> bool {
    if state.is_active_read_only() || !state.completion.open || state.completion.items.is_empty() {
        state.completion.close();
        return false;
    }
    let idx = state
        .completion
        .selected
        .min(state.completion.items.len() - 1);
    let item = state.completion.items[idx].clone();
    state.completion.close();
    if let Some((_, entry)) = state.active_entry_mut() {
        let extra: Vec<(std::ops::Range<usize>, &str)> = item
            .additional_edits
            .iter()
            .map(|e| (e.span.start..e.span.end, e.new_text.as_str()))
            .collect();
        entry.buffer.apply_completion_edits(
            item.replacement.start..item.replacement.end,
            &item.insert_text,
            &extra,
        );
    }
    after_buffer_mutated(state, project, false, false);
    true
}

fn cursor_in_string_or_comment(
    text: &str,
    highlights: &[HighlightToken],
    cursor: usize,
) -> bool {
    // O(log N) binary search to the first highlight token whose `span.end >= cursor`.
    let first = highlights.partition_point(|t| t.span.end < cursor);
    for tok in &highlights[first..] {
        if tok.span.start >= cursor {
            break;
        }
        match tok.kind {
            HighlightKind::Comment => {
                if cursor <= tok.span.end {
                    return true;
                }
            }
            HighlightKind::String => {
                if cursor < tok.span.end {
                    return true;
                }
                // Unclosed string literal (still being typed) ends at cursor without closing `"`.
                if cursor == tok.span.end {
                    let slice = &text[tok.span.start..tok.span.end];
                    let closed = slice.len() >= 2 && slice.ends_with('"') && !slice.ends_with("\\\"");
                    if !closed {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn on_completion_row_press(
    mut press: On<PointerPress>,
    q: Query<&CodeEditorCompletionRow>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = q.get(press.event_target()) {
        state.completion.selected = row.0;
        accept_selected_completion(&mut state, &mut project);
        redraw.write(RequestRedraw);
        press.propagate(false);
    }
}

fn ensure_caret_in_view(
    state: &mut ScriptEditorState,
    q_vp: &Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
) {
    let Ok((vp_computed, _)) = q_vp.single() else {
        return;
    };
    let inv = vp_computed.inverse_scale_factor();
    let vp_w = (vp_computed.size().x * inv).max(120.0);
    let vp_h = (vp_computed.size().y * inv).max(80.0);
    let cell_w = state.cell_width;

    let mut scrolled = false;
    if let Some(active_path) = state.active_file.clone() {
        let pool = &state.viewport_pool;
        if let Some(entry) = state.buffers.get_mut(&active_path) {
            let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
            let line_r = entry.buffer.line_range(line);
            let cursor_rel = entry.buffer.cursor.saturating_sub(line_r.start);
            let (caret_doc_x, _) =
                measure_line_byte_x(line, cursor_rel, true, entry, pool, q_line_layouts, cell_w);
            let caret_y = CODE_PAD_Y + line as f32 * CODE_LINE_HEIGHT;
            let caret_x = CODE_PAD_X + caret_doc_x;

            let margin_y = CODE_LINE_HEIGHT * 2.0;
            if caret_y - entry.scroll_y < CODE_PAD_Y {
                entry.scroll_y = (caret_y - CODE_PAD_Y).max(0.0);
                scrolled = true;
            } else if caret_y + CODE_LINE_HEIGHT - entry.scroll_y > vp_h - margin_y {
                entry.scroll_y = (caret_y + CODE_LINE_HEIGHT - vp_h + margin_y).max(0.0);
                scrolled = true;
            }

            let margin_x = 40.0;
            if caret_x - entry.scroll_x < CODE_PAD_X {
                entry.scroll_x = (caret_x - CODE_PAD_X).max(0.0);
                scrolled = true;
            } else if caret_x - entry.scroll_x > vp_w - margin_x {
                entry.scroll_x = (caret_x - vp_w + margin_x).max(0.0);
                scrolled = true;
            }
        }
    }
    if scrolled {
        state.hover.clear();
        state.content_dirty = true;
    }
}

fn tick_caret_blink_and_debounce(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    time: Res<Time<Real>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut q_caret: Query<&mut Node, With<CodeEditorCaretNode>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        return;
    }
    let dt = time.delta_secs().min(0.1);

    // 1. Debounced full LSP AST/diagnostics refresh after rapid typing on large scripts.
    if let Some(remaining) = state.pending_lsp_refresh {
        let next = remaining - dt;
        if next <= 0.0 {
            state.ensure_active_lsp_synced();
            redraw.write(RequestRedraw);
        } else {
            state.pending_lsp_refresh = Some(next);
        }
    }

    // 2. Debounced project document flush & graph rebuild after editing pauses.
    if let Some(remaining) = state.pending_project_refresh {
        let next = remaining - dt;
        if next <= 0.0 {
            state.flush_pending_edits(&mut project);
        } else {
            state.pending_project_refresh = Some(next);
        }
    }

    if state.last_focus_active && state.active_file.is_some() {
        state.caret_blink_timer += dt;
        if state.caret_blink_timer >= 0.55 {
            state.caret_blink_timer = 0.0;
            state.caret_visible = !state.caret_visible;
            if let Ok(mut caret) = q_caret.single_mut() {
                caret.display = if state.caret_visible {
                    Display::Flex
                } else {
                    Display::None
                };
            }
            redraw.write(RequestRedraw);
        }
    }
}

// ---------------------------------------------------------------------------
// Virtualized Syntax-Highlighted Code & Gutter Renderer
// ---------------------------------------------------------------------------

fn highlight_color(kind: HighlightKind) -> Color {
    match kind {
        HighlightKind::Plain => colors::SYN_PLAIN,
        HighlightKind::Keyword => colors::SYN_KEYWORD,
        HighlightKind::Type => colors::SYN_TYPE,
        HighlightKind::Function => colors::SYN_FUNCTION,
        HighlightKind::Method => colors::SYN_METHOD,
        HighlightKind::Variable => colors::SYN_VARIABLE,
        HighlightKind::Property => colors::SYN_PROPERTY,
        HighlightKind::Module => colors::SYN_MODULE,
        HighlightKind::String => colors::SYN_STRING,
        HighlightKind::StringInterpolation => colors::SYN_INTERPOLATION,
        HighlightKind::Number => colors::SYN_NUMBER,
        HighlightKind::Duration => colors::SYN_DURATION,
        HighlightKind::Boolean => colors::SYN_BOOLEAN,
        HighlightKind::Comment => colors::SYN_COMMENT,
        HighlightKind::Operator => colors::SYN_OPERATOR,
        HighlightKind::Punctuation => colors::SYN_PUNCTUATION,
        HighlightKind::Error => colors::SYN_ERROR,
    }
}

fn visible_line_window(entry: &OpenCodeBuffer, vp_height: f32) -> (usize, usize) {
    let total = entry.buffer.line_count();
    if total == 0 {
        return (0, 0);
    }
    let first = ((entry.scroll_y - CODE_PAD_Y).max(0.0) / CODE_LINE_HEIGHT).floor() as usize;
    let first = first.saturating_sub(VISIBLE_OVERSCAN_LINES);
    let visible_count = (vp_height / CODE_LINE_HEIGHT).ceil() as usize + VISIBLE_OVERSCAN_LINES * 2 + 2;
    let end = (first + visible_count).min(total);
    (first, end)
}

fn hash_line_content(
    line_text: &str,
    segments: &[LineHighlightSegment],
    preedit_rel: Option<(usize, &str)>,
) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut hasher = foldhash::fast::FixedState::with_seed(0).build_hasher();
    line_text.hash(&mut hasher);
    segments.len().hash(&mut hasher);
    for seg in segments {
        seg.start.hash(&mut hasher);
        seg.end.hash(&mut hasher);
        (seg.kind as u8).hash(&mut hasher);
    }
    preedit_rel.hash(&mut hasher);
    hasher.finish()
}

fn populate_line_spans(
    commands: &mut Commands,
    line_root: Entity,
    line_text: &str,
    segments: &[LineHighlightSegment],
    preedit_rel: Option<(usize, &str)>,
    code_font_source: &FontSource,
) {
    // Re-insert `Text::new("")` alongside `despawn_children()` so `Changed<Text>` always fires
    // in Bevy's `measure_text_system` — even when all `TextSpan` children are removed (which
    // removes `Children` rather than marking it changed, leaving stale ghost glyphs otherwise!).
    commands
        .entity(line_root)
        .despawn_children()
        .insert(Text::new(""));

    let mut spans: Vec<(String, Color)> = Vec::with_capacity(segments.len() + 2);
    if segments.is_empty() {
        if let Some((_, pre)) = preedit_rel {
            spans.push((pre.to_string(), colors::SYN_INTERPOLATION));
        }
    } else {
        let mut inserted_preedit = false;
        for seg in segments {
            let raw = &line_text[seg.start..seg.end];
            let color = highlight_color(seg.kind);
            if let Some((pre_off, pre)) = preedit_rel
                && !inserted_preedit
                && pre_off >= seg.start
                && pre_off <= seg.end
            {
                let split = clamp_to_char_boundary(raw, pre_off - seg.start);
                if split > 0 {
                    spans.push((expand_tabs(&raw[..split]), color));
                }
                spans.push((pre.to_string(), colors::SYN_INTERPOLATION));
                if split < raw.len() {
                    spans.push((expand_tabs(&raw[split..]), color));
                }
                inserted_preedit = true;
            } else {
                spans.push((expand_tabs(raw), color));
            }
        }
        if let Some((_, pre)) = preedit_rel
            && !inserted_preedit
        {
            spans.push((pre.to_string(), colors::SYN_INTERPOLATION));
        }
    }

    for (chunk, col) in spans {
        let span_ent = commands
            .spawn((
                TextSpan::new(chunk),
                TextFont {
                    font: code_font_source.clone(),
                    font_size: FontSize::Px(CODE_FONT_SIZE),
                    ..default()
                },
                TextColor(col),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(line_root).add_child(span_ent);
    }
}

#[allow(clippy::too_many_arguments)]
fn rebuild_code_editor_viewport(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    asset_server: Res<AssetServer>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    q_gutter: Query<Entity, With<CodeEditorGutterLayer>>,
    q_content: Query<Entity, With<CodeEditorContentLayer>>,
    mut q_nodes: Query<&mut Node>,
    mut q_texts: Query<(&mut Text, &mut TextColor)>,
    mut q_bgs: Query<&mut BackgroundColor>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        return;
    }
    let Ok(gutter_ent) = q_gutter.single() else {
        return;
    };
    let Ok(content_ent) = q_content.single() else {
        return;
    };
    let vp_h = q_vp
        .single()
        .map(|c| c.size().y * c.inverse_scale_factor())
        .unwrap_or(600.0);

    let Some((active_path_ref, entry)) = state.active_entry() else {
        if state.content_dirty || !state.viewport_pool.rows.is_empty() {
            state.content_dirty = false;
            state.viewport_pool.last_active_file = None;
            for row in state.viewport_pool.rows.drain(..) {
                commands.entity(row.gutter_row).despawn();
                commands.entity(row.line_root).despawn();
            }
            if state.viewport_pool.placeholder.is_none() {
                let placeholder = commands
                    .spawn_scene(bsn! {
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(24),
                            top: px(24),
                        }
                        Pickable::IGNORE
                        Children [
                            Text("Select a script or .hson file on the left to start editing.")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(13.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(content_ent).add_child(placeholder);
                state.viewport_pool.placeholder = Some(placeholder);
            }
        }
        return;
    };

    let active_path = active_path_ref.to_string();
    let range = visible_line_window(entry, vp_h);
    let scroll_snap = (entry.scroll_x, entry.scroll_y);
    let (active_line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    let sel_line_range = selection_gutter_line_range(&entry.buffer, active_line);
    let file_switched = state.viewport_pool.last_active_file.as_deref() != Some(active_path.as_str());

    if !state.content_dirty
        && !file_switched
        && state.last_visible_range == range
        && state.last_active_line == active_line
        && state.last_selected_line_range == sel_line_range
        && (state.last_scroll_snapshot.0 - scroll_snap.0).abs() < 0.25
        && (state.last_scroll_snapshot.1 - scroll_snap.1).abs() < 0.25
    {
        return;
    }

    let scroll_changed = (state.last_scroll_snapshot.0 - scroll_snap.0).abs() >= 0.25
        || (state.last_scroll_snapshot.1 - scroll_snap.1).abs() >= 0.25;
    state.content_dirty = false;
    state.last_visible_range = range;
    state.last_scroll_snapshot = scroll_snap;
    state.last_active_line = active_line;
    state.last_selected_line_range = sel_line_range;
    state.viewport_pool.last_active_file = Some(active_path.clone());
    if scroll_changed || file_switched {
        state.overlay_dirty = true;
    }

    // Remove placeholder if present.
    if let Some(placeholder) = state.viewport_pool.placeholder.take() {
        commands.entity(placeholder).despawn();
    }

    // Cache FontSource handles once instead of calling `asset_server.load` every frame.
    let (code_font_source, mono_font_source) = {
        let pool = &mut state.viewport_pool;
        if pool.cached_code_font.is_none() {
            let mono_handle: Handle<Font> = asset_server.load(fonts::MONO);
            #[cfg(not(target_arch = "wasm32"))]
            let code_src = FontSource::List(vec![
                FontSource::Handle(mono_handle.clone()),
                FontSource::system_ui(),
            ]);
            #[cfg(target_arch = "wasm32")]
            let code_src = FontSource::Handle(mono_handle.clone());
            pool.cached_code_font = Some(code_src);
            pool.cached_mono_font = Some(FontSource::Handle(mono_handle));
        }
        (
            pool.cached_code_font.clone().unwrap(),
            pool.cached_mono_font.clone().unwrap(),
        )
    };

    let (first_line, end_line) = range;

    // Partition existing pooled rows into `kept` (still in visible window) vs `recyclable`.
    let existing = std::mem::take(&mut state.viewport_pool.rows);
    let mut kept_map: HashMap<usize, PooledCodeRow> = HashMap::with_capacity(existing.len());
    let mut recyclable: Vec<PooledCodeRow> = Vec::new();
    for row in existing {
        if !file_switched && row.line_idx >= first_line && row.line_idx < end_line {
            kept_map.insert(row.line_idx, row);
        } else {
            recyclable.push(row);
        }
    }

    let Some((_, entry)) = state.active_entry() else {
        for row in kept_map.into_values().chain(recyclable) {
            commands.entity(row.gutter_row).despawn();
            commands.entity(row.line_root).despawn();
        }
        return;
    };

    let scroll_x = entry.scroll_x;
    let scroll_y = entry.scroll_y;
    let preedit_str = entry.buffer.preedit.as_deref();
    let cursor_byte = entry.buffer.cursor;

    // Map per-line worst diagnostic severity only for visible lines.
    let mut line_diag_severity: HashMap<usize, Severity> = HashMap::new();
    for diag in &entry.diagnostics {
        let (d_line, _) = entry.buffer.offset_to_line_col(diag.span.start);
        if d_line < first_line || d_line >= end_line {
            continue;
        }
        line_diag_severity
            .entry(d_line)
            .and_modify(|s| {
                if diag.severity == Severity::Error {
                    *s = Severity::Error;
                }
            })
            .or_insert(diag.severity);
    }

    // Two-tier highlight source:
    // - When `lsp_synced`: reuse full-file tokens in O(log N + K_line).
    // - During rapid typing on large scripts (`!lsp_synced`): run lexer-only `highlight_range`
    //   strictly over the visible byte window (< 0.05 ms even on a 10,000-line script!).
    let local_range_tokens: Vec<HighlightToken>;
    let tokens: &[HighlightToken] = if entry.lsp_synced {
        &entry.highlights
    } else if first_line < end_line {
        let vis_start = entry.buffer.line_range(first_line).start;
        let vis_end = entry.buffer.line_range(end_line - 1).end;
        local_range_tokens = highlight_range(entry.buffer.text(), vis_start..vis_end);
        &local_range_tokens
    } else {
        &[]
    };

    let mut next_rows: Vec<PooledCodeRow> = Vec::with_capacity(end_line.saturating_sub(first_line));
    let left_px = CODE_PAD_X - scroll_x;

    for line_idx in first_line..end_line {
        let top_px = CODE_PAD_Y + line_idx as f32 * CODE_LINE_HEIGHT - scroll_y;
        let is_cursor_line = line_idx == active_line;
        let is_active = line_idx >= sel_line_range.0 && line_idx <= sel_line_range.1;
        let diag_sev = line_diag_severity.get(&line_idx).copied();
        let dot_color = match diag_sev {
            Some(Severity::Error) => colors::ERROR_RED,
            Some(Severity::Warning) => colors::PAUSE_AMBER,
            None => Color::NONE,
        };
        let num_color = if is_active {
            colors::TEXT_PRIMARY
        } else {
            colors::TEXT_MUTED
        };

        let line_range = entry.buffer.line_range(line_idx);
        let line_text = &entry.buffer.text()[line_range.clone()];
        let segments = slice_highlights_for_line(line_range.start, line_range.end, tokens);
        let preedit_rel = preedit_str.and_then(|p| {
            (is_cursor_line && cursor_byte >= line_range.start && cursor_byte <= line_range.end)
                .then_some((cursor_byte - line_range.start, p))
        });
        let content_hash = hash_line_content(line_text, &segments, preedit_rel);

        if let Some(mut slot) = kept_map.remove(&line_idx) {
            // Existing visible row: mutate position/colors in-place, ONLY rebuild spans if line changed!
            if (slot.top_px - top_px).abs() > 0.05 {
                if let Ok(mut g_node) = q_nodes.get_mut(slot.gutter_row) {
                    g_node.top = px(top_px);
                }
                if let Ok(mut l_node) = q_nodes.get_mut(slot.line_root) {
                    l_node.top = px(top_px + 2.0);
                }
                slot.top_px = top_px;
            }
            if (slot.left_px - left_px).abs() > 0.05 {
                if let Ok(mut l_node) = q_nodes.get_mut(slot.line_root) {
                    l_node.left = px(left_px);
                }
                slot.left_px = left_px;
            }
            if slot.is_active != is_active {
                if let Ok((_, mut col)) = q_texts.get_mut(slot.gutter_text) {
                    col.0 = num_color;
                }
                slot.is_active = is_active;
            }
            if slot.diag_severity != diag_sev {
                if let Ok(mut bg) = q_bgs.get_mut(slot.gutter_dot) {
                    bg.0 = dot_color;
                }
                slot.diag_severity = diag_sev;
            }
            if slot.content_hash != content_hash {
                populate_line_spans(
                    &mut commands,
                    slot.line_root,
                    line_text,
                    &segments,
                    preedit_rel,
                    &code_font_source,
                );
                slot.content_hash = content_hash;
            }
            next_rows.push(slot);
        } else if let Some(mut slot) = recyclable.pop() {
            // Recycle an off-screen pooled row into this newly visible line!
            if let Ok(mut g_node) = q_nodes.get_mut(slot.gutter_row) {
                g_node.top = px(top_px);
                g_node.display = Display::Flex;
            }
            if let Ok(mut l_node) = q_nodes.get_mut(slot.line_root) {
                l_node.top = px(top_px + 2.0);
                l_node.left = px(left_px);
                l_node.display = Display::Flex;
            }
            if let Ok((mut txt, mut col)) = q_texts.get_mut(slot.gutter_text) {
                let desired = format!("{}", line_idx + 1);
                if txt.0 != desired {
                    txt.0 = desired;
                }
                col.0 = num_color;
            }
            if let Ok(mut bg) = q_bgs.get_mut(slot.gutter_dot) {
                bg.0 = dot_color;
            }
            if slot.content_hash != content_hash {
                populate_line_spans(
                    &mut commands,
                    slot.line_root,
                    line_text,
                    &segments,
                    preedit_rel,
                    &code_font_source,
                );
                slot.content_hash = content_hash;
            }
            slot.line_idx = line_idx;
            slot.is_active = is_active;
            slot.diag_severity = diag_sev;
            slot.top_px = top_px;
            slot.left_px = left_px;
            next_rows.push(slot);
        } else {
            // Allocate a new pooled slot once when viewport grows.
            let gutter_dot = commands
                .spawn((
                    Node {
                        width: px(6),
                        height: px(6),
                        border_radius: BorderRadius::all(px(3)),
                        ..default()
                    },
                    BackgroundColor(dot_color),
                    Pickable::IGNORE,
                ))
                .id();
            let gutter_text = commands
                .spawn((
                    Text::new(format!("{}", line_idx + 1)),
                    TextLayout::no_wrap(),
                    TextFont {
                        font: mono_font_source.clone(),
                        font_size: FontSize::Px(11.5),
                        ..default()
                    },
                    TextColor(num_color),
                    Pickable::IGNORE,
                ))
                .id();
            let gutter_row = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        top: px(top_px),
                        width: px(CODE_GUTTER_WIDTH - 1.0),
                        height: px(CODE_LINE_HEIGHT),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::horizontal(px(6)),
                        ..default()
                    },
                    Pickable::IGNORE,
                ))
                .add_children(&[gutter_dot, gutter_text])
                .id();
            commands.entity(gutter_ent).add_child(gutter_row);

            let line_root = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(left_px),
                        top: px(top_px + 2.0),
                        height: px(CODE_LINE_HEIGHT),
                        ..default()
                    },
                    CodeEditorLineText,
                    Text::new(""),
                    TextLayout::no_wrap(),
                    TextFont {
                        font: code_font_source.clone(),
                        font_size: FontSize::Px(CODE_FONT_SIZE),
                        ..default()
                    },
                    TextColor(colors::SYN_PLAIN),
                    Pickable::IGNORE,
                ))
                .id();
            populate_line_spans(
                &mut commands,
                line_root,
                line_text,
                &segments,
                preedit_rel,
                &code_font_source,
            );
            commands.entity(content_ent).add_child(line_root);

            next_rows.push(PooledCodeRow {
                line_idx,
                gutter_row,
                gutter_dot,
                gutter_text,
                line_root,
                content_hash,
                is_active,
                diag_severity: diag_sev,
                top_px,
                left_px,
            });
        }
    }

    // Despawn any excess pooled slots when a shorter file is opened or window shrinks.
    for excess in recyclable {
        commands.entity(excess.gutter_row).despawn();
        commands.entity(excess.line_root).despawn();
    }

    state.viewport_pool.rows = next_rows;
    redraw.write(RequestRedraw);
}

fn expand_tabs(s: &str) -> String {
    if !s.contains('\t') {
        s.to_string()
    } else {
        s.replace('\t', "    ")
    }
}

// ---------------------------------------------------------------------------
// Active Line, Selection Rects, Diagnostic Underlines & Caret Positioning
// ---------------------------------------------------------------------------

fn selection_gutter_line_range(buffer: &CodeBuffer, active_line: usize) -> (usize, usize) {
    if let Some(sel) = buffer.selection_range() {
        let (s_line, _) = buffer.offset_to_line_col(sel.start);
        // If selection ends at column 0 right after a trailing newline (e.g. triple-click),
        // don't highlight the following untouched line.
        let (e_line, _) = buffer.offset_to_line_col(sel.end.saturating_sub(1).max(sel.start));
        (s_line, e_line)
    } else {
        (active_line, active_line)
    }
}

fn document_highlight_bg(kind: DocumentHighlightKind) -> Color {
    match kind {
        DocumentHighlightKind::Module => colors::CODE_HIGHLIGHT_MODULE_BG,
        DocumentHighlightKind::Function => colors::CODE_HIGHLIGHT_FN_BG,
        DocumentHighlightKind::Write => colors::CODE_HIGHLIGHT_WRITE_BG,
        DocumentHighlightKind::Read => colors::CODE_HIGHLIGHT_READ_BG,
    }
}

fn bracket_pair_highlight_spans(
    pair_match: BracketPairMatch,
) -> ([std::ops::Range<usize>; 2], usize, Color, Color) {
    match pair_match {
        // Adjacent empty pair (`()`, `[]`, `{}`): merge into a single unified box.
        BracketPairMatch::Matched { open, close } if close == open.saturating_add(1) => (
            [open..close.saturating_add(1), 0..0],
            1,
            colors::CODE_BRACKET_MATCH_BG,
            colors::CODE_BRACKET_MATCH_BORDER,
        ),
        BracketPairMatch::Matched { open, close } => (
            [open..open.saturating_add(1), close..close.saturating_add(1)],
            2,
            colors::CODE_BRACKET_MATCH_BG,
            colors::CODE_BRACKET_MATCH_BORDER,
        ),
        BracketPairMatch::Unmatched { pos } => (
            [pos..pos.saturating_add(1), 0..0],
            1,
            colors::CODE_BRACKET_MISMATCH_BG,
            colors::CODE_BRACKET_MISMATCH_BORDER,
        ),
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_code_editor_overlays(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    q_overlay: Query<Entity, With<CodeEditorOverlayLayer>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut q_active_line: Query<
        &mut Node,
        (
            With<CodeEditorActiveLineBar>,
            Without<CodeEditorCaretNode>,
            Without<CodeEditorScrollbarThumb>,
        ),
    >,
    mut q_caret: Query<
        &mut Node,
        (
            With<CodeEditorCaretNode>,
            Without<CodeEditorScrollbarThumb>,
            Without<CodeEditorActiveLineBar>,
        ),
    >,
    mut q_thumb: Query<
        &mut Node,
        (
            With<CodeEditorScrollbarThumb>,
            Without<CodeEditorCaretNode>,
            Without<CodeEditorActiveLineBar>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.overlay_dirty {
        return;
    }
    state.overlay_dirty = false;

    let Ok(overlay_ent) = q_overlay.single() else {
        return;
    };
    if state.overlay_has_children {
        commands.entity(overlay_ent).despawn_children();
        state.overlay_has_children = false;
    }

    let doc_highlights = state.active_document_highlights().to_vec();
    let bracket_pair = state.active_bracket_pair();

    let Some((_, entry)) = state.active_entry() else {
        if let Ok(mut bar) = q_active_line.single_mut() {
            bar.display = Display::None;
        }
        if let Ok(mut caret) = q_caret.single_mut() {
            caret.display = Display::None;
        }
        if let Ok(mut thumb) = q_thumb.single_mut() {
            thumb.display = Display::None;
        }
        return;
    };

    let vp_h = q_vp
        .single()
        .map(|c| c.size().y * c.inverse_scale_factor())
        .unwrap_or(600.0);
    let (first_line, end_line) = visible_line_window(entry, vp_h);
    let cell_w = state.cell_width;
    let pool = &state.viewport_pool;
    let scroll_x = entry.scroll_x;
    let scroll_y = entry.scroll_y;

    let (cursor_line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    let cursor_line_r = entry.buffer.line_range(cursor_line);
    let cursor_rel = entry.buffer.cursor.saturating_sub(cursor_line_r.start);
    let has_preedit = entry
        .buffer
        .preedit
        .as_deref()
        .is_some_and(|p| !p.is_empty());

    // 1. Active line background highlight (moved in-place, zero spawns/despawns!)
    if let Ok(mut bar) = q_active_line.single_mut() {
        if cursor_line >= first_line && cursor_line < end_line {
            let top_px = CODE_PAD_Y + cursor_line as f32 * CODE_LINE_HEIGHT - scroll_y;
            bar.top = px(top_px);
            bar.display = Display::Flex;
        } else {
            bar.display = Display::None;
        }
    }

    let mut spawned_dynamic = false;
    let selection = entry.buffer.selection_range();

    // 1b. Semantic occurrence highlights (borderless soft span background tint)
    for hl in &doc_highlights {
        let hl_range = hl.span.start..hl.span.end;
        if hl_range.start >= hl_range.end {
            continue;
        }
        // Avoid double-tinting the exact active selection; other occurrences stay highlighted.
        if selection.as_ref() == Some(&hl_range) {
            continue;
        }
        let (hl_start_line, _) = entry.buffer.offset_to_line_col(hl_range.start);
        let (hl_end_line, _) = entry
            .buffer
            .offset_to_line_col(hl_range.end.saturating_sub(1).max(hl_range.start));
        if hl_end_line < first_line || hl_start_line >= end_line {
            continue;
        }
        let bg = document_highlight_bg(hl.kind);
        let draw_start = hl_start_line.max(first_line);
        let draw_end = (hl_end_line + 1).min(end_line);
        for line in draw_start..draw_end {
            let line_r = entry.buffer.line_range(line);
            let s_byte = clamp_to_char_boundary(
                entry.buffer.text(),
                hl_range.start.max(line_r.start).min(line_r.end),
            );
            let e_byte = clamp_to_char_boundary(
                entry.buffer.text(),
                hl_range.end.max(s_byte).min(line_r.end),
            );
            if s_byte >= e_byte {
                continue;
            }
            let (x0, _) = measure_line_byte_x(
                line,
                s_byte - line_r.start,
                false,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
            );
            let (x1, _) = measure_line_byte_x(
                line,
                e_byte - line_r.start,
                false,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
            );
            let w = (x1 - x0).max(2.0);
            let left_px = CODE_PAD_X + x0 - scroll_x;
            let top_px = CODE_PAD_Y + line as f32 * CODE_LINE_HEIGHT - scroll_y;
            let hl_rect = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(left_px),
                        top: px(top_px),
                        width: px(w),
                        height: px(CODE_LINE_HEIGHT),
                        border_radius: BorderRadius::all(px(2)),
                        ..default()
                    },
                    BackgroundColor(bg),
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(overlay_ent).add_child(hl_rect);
            spawned_dynamic = true;
        }
    }

    // 1c. Matching bracket pair highlights (`()`, `[]`, `{}`)
    if let Some(pair_match) = bracket_pair {
        let (span_buf, count, bg, border) = bracket_pair_highlight_spans(pair_match);
        for range in &span_buf[..count] {
            let (b_line, _) = entry.buffer.offset_to_line_col(range.start);
            if b_line < first_line || b_line >= end_line {
                continue;
            }
            let line_r = entry.buffer.line_range(b_line);
            if range.start < line_r.start || range.end > line_r.end {
                continue;
            }
            let (x0, _) = measure_line_byte_x(
                b_line,
                range.start - line_r.start,
                false,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
            );
            let (x1, _) = measure_line_byte_x(
                b_line,
                range.end - line_r.start,
                false,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
            );
            let span_chars = range.len().max(1) as f32;
            let w = (x1 - x0).max(cell_w * span_chars).max(6.0 * span_chars);
            let left_px = CODE_PAD_X + x0 - scroll_x - 0.5;
            let top_px = CODE_PAD_Y + b_line as f32 * CODE_LINE_HEIGHT - scroll_y;
            let br_rect = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(left_px),
                        top: px(top_px),
                        width: px(w + 1.0),
                        height: px(CODE_LINE_HEIGHT),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(2)),
                        ..default()
                    },
                    BackgroundColor(bg),
                    BorderColor::all(border),
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(overlay_ent).add_child(br_rect);
            spawned_dynamic = true;
        }
    }

    // 2. Selection range rectangles across all visible lines (exact Parley coordinates)
    if let Some(sel) = selection {
        let (sel_start_line, _) = entry.buffer.offset_to_line_col(sel.start);
        let (sel_end_line, _) = entry.buffer.offset_to_line_col(sel.end);
        let draw_start = sel_start_line.max(first_line);
        let draw_end = (sel_end_line + 1).min(end_line);
        for line in draw_start..draw_end {
            let line_r = entry.buffer.line_range(line);
            let s_byte = sel.start.max(line_r.start).min(line_r.end);
            let e_byte = sel.end.max(line_r.start).min(line_r.end);
            let (x0, _) = measure_line_byte_x(
                line,
                s_byte - line_r.start,
                false,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
            );
            let (mut x1, _) = measure_line_byte_x(
                line,
                e_byte - line_r.start,
                false,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
            );
            // Show a small width on trailing newline when selection spans past line end.
            if sel.end > line_r.end {
                x1 += cell_w * 0.7;
            }
            let w = (x1 - x0).max(2.0);
            let left_px = CODE_PAD_X + x0 - scroll_x;
            let top_px = CODE_PAD_Y + line as f32 * CODE_LINE_HEIGHT - scroll_y;
            let sel_rect = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(left_px),
                        top: px(top_px),
                        width: px(w),
                        height: px(CODE_LINE_HEIGHT),
                        border_radius: BorderRadius::all(px(2)),
                        ..default()
                    },
                    BackgroundColor(colors::CODE_SELECTION_BG),
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(overlay_ent).add_child(sel_rect);
            spawned_dynamic = true;
        }
    }

    // 3. Diagnostic underlines on visible lines (exact Parley coordinates)
    for diag in &entry.diagnostics {
        let (d_line, _) = entry.buffer.offset_to_line_col(diag.span.start);
        if d_line < first_line || d_line >= end_line {
            continue;
        }
        let line_r = entry.buffer.line_range(d_line);
        let s_byte = clamp_to_char_boundary(
            entry.buffer.text(),
            diag.span.start.max(line_r.start).min(line_r.end),
        );
        let e_byte = clamp_to_char_boundary(
            entry.buffer.text(),
            diag.span.end.max(s_byte).min(line_r.end),
        );
        let (x0, _) = measure_line_byte_x(
            d_line,
            s_byte - line_r.start,
            false,
            entry,
            pool,
            &q_line_layouts,
            cell_w,
        );
        let (x1, _) = measure_line_byte_x(
            d_line,
            e_byte - line_r.start,
            false,
            entry,
            pool,
            &q_line_layouts,
            cell_w,
        );
        let w = (x1 - x0).max(cell_w);
        let left_px = CODE_PAD_X + x0 - scroll_x;
        let top_px = CODE_PAD_Y + (d_line as f32 + 1.0) * CODE_LINE_HEIGHT - 2.5 - scroll_y;
        let col = match diag.severity {
            Severity::Error => colors::ERROR_RED,
            Severity::Warning => colors::PAUSE_AMBER,
        };
        let underline = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(left_px),
                    top: px(top_px),
                    width: px(w),
                    height: px(2.0),
                    ..default()
                },
                BackgroundColor(col),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(overlay_ent).add_child(underline);
        spawned_dynamic = true;
    }

    // 4. IME Preedit underline (exact Parley span between preedit start & end)
    let (caret_doc_x, _) = measure_line_byte_x(
        cursor_line,
        cursor_rel,
        true,
        entry,
        pool,
        &q_line_layouts,
        cell_w,
    );
    if has_preedit {
        let (pre_start_x, _) = measure_line_byte_x(
            cursor_line,
            cursor_rel,
            false,
            entry,
            pool,
            &q_line_layouts,
            cell_w,
        );
        let left_px = CODE_PAD_X + pre_start_x - scroll_x;
        let top_px = CODE_PAD_Y + (cursor_line as f32 + 1.0) * CODE_LINE_HEIGHT - 2.0 - scroll_y;
        let pre_line = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(left_px),
                    top: px(top_px),
                    width: px((caret_doc_x - pre_start_x).max(2.0)),
                    height: px(1.5),
                    ..default()
                },
                BackgroundColor(colors::SYN_INTERPOLATION),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(overlay_ent).add_child(pre_line);
        spawned_dynamic = true;
    }

    // 5. Caret position (exact Parley glyph advance)
    if let Ok(mut caret) = q_caret.single_mut() {
        if state.last_focus_active && state.caret_visible {
            let caret_x = CODE_PAD_X + caret_doc_x - scroll_x;
            let caret_y = CODE_PAD_Y + cursor_line as f32 * CODE_LINE_HEIGHT + 1.0 - scroll_y;
            caret.left = px(caret_x);
            caret.top = px(caret_y);
            caret.display = if caret_y + CODE_LINE_HEIGHT >= 0.0 && caret_y <= vp_h {
                Display::Flex
            } else {
                Display::None
            };
        } else {
            caret.display = Display::None;
        }
    }

    // 6. Vertical scrollbar thumb geometry
    if let Ok(mut thumb) = q_thumb.single_mut() {
        let total_h = entry.buffer.line_count() as f32 * CODE_LINE_HEIGHT + CODE_PAD_Y * 2.0;
        let track_h = (vp_h - 4.0).max(24.0);
        if total_h > vp_h + 4.0 {
            let ratio = (vp_h / total_h).clamp(0.06, 1.0);
            let thumb_h = (track_h * ratio).max(24.0);
            let max_scroll = (total_h - vp_h).max(1.0);
            let scroll_frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
            thumb.height = px(thumb_h);
            thumb.top = px(scroll_frac * (track_h - thumb_h));
            thumb.display = Display::Flex;
        } else {
            thumb.display = Display::None;
        }
    }

    state.overlay_has_children = spawned_dynamic;
    redraw.write(RequestRedraw);
}

// ---------------------------------------------------------------------------
// LSP Autocomplete Popup Renderer
// ---------------------------------------------------------------------------

fn completion_kind_badge(kind: CompletionKind) -> (&'static str, Color) {
    match kind {
        CompletionKind::Function => ("fn", colors::SYN_FUNCTION),
        CompletionKind::Variable => ("var", colors::SYN_VARIABLE),
        CompletionKind::Type => ("typ", colors::SYN_TYPE),
        CompletionKind::Module => ("mod", colors::SYN_MODULE),
        CompletionKind::Keyword => ("kw", colors::SYN_KEYWORD),
        CompletionKind::Field => ("fld", colors::SYN_PROPERTY),
    }
}

fn rebuild_code_completion_popup(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut q_popup: Query<(Entity, &mut Node), With<CodeEditorCompletionPopup>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.completion_dirty {
        return;
    }
    state.completion_dirty = false;

    let Ok((popup_ent, mut popup_node)) = q_popup.single_mut() else {
        return;
    };
    commands.entity(popup_ent).despawn_children();

    if *workspace_tab != WorkbenchWorkspaceTab::Script
        || !state.completion.open
        || state.completion.items.is_empty()
    {
        popup_node.display = Display::None;
        return;
    }

    let Some((_, entry)) = state.active_entry() else {
        popup_node.display = Display::None;
        return;
    };

    let (vp_w, vp_h) = q_vp
        .single()
        .map(|c| {
            let inv = c.inverse_scale_factor();
            (c.size().x * inv, c.size().y * inv)
        })
        .unwrap_or((800.0, 500.0));

    let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    let line_r = entry.buffer.line_range(line);
    let cursor_rel = entry.buffer.cursor.saturating_sub(line_r.start);
    let (caret_doc_x, _) = measure_line_byte_x(
        line,
        cursor_rel,
        true,
        entry,
        &state.viewport_pool,
        &q_line_layouts,
        state.cell_width,
    );
    let caret_x = CODE_GUTTER_WIDTH + CODE_PAD_X + caret_doc_x - entry.scroll_x;
    let caret_y = CODE_PAD_Y + (line as f32 + 1.0) * CODE_LINE_HEIGHT - entry.scroll_y;
    let visible_count = state.completion.items.len().min(MAX_AUTOCOMPLETE_VISIBLE);
    let est_h = visible_count as f32 * 23.0 + 8.0;

    let left_px = caret_x.clamp(CODE_GUTTER_WIDTH + 4.0, (CODE_GUTTER_WIDTH + vp_w - 300.0).max(CODE_GUTTER_WIDTH + 4.0));
    let top_px = if caret_y + est_h > vp_h && caret_y - CODE_LINE_HEIGHT - est_h > 4.0 {
        caret_y - CODE_LINE_HEIGHT - est_h
    } else {
        caret_y.clamp(4.0, (vp_h - est_h).max(4.0))
    };

    popup_node.left = px(left_px);
    popup_node.top = px(top_px);
    popup_node.display = Display::Flex;

    let total = state.completion.items.len();
    let sel = state.completion.selected.min(total.saturating_sub(1));
    let start = if sel >= MAX_AUTOCOMPLETE_VISIBLE {
        sel + 1 - MAX_AUTOCOMPLETE_VISIBLE
    } else {
        0
    };
    let end = (start + MAX_AUTOCOMPLETE_VISIBLE).min(total);

    for idx in start..end {
        let item = &state.completion.items[idx];
        let is_selected = idx == sel;
        let (badge, badge_col) = completion_kind_badge(item.kind);
        let bg = if is_selected {
            colors::ROW_SELECTED_BG
        } else {
            Color::NONE
        };
        let label = item.label.clone();
        let detail = if item.detail.len() > 46 {
            format!("{}…", &item.detail[..clamp_to_char_boundary(&item.detail, 45)])
        } else {
            item.detail.clone()
        };
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(22),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(6)),
                    column_gap: px(8),
                    border_radius: BorderRadius::all(px(3)),
                }
                CodeEditorCompletionRow(idx)
                BackgroundColor({bg})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_completion_row_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({badge.to_string()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({badge_col})
                        Pickable::IGNORE
                        --
                        Text({label})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Text({detail})
                    TextLayout::no_wrap()
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(popup_ent).add_child(row);
    }
    redraw.write(RequestRedraw);
}

// ---------------------------------------------------------------------------
// Hover Signature & Documentation Popup
// ---------------------------------------------------------------------------

fn offset_in_comment_or_string(highlights: &[HighlightToken], offset: usize) -> bool {
    let idx = highlights.partition_point(|t| t.span.end <= offset);
    if let Some(tok) = highlights.get(idx)
        && offset > tok.span.start
        && offset < tok.span.end
        && matches!(tok.kind, HighlightKind::Comment | HighlightKind::String)
    {
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn update_code_editor_hover(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    time: Res<Time<Real>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script
        || state.completion.open
        || state.context_menu.is_some()
        || state.references_popup.open
        || state.mouse_selecting
        || state.dragging_vscroll
        || state.dragging_splitter
    {
        if state.hover.active.is_some() || state.hover.pending_key.is_some() {
            state.hover.clear();
            redraw.write(RequestRedraw);
        }
        return;
    }

    let Some(active_path) = state.active_file.clone() else {
        state.hover.clear();
        return;
    };
    let Ok(win) = windows.single() else {
        return;
    };
    let Some(cursor_pos) = win.cursor_position() else {
        if state.hover.active.is_some() || state.hover.pending_key.is_some() {
            state.hover.clear();
            redraw.write(RequestRedraw);
        }
        return;
    };
    let Ok((vp_computed, vp_tf)) = q_vp.single() else {
        return;
    };

    let inv = vp_computed.inverse_scale_factor();
    let (_, _, center_phys) = vp_tf.to_scale_angle_translation();
    let half_phys = vp_computed.size() * 0.5;
    let vp_left = (center_phys.x - half_phys.x) * inv;
    let vp_top = (center_phys.y - half_phys.y) * inv;
    let vp_right = (center_phys.x + half_phys.x) * inv;
    let vp_bottom = (center_phys.y + half_phys.y) * inv;

    if cursor_pos.x < vp_left
        || cursor_pos.x > vp_right
        || cursor_pos.y < vp_top
        || cursor_pos.y > vp_bottom
    {
        if state.hover.active.is_some() || state.hover.pending_key.is_some() {
            state.hover.clear();
            redraw.write(RequestRedraw);
        }
        return;
    }

    // Compute exact hovered byte offset (and reject blank margin past end-of-line).
    let hit = {
        let Some(entry) = state.buffers.get(&active_path) else {
            return;
        };
        if entry.kind != DocumentKind::Hks {
            None
        } else {
            let local = cursor_pos - Vec2::new(vp_left, vp_top);
            let doc_x = local.x - CODE_PAD_X + entry.scroll_x;
            let doc_y = local.y - CODE_PAD_Y + entry.scroll_y;
            if doc_x < -2.0 || doc_y < 0.0 {
                None
            } else {
                let line = (doc_y / CODE_LINE_HEIGHT).floor() as usize;
                if line >= entry.buffer.line_count() {
                    None
                } else {
                    let line_r = entry.buffer.line_range(line);
                    let line_len = line_r.end.saturating_sub(line_r.start);
                    let (line_end_x, _) = measure_line_byte_x(
                        line,
                        line_len,
                        true,
                        entry,
                        &state.viewport_pool,
                        &q_line_layouts,
                        state.cell_width,
                    );
                    if line_len == 0 || doc_x > line_end_x + 6.0 {
                        None
                    } else {
                        let offset = pointer_to_code_offset(
                            cursor_pos,
                            vp_computed,
                            vp_tf,
                            entry,
                            &state.viewport_pool,
                            &q_line_layouts,
                            state.cell_width,
                        );
                        let word = entry.buffer.word_range_at(offset);
                        Some((entry.buffer.revision(), offset, word))
                    }
                }
            }
        }
    };

    let Some((rev, offset, word_range)) = hit else {
        if state.hover.active.is_some() || state.hover.pending_key.is_some() {
            state.hover.clear();
            redraw.write(RequestRedraw);
        }
        return;
    };

    // Keep current hover popup steady while pointer stays on the same resolved span.
    if let (Some(active), Some((af, ar))) = (&state.hover.active, &state.hover.active_file_rev)
        && *af == active_path
        && *ar == rev
        && offset >= active.span.start
        && offset <= active.span.end
    {
        return;
    }

    let key = (active_path.clone(), rev, word_range);
    let now_secs = time.elapsed_secs_f64();
    if state.hover.pending_key.as_ref() != Some(&key) {
        state.hover.pending_key = Some(key);
        state.hover.started_at_secs = now_secs;
        state.hover.queried = false;
        if state.hover.active.is_some() {
            state.hover.active = None;
            state.hover.active_file_rev = None;
            state.hover.dirty = true;
        }
        // Keep the reactive event loop waking during the short 280ms hover dwell.
        redraw.write(RequestRedraw);
        return;
    }

    if state.hover.queried {
        return;
    }

    if now_secs - state.hover.started_at_secs < CODE_HOVER_DWELL_SECS {
        redraw.write(RequestRedraw);
        return;
    }

    state.hover.queried = true;

    // Trigger LSP hover query (reusing cached SyntaxTree; zero re-parse when already synced).
    state.ensure_active_lsp_synced();
    let info = state.service.hover(&active_path, offset);
    if let Some(info) = info {
        let anchor_px = if let Some(entry) = state.buffers.get(&active_path) {
            let (line, _) = entry.buffer.offset_to_line_col(info.span.start);
            let line_r = entry.buffer.line_range(line);
            let start_rel = info.span.start.saturating_sub(line_r.start);
            let (tok_doc_x, _) = measure_line_byte_x(
                line,
                start_rel,
                true,
                entry,
                &state.viewport_pool,
                &q_line_layouts,
                state.cell_width,
            );
            Vec2::new(
                CODE_GUTTER_WIDTH + CODE_PAD_X + tok_doc_x - entry.scroll_x,
                CODE_PAD_Y + line as f32 * CODE_LINE_HEIGHT - entry.scroll_y,
            )
        } else {
            Vec2::new(CODE_GUTTER_WIDTH + CODE_PAD_X, CODE_PAD_Y)
        };
        state.hover.active = Some(info);
        state.hover.active_file_rev = Some((active_path, rev));
        state.hover.anchor_px = anchor_px;
        state.hover.dirty = true;
        redraw.write(RequestRedraw);
    } else if state.hover.active.is_some() {
        state.hover.active = None;
        state.hover.active_file_rev = None;
        state.hover.dirty = true;
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments)]
fn rebuild_code_hover_popup(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    mut q_popup: Query<
        (Entity, &mut Node, &mut BackgroundColor, &mut BorderColor),
        With<CodeEditorHoverPopup>,
    >,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.hover.dirty {
        return;
    }
    state.hover.dirty = false;

    let Ok((popup_ent, mut popup_node, mut popup_bg, mut popup_border)) = q_popup.single_mut()
    else {
        return;
    };
    commands.entity(popup_ent).despawn_children();

    let Some(info) = (*workspace_tab == WorkbenchWorkspaceTab::Script)
        .then(|| state.hover.active.clone())
        .flatten()
    else {
        popup_node.display = Display::None;
        return;
    };

    let (bg_col, border_col, sig_col, doc_col, divider_col) = if let Some(tm) = theme_mgr.as_deref()
    {
        let p = &tm.active;
        let bg = if p.is_dark {
            Color::srgba(0.115, 0.124, 0.142, 0.98)
        } else {
            Color::srgba(0.985, 0.988, 0.995, 0.98)
        };
        (
            bg,
            p.row_selected_border,
            p.syn_function,
            p.text_primary,
            p.panel_border,
        )
    } else {
        (
            Color::srgba(0.115, 0.124, 0.142, 0.98),
            colors::ROW_SELECTED_BORDER,
            colors::SYN_FUNCTION,
            colors::TEXT_PRIMARY,
            colors::PANEL_BORDER,
        )
    };
    popup_bg.0 = bg_col;
    *popup_border = BorderColor::all(border_col);

    let (vp_w, vp_h) = q_vp
        .single()
        .map(|c| {
            let inv = c.inverse_scale_factor();
            (c.size().x * inv, c.size().y * inv)
        })
        .unwrap_or((800.0, 500.0));

    let doc_lines = info
        .documentation
        .as_deref()
        .map(|d| d.lines().map(|l| (l.len() / 56) + 1).sum::<usize>())
        .unwrap_or(0);
    let est_h = (36.0 + if doc_lines > 0 { 14.0 + doc_lines as f32 * 16.5 } else { 0.0 })
        .min(260.0);
    let est_w = 420.0f32.min(vp_w - 16.0).max(200.0);

    let anchor = state.hover.anchor_px;
    let left_px = anchor.x.clamp(
        CODE_GUTTER_WIDTH + 4.0,
        (CODE_GUTTER_WIDTH + vp_w - est_w - 8.0).max(CODE_GUTTER_WIDTH + 4.0),
    );
    // Prefer placing the hover card just above the token; flip below if near the top edge.
    let top_px = if anchor.y - est_h - 6.0 >= 6.0 {
        anchor.y - est_h - 6.0
    } else {
        (anchor.y + CODE_LINE_HEIGHT + 4.0).clamp(4.0, (vp_h - est_h).max(4.0))
    };

    popup_node.left = px(left_px);
    popup_node.top = px(top_px);
    popup_node.display = Display::Flex;

    let sig_ent = commands
        .spawn_scene(bsn! {
            Text({info.signature})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::MONO),
                font_size: FontSize::Px(11.5),
            }
            TextColor({sig_col})
            Pickable::IGNORE
        })
        .id();
    commands.entity(popup_ent).add_child(sig_ent);

    if let Some(doc) = info.documentation
        && !doc.trim().is_empty()
    {
        let div_ent = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(1),
                    flex_shrink: 0.0,
                }
                BackgroundColor({divider_col})
                Pickable::IGNORE
            })
            .id();
        let doc_ent = commands
            .spawn_scene(bsn! {
                Text({doc})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({doc_col})
                Pickable::IGNORE
            })
            .id();
        commands.entity(popup_ent).add_child(div_ent);
        commands.entity(popup_ent).add_child(doc_ent);
    }

    redraw.write(RequestRedraw);
}

// ---------------------------------------------------------------------------
// Status Bar & Diagnostic Pill Sync
// ---------------------------------------------------------------------------

#[allow(clippy::type_complexity)]
fn sync_code_editor_status_bar(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    mut state: ResMut<ScriptEditorState>,
    mut q_left: Query<
        (&mut Text, &mut TextColor),
        (
            With<CodeEditorStatusLeft>,
            Without<CodeEditorStatusRight>,
        ),
    >,
    mut q_right: Query<
        &mut Text,
        (
            With<CodeEditorStatusRight>,
            Without<CodeEditorStatusLeft>,
        ),
    >,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        return;
    }

    let next_key = match state.active_entry() {
        Some((path, entry)) => StatusBarKey {
            active_file: Some(path.to_string()),
            buffer_rev: entry.buffer.revision(),
            cursor: entry.buffer.cursor,
            anchor: entry.buffer.anchor,
            diag_rev: entry.diag_revision,
            read_only: entry.read_only,
        },
        None => StatusBarKey::default(),
    };
    if state.last_status_key == next_key {
        return;
    }
    state.last_status_key = next_key;

    let Some((path, entry)) = state.active_entry() else {
        if let Ok((mut t, mut c)) = q_left.single_mut() {
            let msg = "Select a file from the left explorer";
            if t.0 != msg {
                t.0 = msg.to_string();
                c.0 = colors::TEXT_MUTED;
            }
        }
        return;
    };

    let (line, col) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    let line_diag: Option<&Diagnostic> = entry.diagnostics.iter().find(|d| {
        let (dl, _) = entry.buffer.offset_to_line_col(d.span.start);
        dl == line
    });

    if let Ok((mut left_text, mut left_col)) = q_left.single_mut() {
        let (desired, desired_col) = if let Some(diag) = line_diag {
            let prefix = match diag.severity {
                Severity::Error => "Error",
                Severity::Warning => "Warn",
            };
            let col = match diag.severity {
                Severity::Error => colors::ERROR_RED,
                Severity::Warning => colors::PAUSE_AMBER,
            };
            (format!("{prefix}: {}", diag.message), col)
        } else {
            let lang = match entry.kind {
                DocumentKind::Hks => "HKS",
                DocumentKind::Hson => "HSON",
            };
            if entry.read_only {
                (format!("{path}   [{lang} · Read-Only]"), colors::TEXT_MUTED)
            } else {
                (format!("{path}   [{lang}]"), colors::TEXT_MUTED)
            }
        };
        if left_text.0 != desired {
            left_text.0 = desired;
        }
        if left_col.0 != desired_col {
            left_col.0 = desired_col;
        }
    }

    if let Ok(mut right_text) = q_right.single_mut() {
        let sel_info = entry
            .buffer
            .selected_text()
            .map(|s| {
                if s.len() <= 8_192 {
                    format!(" ({} selected)", s.chars().count())
                } else {
                    format!(" ({} bytes selected)", s.len())
                }
            })
            .unwrap_or_default();
        let ro_badge = if entry.read_only { "   Read-Only" } else { "" };
        let desired = format!(
            "Ln {}, Col {}{}{}   Spaces: 4   UTF-8",
            line + 1,
            col + 1,
            sel_info,
            ro_badge
        );
        if right_text.0 != desired {
            right_text.0 = desired;
        }
    }
}

fn parent_folder(rel_path: &str) -> Option<String> {
    let idx = rel_path.rfind('/')?;
    (idx > 0).then(|| rel_path[..idx].to_string())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl ScriptEditorState {
    pub(super) fn edit_file_for_test(
        &mut self,
        project: &mut EditorProject,
        path: &str,
        text: &str,
    ) {
        self.open_file(project, path, None);
        let (active, entry) = self.active_entry_mut().unwrap();
        assert_eq!(active, path);
        entry.buffer.replace_all_text(text, false);
        after_buffer_mutated(self, project, false, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn partial_hson_save_refreshes_tabs_tree_and_character_assets() {
        use std::fs;

        let id = bevy::asset::uuid::Uuid::new_v4();
        let workspace = std::env::temp_dir().join(format!("hiraku-partial-{id}"));
        fs::create_dir(&workspace).unwrap();
        let mut project = EditorProject::load_directory(&workspace);
        let mut state = ScriptEditorState::default();
        for path in ["characters/a.hson", "characters/b.hson"] {
            state.edit_file_for_test(&mut project, path, "{}");
        }
        // Block the second write regardless of the hash map's iteration order.
        let paths: Vec<_> = state.buffers.keys().cloned().collect();
        fs::create_dir_all(project.root.join(&paths[1])).unwrap();
        state.tabs_dirty = false;
        state.tree_dirty = false;
        let revision = project.assets_revision;

        let error = state.save_dirty_hson_buffers(&mut project).unwrap_err();
        assert!(error.contains(&paths[1]));
        assert!(!state.buffers[&paths[0]].dirty);
        assert!(state.buffers[&paths[1]].dirty);
        assert!(state.tabs_dirty && state.tree_dirty);
        assert_ne!(project.assets_revision, revision);
        fs::remove_dir_all(workspace).unwrap();
    }

    #[test]
    fn host_completion_catalog_includes_story_ui_and_fluent_methods() {
        let symbols = build_host_completion_symbols();
        let names: BTreeSet<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains("char"), "missing char constructor");
        assert!(names.contains("char.pose"), "missing char.pose fluent method");
        assert!(names.contains("char.at"), "missing char.at fluent method");
        assert!(names.contains("bg"), "missing bg constructor");
        assert!(names.contains("Column"), "missing UI Column");
        assert!(names.contains("story.goto"), "missing story.goto");
    }

    #[test]
    fn canonical_module_name_normalizes_hyphens_and_preserves_directory_prefix() {
        assert_eq!(
            canonical_module_name("scripts/ch01/b101-end.hks").as_deref(),
            Some("scripts.ch01.b101_end")
        );
        assert_eq!(
            canonical_module_name("ui/load-grid.hks").as_deref(),
            Some("ui.load_grid")
        );
        assert_eq!(
            canonical_module_name("startup.hks").as_deref(),
            Some("startup")
        );
        assert_eq!(canonical_module_name("project.hson"), None);
    }

    #[test]
    fn lsp_service_completes_fluent_methods_using_editor_host_catalog() {
        let mut svc = LanguageService::new();
        svc.set_host_symbols(build_host_completion_symbols());
        let src = "char(\"hero\").po";
        svc.open_or_update("scripts/entry.hks", DocumentKind::Hks, src);
        let items = svc.complete("scripts/entry.hks", src.len());
        assert!(items.iter().any(|i| i.label == "pose"));
    }

    #[test]
    fn end_to_end_edit_completion_accept_highlight_and_format_syncs_to_project() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project
            .documents
            .keys()
            .next()
            .cloned()
            .expect("demo has at least one script");

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        state.open_file(&project, &entry_path, None);

        // Replace buffer with an incomplete fluent chain, trigger LSP completion, and accept `pose`.
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.replace_all_text("fn demo() {\nchar(\"hero\").po", false);
            let end = entry.buffer.text().len();
            entry.buffer.set_cursor(end, false);
        }
        after_buffer_mutated(&mut state, &mut project, true, false);
        assert!(state.completion.open, "completion popup should open on `po`");
        let pose_idx = state
            .completion
            .items
            .iter()
            .position(|i| i.label == "pose")
            .expect("`pose` candidate present");
        state.completion.selected = pose_idx;
        assert!(accept_selected_completion(&mut state, &mut project));

        let text_after = state.active_entry().unwrap().1.buffer.text().to_string();
        assert_eq!(text_after, "fn demo() {\nchar(\"hero\").pose");
        // Flush debounced edit into EditorProject and verify synchronization.
        assert!(state.flush_pending_edits(&mut project));
        assert_eq!(project.documents[&entry_path].source, text_after);
        assert!(project.documents[&entry_path].dirty);

        // Typing inside a string literal should NOT auto-open code completion.
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.insert_text("(\"smile");
        }
        after_buffer_mutated(&mut state, &mut project, true, false);
        assert!(
            !state.completion.open,
            "typing inside a string literal should not auto-trigger code completion"
        );

        // Closing the string + paren should also keep completion closed.
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.insert_text("\")\n}");
        }
        after_buffer_mutated(&mut state, &mut project, false, false);
        assert!(!state.completion.open);
        format_active_code_buffer(&mut state, &mut project);

        let (_, entry) = state.active_entry().unwrap();
        assert!(entry.diagnostics.is_empty());
        assert!(entry.buffer.text().contains("    char(\"hero\").pose(\"smile\")"));
        assert!(entry.highlights.iter().any(|t| t.kind == HighlightKind::Keyword));
        assert!(entry.highlights.iter().any(|t| t.kind == HighlightKind::Method));
        assert!(entry.highlights.iter().any(|t| t.kind == HighlightKind::String));
    }

    #[test]
    fn large_script_typing_fast_path_defers_full_parse_and_flushes_cleanly() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();

        let mut large_src = String::with_capacity(280_000);
        for i in 0..5_000 {
            large_src.push_str(&format!(
                "char(\"hero\").pose(\"smile\").at(0.5, 1.0)\n\"Hero\": \"Line {i} text.\"\n"
            ));
        }
        project.documents.get_mut(&entry_path).unwrap().source = large_src.clone();
        project.documents.get_mut(&entry_path).unwrap().dirty = false;

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        state.open_file(&project, &entry_path, Some(2500));
        state.tabs_dirty = false;
        state.tree_dirty = false;

        let initial_project_rev = project.revision;
        let line_off = state.active_entry().unwrap().1.buffer.line_range(2499).end;
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_cursor(line_off, false);

        // Simulate 60 rapid single-character keystrokes inside a 10,000-line script.
        // Keystroke 1 flips clean->dirty; keystrokes 2..60 must NOT mark tabs/tree dirty
        // and must NOT synchronously re-parse the full AST or bump `project.revision`.
        let burst = "// fast typing on a huge script without any input lag at all";
        for (i, ch) in burst.chars().enumerate() {
            if i == 1 {
                assert!(state.tabs_dirty && state.tree_dirty);
                state.tabs_dirty = false;
                state.tree_dirty = false;
            }
            let mut tmp = [0u8; 4];
            if i == 0 {
                state.active_entry_mut().unwrap().1.buffer.insert_text("\n");
            }
            state
                .active_entry_mut()
                .unwrap()
                .1
                .buffer
                .insert_text(ch.encode_utf8(&mut tmp));
            after_buffer_mutated(&mut state, &mut project, true, false);
        }

        assert!(
            !state.tabs_dirty && !state.tree_dirty,
            "subsequent keystrokes must not rebuild tabs or file tree"
        );
        assert_eq!(
            project.revision, initial_project_rev,
            "keystrokes must not synchronously bump project.revision on every character"
        );
        let (_, entry) = state.active_entry().unwrap();
        assert!(!entry.lsp_synced, "large script defers full AST parse while typing");
        assert!(!entry.project_synced, "edits wait for debounce or flush");
        assert!(state.has_dirty_hson_buffers(), "toolbar dirty indicator still active");

        // Flush LSP + project sync (runs after 160ms/280ms pause or on Save/Play/Tab switch).
        state.ensure_active_lsp_synced();
        assert!(state.flush_pending_edits(&mut project));

        let (_, entry) = state.active_entry().unwrap();
        assert!(entry.lsp_synced);
        assert!(entry.project_synced);
        assert!(entry.diagnostics.is_empty());
        assert_eq!(project.documents[&entry_path].source, entry.buffer.text());
    }

    #[test]
    fn auto_import_and_destructuring_completion_work_end_to_end_with_single_atomic_undo() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let state_path = "scripts/shared_state.hks".to_string();

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        state.service.set_project_module_source(
            &state_path,
            canonical_module_name(&state_path).as_deref(),
            "global let hero = char(\"hero\")\nglobal var flag = false\n",
        );

        state.open_file(&project, &entry_path, None);

        // 1. Auto-import `hero` into a file with no imports yet.
        let initial = "// Header\nher";
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.replace_all_text(initial, false);
            entry.buffer.set_cursor(initial.len(), false);
        }
        after_buffer_mutated(&mut state, &mut project, true, false);
        assert!(state.completion.open);
        let hero_idx = state
            .completion
            .items
            .iter()
            .position(|i| i.label == "hero" && !i.additional_edits.is_empty())
            .expect("hero auto-import candidate present");
        state.completion.selected = hero_idx;
        assert!(accept_selected_completion(&mut state, &mut project));

        let expected_after_first = "// Header\nlet .{ hero } = @shared_state\nhero";
        let (_, entry) = state.active_entry().unwrap();
        assert_eq!(entry.buffer.text(), expected_after_first);
        assert_eq!(entry.buffer.cursor, expected_after_first.len());

        // Single undo reverts BOTH `hero` and `let .{ hero } = @shared_state\n` atomically!
        assert!(state.active_entry_mut().unwrap().1.buffer.undo());
        assert_eq!(state.active_entry().unwrap().1.buffer.text(), initial);
        assert!(state.active_entry_mut().unwrap().1.buffer.redo());
        assert_eq!(state.active_entry().unwrap().1.buffer.text(), expected_after_first);

        // 2. Auto-import `flag` from the same module merges into existing `let .{ hero, flag } = @shared_state`!
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.insert_text("\nfla");
        }
        after_buffer_mutated(&mut state, &mut project, true, false);
        let flag_idx = state
            .completion
            .items
            .iter()
            .position(|i| i.label == "flag" && !i.additional_edits.is_empty())
            .expect("flag merge auto-import candidate present");
        state.completion.selected = flag_idx;
        assert!(accept_selected_completion(&mut state, &mut project));
        assert_eq!(
            state.active_entry().unwrap().1.buffer.text(),
            "// Header\nlet .{ hero, flag } = @shared_state\nhero\nflag"
        );
    }

    #[test]
    fn word_and_line_drag_selection_and_rendered_byte_mapping_are_exact() {
        let mut buf = CodeBuffer::new("let greeting = \"你好，世界\"\nstory.goto(@ch01.scene)\n");
        let greet_mid = buf.text().find("greeting").unwrap() + 3;
        let word_base = buf.word_range_at(greet_mid);
        buf.set_selection_range(word_base.start, word_base.end);
        assert_eq!(buf.selected_text(), Some("greeting"));

        // Dragging forward in Word mode extends by whole words.
        let world_off = buf.text().find("世界").unwrap() + 3;
        assert!(apply_drag_selection(
            &mut buf,
            &MouseSelectMode::Word(word_base.clone()),
            world_off
        ));
        assert_eq!(buf.selected_text(), Some("greeting = \"你好，世界"));

        // Dragging backward in Word mode anchors at base.end and extends left by whole words.
        let let_off = 1;
        assert!(apply_drag_selection(
            &mut buf,
            &MouseSelectMode::Word(word_base),
            let_off
        ));
        assert_eq!(buf.selected_text(), Some("let greeting"));

        // Triple-click Line mode selects entire first line and drags by full lines.
        let line0 = buf.line_range_with_newline_at(greet_mid);
        buf.set_selection_range(line0.start, line0.end);
        assert_eq!(buf.selected_text(), Some("let greeting = \"你好，世界\"\n"));
        assert_eq!(selection_gutter_line_range(&buf, 1), (0, 0));
        let line1_mid = buf.text().find("scene").unwrap();
        assert!(apply_drag_selection(
            &mut buf,
            &MouseSelectMode::Line(line0),
            line1_mid
        ));
        assert_eq!(
            buf.selected_text(),
            Some("let greeting = \"你好，世界\"\nstory.goto(@ch01.scene)\n")
        );
        assert_eq!(selection_gutter_line_range(&buf, 2), (0, 1));

        // Raw <-> rendered byte round-trip with tabs, CJK, and active IME preedit.
        let line = "\t\"你好\"";
        let pre_off = line.find("好").unwrap();
        let pre = Some((pre_off, "nihao"));
        assert_eq!(expected_rendered_line_len(line, pre), line.len() + 3 + 5);
        assert_eq!(raw_byte_to_rendered_byte(line, pre_off, pre, false), 4 + 1 + 3);
        assert_eq!(raw_byte_to_rendered_byte(line, pre_off, pre, true), 4 + 1 + 3 + 5);
        assert_eq!(
            rendered_byte_to_raw_byte(line, 4 + 1 + 3 + 5, pre),
            pre_off
        );
        // Clicking after the tab's 2nd space snaps past `\t`.
        assert_eq!(rendered_byte_to_raw_byte(line, 1, None), 0);
        assert_eq!(rendered_byte_to_raw_byte(line, 3, None), 1);
    }

    #[test]
    fn active_document_highlights_tracks_modules_and_functions_with_cache() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let src = "let ch = @story.ch1\nfn fadeIn() {}\nfadeIn()\nch.start()\nstory.goto(@story.ch1)\n";
        project.documents.get_mut(&entry_path).unwrap().source = src.to_string();

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        state.open_file(&project, &entry_path, None);

        // Cursor on `@story.ch1` highlights both module path references.
        let mod_off = src.find("@story.ch1").unwrap() + 2;
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_cursor(mod_off, false);
        let mod_hls = state.active_document_highlights().to_vec();
        assert_eq!(mod_hls.len(), 2);
        assert!(mod_hls.iter().all(|h| h.kind == DocumentHighlightKind::Module));

        // Cursor on module alias `ch` highlights alias binding and usage as Module.
        let alias_off = src.find("ch.start").unwrap() + 1;
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_cursor(alias_off, false);
        let alias_hls = state.active_document_highlights().to_vec();
        assert_eq!(alias_hls.len(), 2);
        assert!(alias_hls.iter().all(|h| h.kind == DocumentHighlightKind::Module));

        // Cursor on `fadeIn` highlights both declaration (Write) and call (Function).
        let fn_off = src.find("fadeIn()").unwrap() + 2;
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_cursor(fn_off, false);
        let fn_hls = state.active_document_highlights().to_vec();
        assert_eq!(fn_hls.len(), 2);
        assert!(fn_hls.iter().any(|h| h.kind == DocumentHighlightKind::Write));
        assert!(fn_hls.iter().any(|h| h.kind == DocumentHighlightKind::Function));

        // Multi-line selection clears occurrence highlights cleanly.
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_selection_range(0, src.len());
        assert!(state.active_document_highlights().is_empty());
    }

    #[test]
    fn host_catalog_hover_automatically_extracts_docs_from_hks_stdlibs() {
        let mut svc = LanguageService::new();
        svc.set_host_symbols(build_host_completion_symbols());

        let src = "\
char(\"hero\").pose(\"smile\").at(.center)
say(\"Hero\", \"Hello!\")
let v = profile.read<Int>(\"cleared\")
let ui = screen {}
panic(\"fatal\")
";
        svc.update_for_editor("scripts/test.hks", DocumentKind::Hks, Some("scripts.test"), src);

        let check = |svc: &mut LanguageService, needle: &str, sig_part: &str, doc_part: &str| {
            let off = src.find(needle).unwrap() + 1;
            let info = svc
                .hover("scripts/test.hks", off)
                .unwrap_or_else(|| panic!("expected hover for `{needle}`"));
            assert!(
                info.signature.contains(sig_part),
                "signature `{}` did not contain `{sig_part}`",
                info.signature
            );
            assert!(
                info.documentation
                    .as_deref()
                    .is_some_and(|d| d.contains(doc_part)),
                "doc `{:?}` did not contain `{doc_part}`",
                info.documentation
            );
        };

        check(&mut svc, "char", "fn char(name: String) -> Actor", "Actor");
        check(&mut svc, "pose", "fn pose(self, value: String)", "pose or expression");
        check(&mut svc, "say", "fn say(speaker: TextTemplate", "dialogue");
        check(&mut svc, "read", "fn read<T: Deserialize>", "profile storage");
        check(&mut svc, "screen", "fn screen(content: () -> Unit)", "UI root");
        check(&mut svc, "panic", "fn panic(message: String)", "Aborts script execution");
    }

    #[test]
    fn context_menu_navigation_and_jump_work_across_project_scripts() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let helper_path = "scripts/nav_helpers.hks".to_string();
        let helper_src = "global fn showBanner(title: String) {\n    say(\"Sys\", title)\n}\n";
        let main_src = "let .{ showBanner } = @nav_helpers\nshowBanner(\"Hello\")\n@nav_helpers.showBanner(\"World\")\n";
        project.documents.get_mut(&entry_path).unwrap().source = main_src.to_string();
        let mut helper_doc = project.documents[&entry_path].clone();
        helper_doc.path = helper_path.clone();
        helper_doc.source = helper_src.to_string();
        project.documents.insert(helper_path.clone(), helper_doc);

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        for (p, d) in &project.documents {
            state.service.set_project_module_source(
                p,
                canonical_module_name(p).as_deref(),
                &d.source,
            );
        }
        state.open_file(&project, &entry_path, None);

        // 1. Go to Definition from `showBanner("Hello")` jumps into `scripts/nav_helpers.hks:1`.
        let call_off = main_src.find("showBanner(\"Hello\")").unwrap() + 2;
        let def = state
            .service
            .goto_definition(&entry_path, call_off)
            .expect("cross-file definition for showBanner");
        assert_eq!(def.path, helper_path);
        assert_eq!(def.line, 1);

        jump_to_navigation_location(&mut state, &mut project, &def);
        assert_eq!(state.active_file.as_deref(), Some(helper_path.as_str()));
        let (_, helper_buf) = state.active_entry().unwrap();
        assert_eq!(helper_buf.buffer.cursor, def.span.start);

        // 2. Find References from `global fn showBanner` in `nav_helpers.hks` finds all 3 sites in `entry_path`.
        let refs = state.service.find_references(&helper_path, def.span.start + 1);
        assert_eq!(refs.len(), 3, "expected 3 references, got {refs:?}");
        assert!(refs.iter().all(|r| r.path == entry_path));

        // 3. Jumping to a reference switches back to `entry_path` at the exact byte offset.
        jump_to_navigation_location(&mut state, &mut project, &refs[1]);
        assert_eq!(state.active_file.as_deref(), Some(entry_path.as_str()));
        let (_, main_buf) = state.active_entry().unwrap();
        assert_eq!(main_buf.buffer.cursor, refs[1].span.start);
    }

    #[test]
    fn builtin_goto_definition_opens_readonly_preview_and_blocks_all_mutations() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let src = concat!(
            "let hero = char(\"hero\")\n",
            "hero.pose(\"smile\")\n",
            "say(\"Hero\", \"Hello\")\n",
            "let seen = profile.read<Int>(\"seen\")\n",
            "let root = screen {}\n",
            "scene.hideCharacters()\n",
            "story.goto(@entry)\n",
            "bg(\"forest\")\n",
            "bgm(\"theme\")\n",
            "sfx(\"click\")\n",
            "voice(\"v01\")\n",
            "delay(1s)\n",
            "choice(\"Pick\") { option(\"A\") {} }\n",
            "par { seq {} }\n",
            "panic(\"halt\")\n",
        );
        project.documents.get_mut(&entry_path).unwrap().source = src.to_string();

        let mut state = ScriptEditorState::default();
        state.load_host_catalog();
        state.open_file(&project, &entry_path, None);

        // Every built-in virtual file exposed by the editor host catalog must parse with 0 errors.
        let uris: Vec<String> = state.service.builtin_uris().to_vec();
        assert!(uris.iter().any(|u| u == "builtin://dialogue.hks"));
        assert!(uris.iter().any(|u| u == "builtin://ui.hks"));
        assert!(uris.iter().any(|u| u == "builtin://profile.hks"));
        assert!(uris.iter().any(|u| u == "builtin://scene.hks"));
        assert!(uris.iter().any(|u| u == "builtin://audio.hks"));
        assert!(uris.iter().any(|u| u == "builtin://story.hks"));
        for uri in &uris {
            let text = state.service.builtin_source(uri).expect("builtin source");
            let diags = hiraku_lsp::analysis::analyze(text, None).diagnostics;
            let errors: Vec<_> = diags
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .collect();
            assert!(
                errors.is_empty(),
                "builtin `{uri}` should have 0 parse errors, got {errors:?}\n{text}"
            );
        }

        let assert_builtin_def = |state: &ScriptEditorState, needle: &str, token: &str, expected_uri: &str| {
            let off = src.find(needle).unwrap() + needle.find(token).unwrap() + 1;
            let loc = state
                .service
                .goto_definition(&entry_path, off)
                .unwrap_or_else(|| panic!("expected builtin definition for `{token}` in `{needle}`"));
            assert_eq!(loc.path, expected_uri, "unexpected URI for `{token}`");
            loc
        };

        let dialogue_def = assert_builtin_def(&state, "hero.pose(\"smile\")", "pose", "builtin://dialogue.hks");
        assert_builtin_def(&state, "say(\"Hero\"", "say", "builtin://dialogue.hks");
        assert_builtin_def(&state, "profile.read<Int>", "read", "builtin://profile.hks");
        assert_builtin_def(&state, "screen {}", "screen", "builtin://ui.hks");
        let scene_def = assert_builtin_def(&state, "scene.hideCharacters()", "hideCharacters", "builtin://scene.hks");
        assert_builtin_def(&state, "story.goto(@entry)", "goto", "builtin://story.hks");
        assert_builtin_def(&state, "bg(\"forest\")", "bg", "builtin://scene.hks");
        assert_builtin_def(&state, "bgm(\"theme\")", "bgm", "builtin://audio.hks");
        assert_builtin_def(&state, "sfx(\"click\")", "sfx", "builtin://audio.hks");
        assert_builtin_def(&state, "voice(\"v01\")", "voice", "builtin://audio.hks");
        assert_builtin_def(&state, "delay(1s)", "delay", "builtin://story.hks");
        assert_builtin_def(&state, "choice(\"Pick\")", "choice", "builtin://story.hks");
        assert_builtin_def(&state, "option(\"A\")", "option", "builtin://story.hks");
        assert_builtin_def(&state, "par { seq {} }", "par", "builtin://story.hks");
        assert_builtin_def(&state, "par { seq {} }", "seq", "builtin://story.hks");
        assert_builtin_def(&state, "panic(\"halt\")", "panic", "builtin://core.hks");

        // Jump into `builtin://dialogue.hks` and verify read-only invariants.
        jump_to_navigation_location(&mut state, &mut project, &dialogue_def);
        assert_eq!(state.active_file.as_deref(), Some("builtin://dialogue.hks"));
        assert!(state.is_active_read_only());
        assert!(!project.documents.contains_key("builtin://dialogue.hks"));

        let original_text = state.active_entry().unwrap().1.buffer.text().to_string();
        assert_eq!(state.active_entry().unwrap().1.buffer.cursor, dialogue_def.span.start);

        // Attempt mutations: typing, auto-pairs, backspace, format, completion, flush/save.
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.insert_text("SHOULD_NOT_INSERT");
            entry.buffer.insert_char_with_auto_pairs('(', true);
            entry.buffer.backspace();
            entry.buffer.indent_or_tab();
        }
        after_buffer_mutated(&mut state, &mut project, true, true);
        format_active_code_buffer(&mut state, &mut project);
        refresh_lsp_completions(&mut state, true);
        assert!(!state.completion.open);
        assert!(!accept_selected_completion(&mut state, &mut project));

        let (_, ro_entry) = state.active_entry().unwrap();
        assert_eq!(ro_entry.buffer.text(), original_text);
        assert!(!ro_entry.dirty);
        assert!(!state.has_dirty_hson_buffers());
        assert!(!state.flush_pending_edits(&mut project));
        assert_eq!(state.save_dirty_hson_buffers(&mut project).unwrap(), 0);

        // Read-only selection, hover, and jumping to another virtual builtin (`builtin://scene.hks`) work!
        state.active_entry_mut().unwrap().1.buffer.select_all();
        assert_eq!(
            state.active_entry().unwrap().1.buffer.selected_text(),
            Some(original_text.as_str())
        );
        let hover = state
            .service
            .hover("builtin://dialogue.hks", dialogue_def.span.start + 1);
        assert!(hover.is_some(), "hover should work inside read-only builtin tab");

        jump_to_navigation_location(&mut state, &mut project, &scene_def);
        assert_eq!(state.active_file.as_deref(), Some("builtin://scene.hks"));
        assert!(state.is_active_read_only());
        assert!(state.active_entry().unwrap().1.buffer.text().contains("hideCharacters"));
    }

    #[test]
    fn references_popup_state_navigation_preview_highlighting_and_jump_lifecycle() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let helper_path = "scripts/ref_popup_helper.hks".to_string();
        let helper_src = "global fn greet(who: String) {\n    say(\"Sys\", who)\n}\n";
        let main_src = "let .{ greet } = @ref_popup_helper\ngreet(\"Alice\")\n@ref_popup_helper.greet(\"Bob\")\n";
        project.documents.get_mut(&entry_path).unwrap().source = main_src.to_string();
        let mut helper_doc = project.documents[&entry_path].clone();
        helper_doc.path = helper_path.clone();
        helper_doc.source = helper_src.to_string();
        project.documents.insert(helper_path.clone(), helper_doc);

        let mut state = ScriptEditorState::default();
        state.load_host_catalog();
        for (p, d) in &project.documents {
            state.service.set_project_module_source(
                p,
                canonical_module_name(p).as_deref(),
                &d.source,
            );
        }
        state.open_file(&project, &helper_path, None);

        let def_off = helper_src.find("greet").unwrap() + 1;
        let sym = state.service.symbol_name_at(&helper_path, def_off).unwrap();
        assert_eq!(sym, "greet");
        let refs = state.service.find_references(&helper_path, def_off);
        assert_eq!(refs.len(), 3);

        state
            .references_popup
            .open_for(sym.clone(), helper_path.clone(), refs.clone());
        assert!(state.references_popup.open);
        assert_eq!(state.references_popup.symbol_name, "greet");
        assert_eq!(state.references_popup.selected, 0);
        assert!(state.references_popup.dirty);

        // Cycle selection forward & wrap around.
        state.references_popup.select_next();
        assert_eq!(state.references_popup.selected, 1);
        state.references_popup.select_prev();
        assert_eq!(state.references_popup.selected, 0);
        state.references_popup.select_prev();
        assert_eq!(state.references_popup.selected, 2);

        // Preview highlight splits the matched identifier cleanly.
        let chosen = state.references_popup.selected_location().unwrap().clone();
        let (before, matched, after) = split_preview_match(&chosen.preview, "greet");
        assert_eq!(matched, "greet");
        assert_eq!(format!("{before}{matched}{after}"), chosen.preview);

        // Jumping to the chosen reference closes the popup and focuses the exact target.
        jump_to_navigation_location(&mut state, &mut project, &chosen);
        assert!(!state.references_popup.open);
        assert_eq!(state.active_file.as_deref(), Some(entry_path.as_str()));
        assert_eq!(state.active_entry().unwrap().1.buffer.cursor, chosen.span.start);
    }

    #[test]
    fn references_popup_enter_does_not_leak_newline_wheel_scrolls_and_banner_survives_tab_switch() {
        let mut world = World::new();
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let helper_path = "scripts/leak_check_helper.hks".to_string();
        let helper_src = "global fn greet(who: String) {\n    say(\"Sys\", who)\n}\n";
        let main_src = "let .{ greet } = @leak_check_helper\ngreet(\"Alice\")\n";
        project.documents.get_mut(&entry_path).unwrap().source = main_src.to_string();
        let mut helper_doc = project.documents[&entry_path].clone();
        helper_doc.path = helper_path.clone();
        helper_doc.source = helper_src.to_string();
        project.documents.insert(helper_path.clone(), helper_doc);

        let mut state = ScriptEditorState::default();
        state.load_host_catalog();
        for (p, d) in &project.documents {
            state.service.set_project_module_source(
                p,
                canonical_module_name(p).as_deref(),
                &d.source,
            );
        }
        state.open_file(&project, &helper_path, None);
        let def_off = helper_src.find("greet").unwrap() + 1;
        let refs = state.service.find_references(&helper_path, def_off);
        assert_eq!(refs.len(), 2);
        state
            .references_popup
            .open_for("greet", helper_path.clone(), refs.clone());

        let surface_ent = world.spawn(CodeEditorSurface).id();
        world.spawn((
            CodeEditorTextViewport,
            ComputedNode::default(),
            UiGlobalTransform::default(),
        ));
        let mut scroll_node = ComputedNode::default();
        scroll_node.size = Vec2::new(560.0, 200.0);
        scroll_node.content_size = Vec2::new(560.0, 800.0);
        let scroll_ent = world
            .spawn((
                CodeEditorReferencesScrollArea,
                scroll_node,
                ScrollPosition::default(),
            ))
            .id();
        let banner_ent = world
            .spawn((
                CodeEditorReadOnlyBanner,
                Node {
                    display: Display::None,
                    ..default()
                },
                BackgroundColor(Color::NONE),
                BorderColor::all(Color::NONE),
            ))
            .id();
        world.spawn((CodeEditorReadOnlyBannerIcon, TextColor(Color::NONE)));
        world.spawn((
            CodeEditorReadOnlyBannerText,
            Text::new(""),
            TextColor(Color::NONE),
        ));
        world.spawn((Window::default(), PrimaryWindow));

        world.insert_resource(AppViewMode::Workbench);
        world.insert_resource(WorkbenchWorkspaceTab::Script);
        world.insert_resource(ButtonInput::<KeyCode>::default());
        world.insert_resource(InputFocus::default());
        world.insert_resource(Clipboard::default());
        world.insert_resource(project);
        world.insert_resource(state);
        world.init_resource::<Messages<MouseWheel>>();
        world.init_resource::<Messages<KeyboardInput>>();
        world.init_resource::<Messages<Ime>>();
        world.init_resource::<Messages<RequestRedraw>>();

        let mut hover_map = HoverMap::default();
        hover_map
            .entry(bevy::picking::pointer::PointerId::Mouse)
            .or_default()
            .insert(
                scroll_ent,
                bevy::picking::backend::HitData::new(scroll_ent, 0.0, None, None),
            );
        world.insert_resource(hover_map);

        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                handle_references_popup_input,
                handle_code_editor_keyboard_and_ime,
                sync_code_editor_readonly_banner,
            )
                .chain(),
        );

        // 1. Mouse wheel while References Popup is open MUST scroll `CodeEditorReferencesScrollArea`.
        world
            .resource_mut::<Messages<MouseWheel>>()
            .write(MouseWheel {
                unit: MouseScrollUnit::Pixel,
                x: 0.0,
                y: -60.0,
                window: Entity::PLACEHOLDER,
                phase: bevy::input::touch::TouchPhase::Moved,
            });
        schedule.run(&mut world);
        let scroll_y = world.get::<ScrollPosition>(scroll_ent).unwrap().y;
        assert!(
            scroll_y > 50.0,
            "expected mouse wheel to scroll References Popup, got scroll_y={scroll_y}"
        );

        // 2. Pressing `Enter` in References Popup jumps to target WITHOUT leaking a newline into
        //    `handle_code_editor_keyboard_and_ime` on the same frame!
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Enter);
        world
            .resource_mut::<Messages<KeyboardInput>>()
            .write(KeyboardInput {
                key_code: KeyCode::Enter,
                logical_key: Key::Enter,
                state: ButtonState::Pressed,
                text: None,
                repeat: false,
                window: Entity::PLACEHOLDER,
            });
        schedule.run(&mut world);

        {
            let st = world.resource::<ScriptEditorState>();
            assert!(!st.references_popup.open);
            assert_eq!(st.active_file.as_deref(), Some(entry_path.as_str()));
            let (_, target_buf) = st.active_entry().unwrap();
            assert_eq!(
                target_buf.buffer.text(),
                main_src,
                "Enter in References Popup must NEVER delete selection or insert newline into target buffer!"
            );
            assert_eq!(target_buf.buffer.cursor, refs[0].span.start);
            assert_eq!(target_buf.buffer.selected_text(), Some("greet"));
            assert_eq!(world.resource::<InputFocus>().get(), Some(surface_ent));
        }

        // 3. Opening a read-only `builtin://` tab while off the Script tab must preserve
        //    `banner_dirty` and display the yellow banner once returning to the Script tab!
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear_just_pressed(KeyCode::Enter);
        *world.resource_mut::<WorkbenchWorkspaceTab>() = WorkbenchWorkspaceTab::Story;
        world.resource_scope(|world, mut st: Mut<ScriptEditorState>| {
            let proj = world.resource::<EditorProject>();
            st.open_file(proj, "builtin://dialogue.hks", Some(1));
        });
        schedule.run(&mut world);
        assert_eq!(
            world.get::<Node>(banner_ent).unwrap().display,
            Display::None
        );
        assert!(
            world.resource::<ScriptEditorState>().banner_dirty,
            "banner_dirty must not be consumed while off the Script tab"
        );

        *world.resource_mut::<WorkbenchWorkspaceTab>() = WorkbenchWorkspaceTab::Script;
        schedule.run(&mut world);
        assert_eq!(
            world.get::<Node>(banner_ent).unwrap().display,
            Display::Flex,
            "yellow read-only banner must appear immediately upon switching to Script tab"
        );
    }

    #[test]
    fn script_editor_systems_have_no_query_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(rebuild_file_context_menu).initialize(&mut world);
        IntoSystem::into_system(rebuild_code_references_popup).initialize(&mut world);
        IntoSystem::into_system(handle_references_popup_input).initialize(&mut world);
        IntoSystem::into_system(sync_code_editor_readonly_banner).initialize(&mut world);
        IntoSystem::into_system(sync_code_editor_status_bar).initialize(&mut world);
        IntoSystem::into_system(on_code_surface_press).initialize(&mut world);
        IntoSystem::into_system(on_context_menu_action_press).initialize(&mut world);
        IntoSystem::into_system(on_reference_row_press).initialize(&mut world);
    }

    #[test]
    fn empty_bracket_pairs_merge_into_single_highlight_span() {
        let (spans, count, bg, border) =
            bracket_pair_highlight_spans(BracketPairMatch::Matched { open: 4, close: 5 });
        assert_eq!(count, 1);
        assert_eq!(&spans[..count], &[4..6]);
        assert_eq!(bg, colors::CODE_BRACKET_MATCH_BG);
        assert_eq!(border, colors::CODE_BRACKET_MATCH_BORDER);

        // Non-empty pairs (including whitespace or newlines between them) remain two separate boxes.
        let (spans, count, _, _) =
            bracket_pair_highlight_spans(BracketPairMatch::Matched { open: 4, close: 6 });
        assert_eq!(count, 2);
        assert_eq!(&spans[..count], &[4..5, 6..7]);

        let (spans, count, bg, border) =
            bracket_pair_highlight_spans(BracketPairMatch::Unmatched { pos: 9 });
        assert_eq!(count, 1);
        assert_eq!(&spans[..count], &[9..10]);
        assert_eq!(bg, colors::CODE_BRACKET_MISMATCH_BG);
        assert_eq!(border, colors::CODE_BRACKET_MISMATCH_BORDER);
    }
}
