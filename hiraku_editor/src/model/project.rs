//! In-memory project state: loaded `.hks` documents, undo/redo stacks,
//! asset catalog index, diagnostics, and Story Flow Graph synchronization.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use bevy::platform::time::Instant;
use bevy::prelude::*;
use hiraku_script::ScriptSource;

use super::async_tasks::{TaskBindingAnalysis, analyze_task_bindings};
use super::authoring::AuthoringIndex;
use super::command_list::{
    CommandFields, CommandItem, NewCommandPreset, SemanticContext, apply_command_edit,
    delete_command, insert_command_after, insert_command_into_block, insert_else_into_if,
    insert_option_into_choice, move_top_level_command, parse_command_list,
    reorder_command_in_siblings,
};
use super::graph::{
    CachedScriptAnalysis, StoryGraph, build_folder_subgraph_cached, build_story_graph_cached,
    compute_auto_layout, display_script_name, find_unreachable_after_navigation,
    nested_story_folder, resolve_relative_script, script_paths_match,
};
use super::workspace::{
    DraftSnapshot, ProjectMetadata, ProjectStructure, WorkspaceSession, canonicalize_clean,
    clear_draft_snapshot, load_draft_snapshot, load_project_metadata, load_workspace_session,
    read_runtime_settings_summary, save_project_metadata, save_workspace_session, scope_key,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GraphScope {
    #[default]
    Root,
    Folder(String),
    Script(String),
}

/// Maximum Undo history snapshots retained per in-memory `.hks` or `.hson` document.
pub const MAX_DOCUMENT_UNDO_ENTRIES: usize = 80;

/// Identifies which in-memory project document (`.hks` script or `.hson` overlay) was
/// modified by an Undo or Redo operation on [`EditorProject`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoTargetDoc {
    Hks(String),
    Hson(String),
}

impl UndoTargetDoc {
    pub fn path(&self) -> &str {
        match self {
            Self::Hks(p) | Self::Hson(p) => p.as_str(),
        }
    }
}

/// Monotonic per-process counter assigning every loaded [`EditorProject`] a unique session ID so
/// requests authored by an earlier session are rejected even when the same directory is reopened.
static NEXT_PROJECT_SESSION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn alloc_project_session_id() -> u64 {
    NEXT_PROJECT_SESSION_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Canonicalizes `dir` and verifies it still resolves inside the canonical `root`.
#[cfg(not(target_arch = "wasm32"))]
fn canonical_dir_within_root(root: &Path, dir: &Path) -> Result<PathBuf, String> {
    let canon_root = fs::canonicalize(root)
        .map_err(|e| format!("Failed to canonicalize project root {}: {e}", root.display()))?;
    let canon_dir = fs::canonicalize(dir)
        .map_err(|e| format!("Failed to canonicalize {}: {e}", dir.display()))?;
    if !canon_dir.is_dir() {
        return Err(format!("{} is not a directory", canon_dir.display()));
    }
    if !canon_dir.starts_with(&canon_root) {
        return Err(format!(
            "Refusing to write outside project root: {} resolves to {}",
            dir.display(),
            canon_dir.display()
        ));
    }
    Ok(canon_dir)
}

/// Atomically replaces `full` (which must live inside `root`) with `contents`.
///
/// The resolved parent directory is re-canonicalized and re-verified against the canonical
/// project root immediately before writing, the temporary file is created exclusively
/// (`create_new`, never following or truncating a pre-existing path), flushed with `sync_all`,
/// and finally renamed over the destination inside the same verified directory.
#[cfg(not(target_arch = "wasm32"))]
fn write_file_atomic(root: &Path, full: &Path, contents: &str) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let parent = full
        .parent()
        .ok_or_else(|| format!("Refusing to write {} without a parent directory", full.display()))?;
    let file_name = full
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "." && *n != "..")
        .ok_or_else(|| format!("Invalid destination file name: {}", full.display()))?
        .to_string();
    // Validate the root boundary BEFORE creating any missing directories, then again afterwards.
    let mut probe = parent;
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => break,
        }
    }
    canonical_dir_within_root(root, probe)?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    let canon_parent = canonical_dir_within_root(root, parent)?;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = canon_parent.join(format!(
        ".hiraku_tmp_{}_{}_{}_{}",
        file_name,
        std::process::id(),
        nonce,
        seq
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed writing temporary file {}: {e}",
            tmp_path.display()
        ));
    }
    // Re-verify the directory still resolves to the same in-root location before replacing.
    match canonical_dir_within_root(root, &canon_parent) {
        Ok(again) if again == canon_parent => {}
        Ok(again) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "Refusing to replace {}: parent directory changed to {} during save",
                full.display(),
                again.display()
            ));
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }
    let dest = canon_parent.join(&file_name);
    if let Err(rename_err) = fs::rename(&tmp_path, &dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed atomically replacing {}: {rename_err}",
            full.display()
        ));
    }
    Ok(())
}

fn push_bounded_undo(stack: &mut Vec<String>, snapshot: String) {
    stack.push(snapshot);
    if stack.len() > MAX_DOCUMENT_UNDO_ENTRIES {
        let excess = stack.len() - MAX_DOCUMENT_UNDO_ENTRIES;
        stack.drain(..excess);
    }
}

/// Scope key uniquely identifying an in-flight edit/scrub transaction across project switches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditTransactionKey {
    pub workspace_root: PathBuf,
    pub doc_path: String,
    pub transaction_id: String,
}

/// First-class atomic edit/scrub transaction state stored on [`EditorProject`].
#[derive(Clone, Debug)]
pub struct EditTransaction {
    pub key: EditTransactionKey,
    pub original_source: String,
    pub original_dirty: bool,
    pub is_hson: bool,
}

/// In-memory `.hson` document overlay (`.stage.hson`, `.char.hson`, etc.) with Undo/Redo stacks.
///
/// Edits remain purely in memory (exposed to runtime previews via [`EditorProject::build_vfs_overlay`])
/// until an explicit project Save atomically writes dirty documents to disk.
#[derive(Clone, Debug)]
pub struct HsonDocument {
    pub path: String,
    pub source: String,
    pub disk_source: String,
    pub dirty: bool,
    pub source_generation: u64,
    pub undo_stack: Vec<String>,
    pub redo_stack: Vec<String>,
}

impl HsonDocument {
    pub fn new(path: String, source: String, disk_source: String) -> Self {
        let dirty = source != disk_source;
        Self {
            path,
            source,
            disk_source,
            dirty,
            source_generation: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn apply_new_source_with_undo(&mut self, next: String, record_undo: bool) -> bool {
        if next == self.source {
            return false;
        }
        if record_undo {
            push_bounded_undo(&mut self.undo_stack, self.source.clone());
            self.redo_stack.clear();
        }
        self.source = next;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.dirty = self.source != self.disk_source;
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.source.clone());
        self.source = prev;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.dirty = self.source != self.disk_source;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        push_bounded_undo(&mut self.undo_stack, self.source.clone());
        self.source = next;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.dirty = self.source != self.disk_source;
        true
    }
}

#[derive(Clone, Debug)]
pub struct ScriptDocument {
    pub path: String,
    pub source: String,
    pub disk_source: String,
    pub dirty: bool,
    pub parsed: bool,
    /// Monotonic per-document source generation for incremental [`AuthoringIndex`] invalidation.
    pub source_generation: u64,
    /// Cached flag: true when this `.hks` exports at least one `global fn ... -> UiNode`.
    pub is_ui_script: bool,
    /// Cached exported UI component function names (empty for non-UI scripts).
    pub ui_export_fns: Vec<String>,
    pub commands: Vec<CommandItem>,
    pub task_analysis: TaskBindingAnalysis,
    pub parse_error: Option<String>,
    pub undo_stack: Vec<String>,
    pub redo_stack: Vec<String>,
}

fn detect_ui_export_fns(source: &str) -> Vec<String> {
    if !source.contains("UiNode") {
        return Vec::new();
    }
    hiraku_script::parse_program(source)
        .map(|program| hiraku_ui::exported_ui_functions(&program))
        .unwrap_or_default()
}

impl ScriptDocument {
    /// Creates a document without eagerly parsing its Command List AST (fast startup on large projects).
    pub fn from_source_lazy(path: String, source: String, dirty: bool) -> Self {
        let ui_export_fns = detect_ui_export_fns(&source);
        let is_ui_script = !ui_export_fns.is_empty();
        Self {
            path,
            disk_source: if dirty { String::new() } else { source.clone() },
            source,
            dirty,
            parsed: false,
            source_generation: 1,
            is_ui_script,
            ui_export_fns,
            commands: Vec::new(),
            task_analysis: TaskBindingAnalysis::default(),
            parse_error: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn from_source(path: String, source: String, dirty: bool) -> Self {
        let mut doc = Self::from_source_lazy(path, source, dirty);
        doc.ensure_parsed();
        doc
    }

    pub fn ensure_parsed(&mut self) {
        if self.parsed {
            return;
        }
        let (commands, parse_error) = parse_command_list(&self.source);
        self.task_analysis = analyze_task_bindings(&commands);
        self.commands = commands;
        self.parse_error = parse_error;
        self.parsed = true;
    }

    pub fn apply_new_source(&mut self, next: String) {
        self.apply_new_source_with_undo(next, true);
    }

    pub fn apply_new_source_with_undo(&mut self, next: String, record_undo: bool) {
        if next == self.source {
            return;
        }
        if record_undo {
            push_bounded_undo(&mut self.undo_stack, self.source.clone());
            self.redo_stack.clear();
        }
        self.source = next;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.dirty = self.source != self.disk_source;
        self.ui_export_fns = detect_ui_export_fns(&self.source);
        self.is_ui_script = !self.ui_export_fns.is_empty();
        let (commands, parse_error) = parse_command_list(&self.source);
        self.task_analysis = analyze_task_bindings(&commands);
        self.commands = commands;
        self.parse_error = parse_error;
        self.parsed = true;
    }

    /// Surgical O(1)-parse in-place patch for a single non-structural command edit (e.g. typing
    /// dialogue text or editing asset/duration fields in the Story Inspector on a 3,000+ line script).
    ///
    /// Parses ONLY the edited single-line snippet (~40 bytes) to guarantee 100% identical `summary`,
    /// `fields`, and syntax validity, shifts subsequent command spans and enclosing ancestor spans
    /// in-place, and avoids reparsing the entire document on every keystroke.
    ///
    /// Returns `Ok(true)` if patched in-place, `Ok(false)` if unchanged, or `Err(())` if the caller
    /// should fall back to a full `apply_new_source`.
    pub fn try_patch_single_command_in_place(
        &mut self,
        cmd_idx: usize,
        replacement: &str,
        coalesce_undo: bool,
    ) -> Result<bool, ()> {
        if !self.parsed || cmd_idx >= self.commands.len() {
            return Err(());
        }
        let old_span = self.commands[cmd_idx].span.clone();
        let old_kind = self.commands[cmd_idx].kind;
        if old_span.start > old_span.end || old_span.end > self.source.len() {
            return Err(());
        }
        let old_slice = &self.source[old_span.clone()];
        if old_slice == replacement {
            return Ok(false);
        }
        // Only handle single-line non-structural statements; multi-line or block edits fall back.
        if old_slice.contains('\n') || replacement.contains('\n') {
            return Err(());
        }
        let (mut parsed_items, parse_error) = parse_command_list(replacement);
        if parse_error.is_some() || parsed_items.len() != 1 || parsed_items[0].kind != old_kind {
            return Err(());
        }
        let single = parsed_items.remove(0);

        if !coalesce_undo {
            push_bounded_undo(&mut self.undo_stack, self.source.clone());
            self.redo_stack.clear();
        }

        let delta = replacement.len() as isize - (old_span.end - old_span.start) as isize;
        self.source.replace_range(old_span.clone(), replacement);
        self.source_generation = self.source_generation.wrapping_add(1);
        self.dirty = self.source != self.disk_source;

        // Update the edited command in-place.
        let new_end = old_span.start + replacement.len();
        {
            let cmd = &mut self.commands[cmd_idx];
            cmd.span = old_span.start..new_end;
            cmd.raw_source = replacement.to_string();
            cmd.summary = single.summary;
            cmd.fields = single.fields;
        }

        if delta != 0 {
            // Shift `span.end` on any enclosing ancestor block statements (`j < cmd_idx`).
            for ancestor in &mut self.commands[..cmd_idx] {
                if ancestor.span.end >= old_span.end {
                    ancestor.span.end = (ancestor.span.end as isize + delta) as usize;
                    if ancestor.span.start <= ancestor.span.end
                        && ancestor.span.end <= self.source.len()
                    {
                        ancestor.raw_source = self.source[ancestor.span.clone()].to_string();
                    }
                }
            }
            // Shift `span.start` and `span.end` on all subsequent commands (`j > cmd_idx`).
            for later in &mut self.commands[cmd_idx + 1..] {
                later.span.start = (later.span.start as isize + delta) as usize;
                later.span.end = (later.span.end as isize + delta) as usize;
            }
        }

        Ok(true)
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.source.clone());
        self.source = prev;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.dirty = self.source != self.disk_source;
        self.ui_export_fns = detect_ui_export_fns(&self.source);
        self.is_ui_script = !self.ui_export_fns.is_empty();
        let (commands, parse_error) = parse_command_list(&self.source);
        self.task_analysis = analyze_task_bindings(&commands);
        self.commands = commands;
        self.parse_error = parse_error;
        self.parsed = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        push_bounded_undo(&mut self.undo_stack, self.source.clone());
        self.source = next;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.dirty = self.source != self.disk_source;
        self.ui_export_fns = detect_ui_export_fns(&self.source);
        self.is_ui_script = !self.ui_export_fns.is_empty();
        let (commands, parse_error) = parse_command_list(&self.source);
        self.task_analysis = analyze_task_bindings(&commands);
        self.commands = commands;
        self.parse_error = parse_error;
        self.parsed = true;
        true
    }
}

#[derive(Clone, Debug, Default)]
pub struct AssetCatalogIndex {
    pub textures: Vec<String>,
    pub characters: Vec<String>,
    pub audio: Vec<String>,
    pub fonts: Vec<String>,
    pub ui_scripts: Vec<String>,
    /// Engine-resolved asset catalog loaded via `hiraku_engine::authoring::project_asset_catalog`
    /// (preserves descriptor `name`, atlas regions, variants, and runtime audio IDs).
    pub engine_catalog: hiraku_engine::authoring::ProjectAssetCatalog,
    /// O(1) lookup indices built from `engine_catalog` during catalog refresh.
    pub texture_id_set: HashSet<String>,
    pub character_id_set: HashSet<String>,
    pub music_id_set: HashSet<String>,
    pub sfx_id_set: HashSet<String>,
    pub voice_id_set: HashSet<String>,
    pub movie_id_set: HashSet<String>,
}

fn starts_with_ascii_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    hb[..nb.len()]
        .iter()
        .zip(nb.iter())
        .all(|(h, n)| h.to_ascii_lowercase() == *n)
}

fn contains_ascii_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len())
        .any(|w| w.iter().zip(nb.iter()).all(|(h, n)| h.to_ascii_lowercase() == *n))
}

fn top_k_matching_entry_ids<'a>(
    entries: &'a [hiraku_engine::authoring::ProjectAssetEntry],
    query: &str,
    limit: usize,
) -> Vec<&'a str> {
    if limit == 0 {
        return Vec::new();
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return entries.iter().take(limit).map(|e| e.id.as_str()).collect();
    }
    let needle = trimmed.to_ascii_lowercase();
    let mut prefix_matches = Vec::with_capacity(limit.min(32));
    let mut sub_matches = Vec::with_capacity(limit.min(32));
    for entry in entries {
        let id = entry.id.as_str();
        if starts_with_ascii_ignore_case(id, &needle) {
            prefix_matches.push(id);
            if prefix_matches.len() >= limit {
                return prefix_matches;
            }
        } else if sub_matches.len() < limit && contains_ascii_ignore_case(id, &needle) {
            sub_matches.push(id);
        }
    }
    let remaining = limit - prefix_matches.len();
    prefix_matches.extend(sub_matches.into_iter().take(remaining));
    prefix_matches
}

impl AssetCatalogIndex {
    /// Rebuilds the O(1) `HashSet` lookup indices from `self.engine_catalog`.
    pub fn rebuild_lookup_indices(&mut self) {
        self.texture_id_set = self
            .engine_catalog
            .textures
            .iter()
            .map(|e| e.id.clone())
            .collect();
        self.character_id_set = self
            .engine_catalog
            .characters
            .iter()
            .map(|c| c.id.clone())
            .collect();
        self.music_id_set = self
            .engine_catalog
            .music
            .iter()
            .map(|e| e.id.clone())
            .collect();
        self.sfx_id_set = self
            .engine_catalog
            .sfx
            .iter()
            .map(|e| e.id.clone())
            .collect();
        self.voice_id_set = self
            .engine_catalog
            .voices
            .iter()
            .map(|e| e.id.clone())
            .collect();
        self.movie_id_set = self
            .engine_catalog
            .movies
            .iter()
            .map(|e| e.id.clone())
            .collect();
    }

    pub fn refresh_engine_catalog_with_overlay(
        &mut self,
        asset_root: &Path,
        overlay: &hiraku_engine::VfsOverlay,
    ) {
        self.engine_catalog =
            hiraku_engine::authoring::project_asset_catalog_with_overlay(asset_root, overlay);
        self.rebuild_lookup_indices();
    }

    /// Returns `(engine_id, source_path)` pairs for all defined textures.
    pub fn texture_candidates(&self) -> Vec<(String, String)> {
        if !self.engine_catalog.textures.is_empty() {
            return self
                .engine_catalog
                .textures
                .iter()
                .map(|e| (e.id.clone(), e.source_path.clone()))
                .collect();
        }
        self.textures
            .iter()
            .map(|p| {
                let s = p.strip_prefix("textures/").unwrap_or(p);
                let id = s.strip_suffix(".texture.hson").unwrap_or(s).to_string();
                (id, p.clone())
            })
            .collect()
    }

    /// Returns true if `id` is defined in the engine-resolved texture catalog (O(1)).
    pub fn has_texture_id(&self, id: &str) -> bool {
        self.texture_id_set.contains(id)
    }

    /// Returns up to `limit` borrowed texture IDs matching `query` (prefix matches prioritized).
    pub fn matching_texture_ids(&self, query: &str, limit: usize) -> Vec<&str> {
        top_k_matching_entry_ids(&self.engine_catalog.textures, query, limit)
    }

    /// Picks a valid existing background/texture ID when inserting a new `bg(...)` command.
    pub fn default_background_id(&self) -> Option<String> {
        self.engine_catalog
            .textures
            .iter()
            .find(|e| e.id.starts_with("bg/"))
            .or_else(|| self.engine_catalog.textures.first())
            .map(|e| e.id.clone())
    }

    /// Returns true if `id` is defined in the engine-resolved character catalog (O(1)).
    pub fn has_character_id(&self, id: &str) -> bool {
        self.character_id_set.contains(id)
    }

    /// Returns up to `limit` borrowed character IDs matching `query` by ID or display name.
    pub fn matching_character_ids(&self, query: &str, limit: usize) -> Vec<&str> {
        if limit == 0 {
            return Vec::new();
        }
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self
                .engine_catalog
                .characters
                .iter()
                .take(limit)
                .map(|c| c.id.as_str())
                .collect();
        }
        let needle = trimmed.to_ascii_lowercase();
        let mut prefix_matches = Vec::with_capacity(limit.min(32));
        let mut sub_matches = Vec::with_capacity(limit.min(32));
        for ch in &self.engine_catalog.characters {
            let id = ch.id.as_str();
            let display = ch.display_name.as_str();
            if starts_with_ascii_ignore_case(id, &needle)
                || starts_with_ascii_ignore_case(display, &needle)
            {
                prefix_matches.push(id);
                if prefix_matches.len() >= limit {
                    return prefix_matches;
                }
            } else if sub_matches.len() < limit
                && (contains_ascii_ignore_case(id, &needle)
                    || contains_ascii_ignore_case(display, &needle))
            {
                sub_matches.push(id);
            }
        }
        let remaining = limit - prefix_matches.len();
        prefix_matches.extend(sub_matches.into_iter().take(remaining));
        prefix_matches
    }

    /// Returns `(character_id, display_name)` pairs for all defined characters.
    pub fn character_candidates(&self) -> Vec<(String, String)> {
        if !self.engine_catalog.characters.is_empty() {
            return self
                .engine_catalog
                .characters
                .iter()
                .map(|c| (c.id.clone(), c.display_name.clone()))
                .collect();
        }
        self.characters
            .iter()
            .map(|p| {
                let s = p.strip_prefix("characters/").unwrap_or(p);
                let id = s.strip_suffix(".char.hson").unwrap_or(s).to_string();
                (id.clone(), id)
            })
            .collect()
    }

    /// Returns `(audio_id, source_path)` pairs for the requested kind (`"bgm"`, `"sfx"`, `"voice"`, or `"all"`).
    pub fn audio_candidates(&self, kind: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let push_slice = |out: &mut Vec<(String, String)>,
                          slice: &[hiraku_engine::authoring::ProjectAssetEntry]| {
            for e in slice {
                out.push((e.id.clone(), e.source_path.clone()));
            }
        };
        match kind {
            "bgm" => push_slice(&mut out, &self.engine_catalog.music),
            "sfx" => push_slice(&mut out, &self.engine_catalog.sfx),
            "voice" => push_slice(&mut out, &self.engine_catalog.voices),
            _ => {
                push_slice(&mut out, &self.engine_catalog.music);
                push_slice(&mut out, &self.engine_catalog.sfx);
                push_slice(&mut out, &self.engine_catalog.voices);
            }
        }
        if !out.is_empty() {
            return out;
        }
        self.audio
            .iter()
            .map(|p| {
                let mut id = p.clone();
                for ext in [".ogg", ".wav", ".flac", ".mp3"] {
                    if let Some(stripped) = p.strip_suffix(ext) {
                        id = stripped.to_string();
                        break;
                    }
                }
                (id, p.clone())
            })
            .collect()
    }

    /// Returns true if `id` is defined in the engine-resolved audio catalog for `kind` (O(1)).
    pub fn has_audio_id(&self, kind: &str, id: &str) -> bool {
        match kind {
            "bgm" => self.music_id_set.contains(id),
            "sfx" => self.sfx_id_set.contains(id),
            "voice" => self.voice_id_set.contains(id),
            _ => {
                self.music_id_set.contains(id)
                    || self.sfx_id_set.contains(id)
                    || self.voice_id_set.contains(id)
            }
        }
    }

    /// Returns true if `id` is defined in the engine-resolved voice catalog (O(1)).
    pub fn has_voice_id(&self, id: &str) -> bool {
        self.voice_id_set.contains(id)
    }

    /// Returns true if `id` is defined in the engine-resolved movie catalog (O(1)).
    pub fn has_movie_id(&self, id: &str) -> bool {
        self.movie_id_set.contains(id)
    }

    /// Returns up to `limit` borrowed BGM/music IDs matching `query`.
    pub fn matching_music_ids(&self, query: &str, limit: usize) -> Vec<&str> {
        top_k_matching_entry_ids(&self.engine_catalog.music, query, limit)
    }

    /// Returns up to `limit` borrowed SFX IDs matching `query`.
    pub fn matching_sfx_ids(&self, query: &str, limit: usize) -> Vec<&str> {
        top_k_matching_entry_ids(&self.engine_catalog.sfx, query, limit)
    }

    /// Returns up to `limit` borrowed voice IDs matching `query`.
    pub fn matching_voice_ids(&self, query: &str, limit: usize) -> Vec<&str> {
        top_k_matching_entry_ids(&self.engine_catalog.voices, query, limit)
    }

    /// Returns up to `limit` borrowed movie IDs matching `query`.
    pub fn matching_movie_ids(&self, query: &str, limit: usize) -> Vec<&str> {
        top_k_matching_entry_ids(&self.engine_catalog.movies, query, limit)
    }
}

/// Static `.params(...)` requirement inferred from the project's bound choice UI (`ui.set(.choice, ...)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceParamRequirement {
    pub ui_path: String,
    pub name: String,
    pub type_name: String,
}

#[derive(Clone, Debug)]
pub struct EditorDiagnostic {
    pub path: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub message: String,
}

impl EditorDiagnostic {
    pub fn display_location(&self) -> String {
        match (self.line, self.column) {
            (Some(line), Some(col)) => format!("{}:{line}:{col}", self.path),
            (Some(line), None) => format!("{}:{line}", self.path),
            _ => self.path.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BottomDrawerTab {
    #[default]
    Problems,
    Logs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub seq: u64,
    pub timestamp: String,
    pub level: LogLevel,
    pub message: String,
    pub source_path: Option<String>,
    pub source_line: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct GlobalSearchHit {
    pub path: String,
    pub command_index: Option<usize>,
    pub line: Option<usize>,
    pub preview: String,
}

/// Request message emitted when a UI control asks to open the full Project Settings panel.
#[derive(Message, Clone, Debug, Default)]
pub struct OpenProjectSettingsRequest;

#[derive(Resource)]
pub struct EditorProject {
    /// Unique monotonic session identifier assigned whenever a project is loaded (even when the
    /// same directory is reopened) so delayed requests from an earlier session are rejected.
    pub session_id: u64,
    /// Runtime assets directory (`<workspace>/project/` for Workspace projects, or `<dir>` for legacy projects).
    pub root: PathBuf,
    /// Top-level workspace directory (`<workspace>/` for Workspace projects, or `<dir>` for legacy projects).
    pub workspace_root: PathBuf,
    pub structure: ProjectStructure,
    pub metadata: ProjectMetadata,
    /// Per-scope user-arranged graph node positions (`"root"`, `"folder:..."`, `"script:..."`).
    pub scoped_positions: BTreeMap<String, BTreeMap<String, Vec2>>,
    pub initial_session: WorkspaceSession,
    pub metadata_dirty: bool,
    pub session_dirty: bool,
    pub name: String,
    pub settings_icon: Option<String>,
    /// Bumped whenever an icon import updates `settings_icon`, so open settings UI stays in sync.
    pub settings_icon_revision: u64,
    pub canvas_size: (u32, u32),
    pub startup_script: String,
    pub documents: BTreeMap<String, ScriptDocument>,
    /// In-memory `.hson` documents (`.stage.hson`, `.char.hson`, etc.) edited via Gizmo or tools,
    /// backed by Undo/Redo stacks and kept purely in memory until explicit Save.
    pub hson_documents: BTreeMap<String, HsonDocument>,
    /// Active atomic edit/scrub transaction scoped by `(workspace_root, doc_path, transaction_id)`.
    pub active_edit_transaction: Option<EditTransaction>,
    /// Unified cross-document Undo/Redo target stacks recording whichever `.hks` (active or
    /// inactive) or `.hson` document most recently pushed an Undo entry.
    pub recent_undo_targets: Vec<UndoTargetDoc>,
    pub recent_redo_targets: Vec<UndoTargetDoc>,
    /// Paths of `.hson` entries temporarily inserted into `psd_overlay` by in-memory HSON edits.
    hson_overlay_paths: BTreeSet<String>,
    pub open_tabs: Vec<String>,
    pub active_tab: Option<String>,
    pub selected_command: Option<usize>,
    pub selected_graph_node: Option<String>,
    pub graph_scope: GraphScope,
    pub expand_all_if_blocks: bool,
    pub show_call_wires: bool,
    pub show_line_numbers: bool,
    pub pending_scroll_to_command: Option<usize>,
    pub search_query: String,
    pub graph: StoryGraph,
    pub graph_cache: BTreeMap<String, CachedScriptAnalysis>,
    pub script_may_return: BTreeMap<String, bool>,
    pub node_positions: BTreeMap<String, Vec2>,
    /// Scripts deleted in memory that still exist on disk under `project/` until explicit save.
    pub pending_deletes: BTreeSet<String>,
    /// Monotonic counter bumped whenever any unsaved script/delete/metadata draft changes.
    pub draft_revision: u64,
    /// `draft_revision` at the moment live preview was last started or restarted.
    pub preview_draft_revision: u64,
    /// Unsaved drafts recovered from `temp/drafts/` on project open (awaiting user restore/discard).
    pub pending_recovery_drafts: Option<DraftSnapshot>,
    /// VFS redirect overlay pointing PSD-derived virtual paths to generated files inside `temp/psd_cache/`.
    pub psd_overlay: hiraku_engine::VfsOverlay,
    /// Relative paths of `.psd` source files discovered under `project/`.
    pub psd_sources: Vec<String>,
    pub assets: AssetCatalogIndex,
    pub diagnostics: Vec<EditorDiagnostic>,
    pub warnings: Vec<EditorDiagnostic>,
    pub logs: Vec<LogEntry>,
    pub log_seq: u64,
    pub log_revision: u64,
    pub unread_errors: usize,
    pub unread_warnings: usize,
    pub log_window_open: bool,
    pub show_project_settings: bool,
    pub async_busy: bool,
    pub bottom_drawer_tab: BottomDrawerTab,
    pub started_at: Instant,
    pub revision: u64,
    pub content_revision: u64,
    pub assets_revision: u64,
    pub graph_revision: u64,
    /// Tracks `(script_path, command_index)` for coalescing rapid Inspector typing into a single
    /// undo step and enabling O(1) in-place command row summary patching.
    pub last_inline_edit_target: Option<(String, usize)>,
    /// Incremental AST-backed project symbol index covering both Story and UI `.hks` files.
    pub authoring_index: AuthoringIndex,
}

impl EditorProject {
    pub fn load_directory(dir: impl AsRef<Path>) -> Self {
        let dir_path = dir.as_ref();
        let canonical = canonicalize_clean(dir_path);
        let structure = ProjectStructure::detect(&canonical).unwrap_or_else(|| {
            ProjectStructure {
                workspace_root: canonical.clone(),
                assets_dir: canonical.join("project"),
                temp_dir: canonical.join("temp"),
                build_dir: canonical.join("build"),
            }
        });
        let workspace_root = structure.display_root().to_path_buf();
        let root = structure.assets_dir().to_path_buf();

        let metadata = load_project_metadata(&structure.project_manifest_path()).unwrap_or_default();
        let scoped_positions = metadata.graph_positions.clone();

        let session = load_workspace_session(&structure.workspace_session_path()).unwrap_or_default();
        let settings_summary = read_runtime_settings_summary(&root.join("settings.hson"));
        let name = settings_summary
            .name
            .or_else(|| {
                workspace_root
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| "Untitled Project".to_string());
        let settings_icon = settings_summary.icon;
        let canvas_size = settings_summary.canvas_size.unwrap_or((1920, 1080));
        let startup_script = settings_summary
            .startup
            .unwrap_or_else(|| "startup.hks".into());

        let psd_sync = super::psd::sync_project_psd_caches(&root, &structure.temp_dir);
        let psd_overlay = psd_sync.to_vfs_overlay();
        let psd_sources = psd_sync.source_psds;

        let mut documents = BTreeMap::new();
        let mut assets = AssetCatalogIndex::default();
        collect_project_files(&root, &root, &mut documents, &mut assets);
        assets.textures.sort();
        assets.characters.sort();
        assets.audio.sort();
        assets.fonts.sort();
        assets.ui_scripts.sort();
        assets.refresh_engine_catalog_with_overlay(&root, &psd_overlay);

        // Restore previously open tabs from `temp/workspace.hson` when still valid;
        // otherwise open startup + first non-module story script.
        let mut open_tabs: Vec<String> = session
            .open_tabs
            .iter()
            .filter(|p| documents.contains_key(p.as_str()))
            .cloned()
            .collect();
        if open_tabs.is_empty() {
            if documents.contains_key(&startup_script) {
                open_tabs.push(startup_script.clone());
            }
            if let Some(entry) = documents
                .iter()
                .find(|(p, d)| {
                    p.as_str() != startup_script
                        && !d.is_ui_script
                        && !super::graph::is_library_module(&d.source)
                })
                .map(|(p, _)| p.clone())
            {
                open_tabs.push(entry);
            }
        }
        let active_tab = session
            .active_tab
            .as_ref()
            .filter(|p| open_tabs.iter().any(|t| t == *p))
            .cloned()
            .or_else(|| open_tabs.last().cloned())
            .or_else(|| open_tabs.first().cloned());

        // Validate restored graph scope against loaded documents.
        let graph_scope = match &session.graph_scope {
            GraphScope::Root => GraphScope::Root,
            GraphScope::Folder(f) => {
                let exists = documents
                    .keys()
                    .any(|k| nested_story_folder(k).as_deref() == Some(f.as_str()));
                if exists {
                    GraphScope::Folder(f.clone())
                } else {
                    GraphScope::Root
                }
            }
            GraphScope::Script(s) => {
                if documents
                    .get(s.as_str())
                    .is_some_and(|d| !d.is_ui_script)
                {
                    GraphScope::Script(s.clone())
                } else {
                    GraphScope::Root
                }
            }
        };

        // Lazily parse only the active tab on startup so 100+ script projects open instantaneously.
        if let Some(active) = active_tab.as_deref()
            && let Some(doc) = documents.get_mut(active)
        {
            doc.ensure_parsed();
        }

        let graph_cache: BTreeMap<String, CachedScriptAnalysis> = documents
            .iter()
            .map(|(p, doc)| (p.clone(), CachedScriptAnalysis::from_source(p, &doc.source)))
            .collect();
        let saved_root_positions = scoped_positions
            .get("root")
            .cloned()
            .unwrap_or_default();
        let (graph, script_may_return) = build_story_graph_cached(
            |p| documents.get(p).map(|d| d.source.as_str()),
            &graph_cache,
            &startup_script,
            &saved_root_positions,
        );
        let node_positions = graph
            .nodes
            .iter()
            .map(|n| (n.id.clone(), n.position))
            .collect();
        let selected_graph_node = active_tab
            .as_deref()
            .and_then(|p| graph.node_for_script(p))
            .map(ToString::to_string);

        let selected_command = active_tab
            .as_deref()
            .and_then(|p| documents.get(p))
            .and_then(|doc| (!doc.commands.is_empty()).then_some(0));

        let pending_recovery_drafts = load_draft_snapshot(&structure.drafts_dir());
        let started_at = Instant::now();
        let script_count = documents.len();
        let initial_log = LogEntry {
            seq: 1,
            timestamp: "00:00".to_string(),
            level: LogLevel::Info,
            message: format!("Loaded project \"{name}\" ({script_count} scripts)"),
            source_path: None,
            source_line: None,
        };

        let initial_warnings: Vec<EditorDiagnostic> = assets
            .engine_catalog
            .warnings
            .iter()
            .map(|msg| EditorDiagnostic {
                path: "settings.hson".to_string(),
                line: None,
                column: None,
                message: msg.clone(),
            })
            .collect();

        Self {
            session_id: alloc_project_session_id(),
            root,
            workspace_root,
            structure,
            metadata,
            scoped_positions,
            metadata_dirty: false,
            session_dirty: false,
            name,
            settings_icon,
            settings_icon_revision: 0,
            canvas_size,
            startup_script,
            documents,
            hson_documents: BTreeMap::new(),
            active_edit_transaction: None,
            recent_undo_targets: Vec::new(),
            recent_redo_targets: Vec::new(),
            hson_overlay_paths: BTreeSet::new(),
            open_tabs,
            active_tab,
            selected_command,
            selected_graph_node,
            graph_scope,
            expand_all_if_blocks: session.expand_all_if_blocks,
            show_call_wires: session.show_call_wires,
            show_line_numbers: session.show_line_numbers,
            pending_scroll_to_command: None,
            initial_session: session,
            search_query: String::new(),
            graph,
            graph_cache,
            script_may_return,
            node_positions,
            pending_deletes: BTreeSet::new(),
            draft_revision: 0,
            preview_draft_revision: 0,
            pending_recovery_drafts,
            psd_overlay,
            psd_sources,
            assets,
            diagnostics: Vec::new(),
            warnings: initial_warnings,
            logs: vec![initial_log],
            log_seq: 1,
            log_revision: 1,
            unread_errors: 0,
            unread_warnings: 0,
            log_window_open: false,
            show_project_settings: false,
            async_busy: false,
            bottom_drawer_tab: BottomDrawerTab::Problems,
            started_at,
            revision: 1,
            content_revision: 1,
            assets_revision: 1,
            graph_revision: 1,
            last_inline_edit_target: None,
            authoring_index: AuthoringIndex::default(),
        }
    }

    /// Loads the bundled Demo Project purely in memory (used by Web/WASM builds where no host
    /// filesystem is available). All project files are staged into `psd_overlay` so both
    /// `hiraku_engine`'s VFS and Bevy's asset reader serve them live from memory.
    pub fn load_embedded_demo() -> Self {
        let workspace_root = PathBuf::from("/web_demo");
        let root = workspace_root.join("project");
        let structure = ProjectStructure {
            workspace_root: workspace_root.clone(),
            assets_dir: root.clone(),
            temp_dir: workspace_root.join("temp"),
            build_dir: workspace_root.join("build"),
        };

        let embedded_settings = include_str!("../../demo_project/project/settings.hson");
        let embedded_scripts: &[(&str, &str)] = &[
            ("startup.hks", include_str!("../../demo_project/project/startup.hks")),
            ("scripts/entry.hks", include_str!("../../demo_project/project/scripts/entry.hks")),
            ("scripts/route_a/day1.hks", include_str!("../../demo_project/project/scripts/route_a/day1.hks")),
            ("scripts/route_a/day2.hks", include_str!("../../demo_project/project/scripts/route_a/day2.hks")),
            ("scripts/route_b/scene_x.hks", include_str!("../../demo_project/project/scripts/route_b/scene_x.hks")),
            ("scripts/route_b/scene_y.hks", include_str!("../../demo_project/project/scripts/route_b/scene_y.hks")),
            ("scripts/secret_route.hks", include_str!("../../demo_project/project/scripts/secret_route.hks")),
            ("ui/dialogue.hks", include_str!("../../demo_project/project/ui/dialogue.hks")),
            ("ui/choice.hks", include_str!("../../demo_project/project/ui/choice.hks")),
        ];

        let mut psd_overlay = hiraku_engine::VfsOverlay::default();
        psd_overlay.insert_text("settings.hson", embedded_settings);

        let mut documents = BTreeMap::new();
        let mut assets = AssetCatalogIndex::default();
        for &(rel, src) in embedded_scripts {
            psd_overlay.insert_text(rel, src);
            let is_ui = rel.starts_with("ui/");
            if is_ui {
                assets.ui_scripts.push(rel.to_string());
            }
            documents.insert(
                rel.to_string(),
                ScriptDocument::from_source_lazy(rel.to_string(), src.to_string(), false),
            );
        }
        assets.ui_scripts.sort();
        assets.refresh_engine_catalog_with_overlay(&root, &psd_overlay);

        let startup_script = "startup.hks".to_string();
        let mut open_tabs = vec![startup_script.clone(), "scripts/entry.hks".to_string()];
        open_tabs.retain(|p| documents.contains_key(p));
        let active_tab = open_tabs.last().cloned();
        if let Some(active) = active_tab.as_deref()
            && let Some(doc) = documents.get_mut(active)
        {
            doc.ensure_parsed();
        }

        let graph_cache: BTreeMap<String, CachedScriptAnalysis> = documents
            .iter()
            .map(|(p, doc)| (p.clone(), CachedScriptAnalysis::from_source(p, &doc.source)))
            .collect();
        let (graph, script_may_return) = build_story_graph_cached(
            |p| documents.get(p).map(|d| d.source.as_str()),
            &graph_cache,
            &startup_script,
            &BTreeMap::new(),
        );
        let node_positions = graph
            .nodes
            .iter()
            .map(|n| (n.id.clone(), n.position))
            .collect();
        let selected_graph_node = active_tab
            .as_deref()
            .and_then(|p| graph.node_for_script(p))
            .map(ToString::to_string);
        let selected_command = active_tab
            .as_deref()
            .and_then(|p| documents.get(p))
            .and_then(|doc| (!doc.commands.is_empty()).then_some(0));

        let started_at = Instant::now();
        let script_count = documents.len();
        let name = "Hiraku Demo (Web)".to_string();
        let initial_log = LogEntry {
            seq: 1,
            timestamp: "00:00".to_string(),
            level: LogLevel::Info,
            message: format!("Loaded bundled web project \"{name}\" ({script_count} scripts)"),
            source_path: None,
            source_line: None,
        };

        let mut project = Self {
            session_id: alloc_project_session_id(),
            root,
            workspace_root,
            structure,
            metadata: ProjectMetadata::default(),
            scoped_positions: BTreeMap::new(),
            metadata_dirty: false,
            session_dirty: false,
            name,
            settings_icon: None,
            settings_icon_revision: 0,
            canvas_size: (1920, 1080),
            startup_script,
            documents,
            hson_documents: BTreeMap::new(),
            active_edit_transaction: None,
            recent_undo_targets: Vec::new(),
            recent_redo_targets: Vec::new(),
            hson_overlay_paths: BTreeSet::new(),
            open_tabs,
            active_tab,
            selected_command,
            selected_graph_node,
            graph_scope: GraphScope::Root,
            expand_all_if_blocks: false,
            show_call_wires: true,
            show_line_numbers: true,
            pending_scroll_to_command: None,
            initial_session: WorkspaceSession::default(),
            search_query: String::new(),
            graph,
            graph_cache,
            script_may_return,
            node_positions,
            pending_deletes: BTreeSet::new(),
            draft_revision: 0,
            preview_draft_revision: 0,
            pending_recovery_drafts: None,
            psd_overlay,
            psd_sources: Vec::new(),
            assets,
            diagnostics: Vec::new(),
            warnings: Vec::new(),
            logs: vec![initial_log],
            log_seq: 1,
            log_revision: 1,
            unread_errors: 0,
            unread_warnings: 0,
            log_window_open: false,
            show_project_settings: false,
            async_busy: false,
            bottom_drawer_tab: BottomDrawerTab::Problems,
            started_at,
            revision: 1,
            content_revision: 1,
            assets_revision: 1,
            graph_revision: 1,
            last_inline_edit_target: None,
            authoring_index: AuthoringIndex::default(),
        };
        project.run_diagnostics();
        project
    }

    pub fn bump(&mut self) {
        self.last_inline_edit_target = None;
        self.revision = self.revision.wrapping_add(1);
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    /// Incrementally refreshes [`Self::authoring_index`] across all Story and UI `.hks` files,
    /// re-parsing only documents whose `blake3` hash changed since the last sync.
    pub fn sync_authoring_index(&mut self) -> &AuthoringIndex {
        let mut idx = std::mem::take(&mut self.authoring_index);
        idx.sync_project(self);
        self.authoring_index = idx;
        &self.authoring_index
    }

    /// Builds a [`SemanticContext`] for `active_script` using the project's [`AuthoringIndex`].
    pub fn semantic_context<'a>(&'a self, active_script: &'a str) -> SemanticContext<'a> {
        let is_ui = self
            .documents
            .get(active_script)
            .is_some_and(|d| d.is_ui_script);
        if is_ui {
            SemanticContext::ui(active_script, Some(&self.authoring_index))
        } else {
            SemanticContext::story(active_script, Some(&self.authoring_index))
        }
    }

    pub fn bump_selection(&mut self) {
        self.last_inline_edit_target = None;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn bump_graph(&mut self) {
        self.graph_revision = self.graph_revision.wrapping_add(1);
        self.bump();
    }

    pub fn push_log(
        &mut self,
        level: LogLevel,
        message: impl Into<String>,
        source_path: Option<String>,
        source_line: Option<usize>,
    ) {
        let secs = self.started_at.elapsed().as_secs();
        let mins = secs / 60;
        let rem = secs % 60;
        self.log_seq = self.log_seq.wrapping_add(1);
        self.logs.push(LogEntry {
            seq: self.log_seq,
            timestamp: format!("{mins:02}:{rem:02}"),
            level,
            message: message.into(),
            source_path,
            source_line,
        });
        if self.logs.len() > 300 {
            let drain = self.logs.len() - 300;
            self.logs.drain(..drain);
        }
        if !self.log_window_open {
            match level {
                LogLevel::Error => self.unread_errors += 1,
                LogLevel::Warn => self.unread_warnings += 1,
                LogLevel::Info => {}
            }
        }
        self.log_revision = self.log_revision.wrapping_add(1);
    }

    pub fn log_info(&mut self, message: impl Into<String>) {
        self.push_log(LogLevel::Info, message, None, None);
    }

    pub fn log_warn(&mut self, message: impl Into<String>) {
        self.push_log(LogLevel::Warn, message, None, None);
    }

    pub fn log_error(&mut self, message: impl Into<String>) {
        self.push_log(LogLevel::Error, message, None, None);
    }

    pub fn error_count(&self) -> usize {
        self.diagnostics.len()
    }

    pub fn warning_count(&self) -> usize {
        self.warnings.len()
    }

    pub fn toggle_problems_drawer(&mut self) {
        if self.log_window_open && self.bottom_drawer_tab == BottomDrawerTab::Problems {
            self.log_window_open = false;
        } else {
            self.bottom_drawer_tab = BottomDrawerTab::Problems;
            self.log_window_open = true;
            self.unread_errors = 0;
            self.unread_warnings = 0;
        }
        self.log_revision = self.log_revision.wrapping_add(1);
    }

    pub fn toggle_logs_drawer(&mut self) {
        if self.log_window_open && self.bottom_drawer_tab == BottomDrawerTab::Logs {
            self.log_window_open = false;
        } else {
            self.bottom_drawer_tab = BottomDrawerTab::Logs;
            self.log_window_open = true;
            self.unread_errors = 0;
            self.unread_warnings = 0;
        }
        self.log_revision = self.log_revision.wrapping_add(1);
    }

    pub fn open_logs_drawer(&mut self) {
        self.bottom_drawer_tab = BottomDrawerTab::Logs;
        self.log_window_open = true;
        self.unread_errors = 0;
        self.unread_warnings = 0;
        self.log_revision = self.log_revision.wrapping_add(1);
    }

    pub fn set_log_window_open(&mut self, open: bool) {
        if self.log_window_open != open {
            self.log_window_open = open;
            if open {
                self.unread_errors = 0;
                self.unread_warnings = 0;
            }
            self.log_revision = self.log_revision.wrapping_add(1);
        }
    }

    pub fn clear_logs(&mut self) {
        self.logs.clear();
        self.unread_errors = 0;
        self.unread_warnings = 0;
        self.log_revision = self.log_revision.wrapping_add(1);
    }

    pub fn active_doc(&self) -> Option<&ScriptDocument> {
        self.active_tab.as_deref().and_then(|p| self.documents.get(p))
    }

    pub fn active_doc_mut(&mut self) -> Option<&mut ScriptDocument> {
        let path = self.active_tab.clone()?;
        self.documents.get_mut(&path)
    }

    pub fn selected_command_item(&self) -> Option<&CommandItem> {
        let idx = self.selected_command?;
        self.active_doc()?.commands.get(idx)
    }

    pub fn has_dirty_documents(&self) -> bool {
        self.documents.values().any(|d| d.dirty)
            || self.hson_documents.values().any(|d| d.dirty)
            || !self.pending_deletes.is_empty()
    }

    pub fn has_unsaved_changes(&self) -> bool {
        self.has_dirty_documents() || self.metadata_dirty
    }

    pub fn unsaved_change_count(&self) -> usize {
        self.documents.values().filter(|d| d.dirty).count()
            + self.hson_documents.values().filter(|d| d.dirty).count()
            + self.pending_deletes.len()
            + usize::from(self.metadata_dirty)
    }

    pub fn mark_draft_dirty(&mut self) {
        self.draft_revision = self.draft_revision.wrapping_add(1);
    }

    pub fn is_preview_outdated(&self) -> bool {
        self.draft_revision != self.preview_draft_revision
    }

    pub fn mark_preview_synced(&mut self) {
        self.preview_draft_revision = self.draft_revision;
    }

    /// Inspects `ui.set(.choice, "...")` and parses the bound choice UI's `choiceOptions` closure
    /// signature to determine whether options require a 3rd `.params(value)` argument.
    pub fn detect_choice_param_requirement(&self) -> Option<ChoiceParamRequirement> {
        let choice_ui_path = self.find_bound_choice_ui_path()?;
        let ui_doc = self.documents.get(&choice_ui_path)?;
        let (name, type_name) = parse_choice_options_third_param(&ui_doc.source)?;
        Some(ChoiceParamRequirement {
            ui_path: choice_ui_path,
            name,
            type_name,
        })
    }

    fn find_bound_choice_ui_path(&self) -> Option<String> {
        // Check startup script first, then other story scripts.
        let mut order: Vec<&str> = Vec::with_capacity(self.documents.len());
        if self.documents.contains_key(&self.startup_script) {
            order.push(&self.startup_script);
        }
        for (path, doc) in &self.documents {
            if path != &self.startup_script && !doc.is_ui_script {
                order.push(path);
            }
        }
        for script_path in order {
            let Some(doc) = self.documents.get(script_path) else {
                continue;
            };
            if !doc.source.contains("ui.set") {
                continue;
            }
            if let Some(raw_target) = extract_ui_set_choice_target(&doc.source) {
                let resolved = resolve_relative_script(script_path, &raw_target);
                if self.documents.contains_key(&resolved) {
                    return Some(resolved);
                }
                if let Some(matched) = self
                    .documents
                    .keys()
                    .find(|k| script_paths_match(k, &resolved))
                {
                    return Some(matched.clone());
                }
                if self.documents.contains_key(&raw_target) {
                    return Some(raw_target);
                }
            }
        }
        None
    }

    pub fn refresh_script_cache(&mut self, path: &str) {
        if let Some(doc) = self.documents.get(path) {
            self.graph_cache.insert(
                path.to_string(),
                CachedScriptAnalysis::from_source(path, &doc.source),
            );
        } else {
            self.graph_cache.remove(path);
        }
    }

    pub fn build_draft_snapshot(&self) -> DraftSnapshot {
        let mut dirty_files = BTreeMap::new();
        for (path, doc) in &self.documents {
            if doc.dirty {
                dirty_files.insert(path.clone(), doc.source.clone());
            }
        }
        for (path, hdoc) in &self.hson_documents {
            if hdoc.dirty {
                dirty_files.insert(path.clone(), hdoc.source.clone());
            }
        }
        let project_metadata = if self.metadata_dirty {
            let mut meta = self.metadata.clone();
            meta.graph_positions = self.scoped_positions.clone();
            Some(meta)
        } else {
            None
        };
        let saved_at = super::workspace::unix_now_secs();
        DraftSnapshot {
            saved_at,
            dirty_files,
            pending_deletes: self.pending_deletes.clone(),
            project_metadata,
        }
    }

    /// Restores recovered drafts from `temp/drafts/` into the in-memory working buffer.
    pub fn apply_recovered_drafts(&mut self) -> usize {
        let Some(snap) = self.pending_recovery_drafts.take() else {
            return 0;
        };
        let count = snap.change_count();
        for (path, src) in snap.dirty_files {
            self.pending_deletes.remove(&path);
            if path.ends_with(".hson") {
                let disk_source = self.read_hson_disk_baseline(&path).unwrap_or_default();
                let mut hdoc = HsonDocument::new(path.clone(), src, disk_source);
                hdoc.dirty = hdoc.source != hdoc.disk_source || !self.root.join(&path).is_file();
                self.hson_documents.insert(path.clone(), hdoc);
                self.sync_hson_psd_overlay_entry(&path);
                continue;
            }
            let disk_source = self
                .documents
                .get(&path)
                .map(|d| d.disk_source.clone())
                .unwrap_or_default();
            let mut doc = ScriptDocument::from_source_lazy(path.clone(), src, true);
            doc.disk_source = disk_source;
            doc.dirty = doc.source != doc.disk_source || !self.root.join(&path).is_file();
            self.documents.insert(path.clone(), doc);
            self.refresh_script_cache(&path);
        }
        for del_path in snap.pending_deletes {
            if del_path != self.startup_script {
                self.documents.remove(&del_path);
                self.graph_cache.remove(&del_path);
                self.open_tabs.retain(|t| t != &del_path);
                self.pending_deletes.insert(del_path);
            }
        }
        if let Some(meta) = snap.project_metadata {
            self.scoped_positions = meta.graph_positions.clone();
            if let Some(root_pos) = self.scoped_positions.get("root") {
                self.node_positions = root_pos.clone();
            }
            self.metadata = meta;
            self.metadata_dirty = true;
        }
        if let Some(active) = self.active_tab.clone() {
            if let Some(doc) = self.documents.get_mut(&active) {
                doc.ensure_parsed();
            } else {
                self.active_tab = self.open_tabs.last().cloned();
            }
        }
        self.rebuild_graph();
        self.mark_draft_dirty();
        self.log_info(format!("Restored {count} unsaved draft change(s) from temp/"));
        self.bump_graph();
        count
    }

    /// Discards recovered drafts from `temp/drafts/` and clears the recovery banner.
    pub fn discard_recovered_drafts(&mut self) {
        self.pending_recovery_drafts = None;
        clear_draft_snapshot(&self.structure.drafts_dir());
        self.log_info("Discarded previous unsaved drafts");
        self.bump();
    }

    /// Builds an in-memory `hiraku_engine::VfsOverlay` containing PSD cache redirects,
    /// unsaved/new scripts, and pending deletions so live preview runs directly against `project/`
    /// with zero disk I/O to `project/`.
    pub fn build_vfs_overlay(&self) -> hiraku_engine::VfsOverlay {
        let mut overlay = self.psd_overlay.clone();
        for (rel, doc) in &self.documents {
            if cfg!(target_arch = "wasm32") || doc.dirty || !self.root.join(rel).is_file() {
                overlay.insert_text(rel, doc.source.clone());
            }
        }
        for (rel, hdoc) in &self.hson_documents {
            if cfg!(target_arch = "wasm32") || hdoc.dirty || !self.root.join(rel).is_file() {
                overlay.insert_text(rel, hdoc.source.clone());
            }
        }
        for rel in &self.pending_deletes {
            overlay.hide_path(rel);
        }
        overlay
    }

    /// Validates that `rel_path` is a safe relative path strictly within `self.root`
    /// (rejecting empty paths, absolute paths, `..` traversal, and out-of-root symlinks).
    pub fn validate_project_rel_path(&self, rel_path: &str) -> Result<String, String> {
        let raw = rel_path.trim();
        if raw.is_empty() {
            return Err("project-relative path cannot be empty".to_string());
        }
        let unified = raw.replace('\\', "/");
        if unified.starts_with('/')
            || Path::new(&unified).is_absolute()
            || (unified.len() >= 2 && unified.as_bytes()[1] == b':')
        {
            return Err(format!("absolute path `{rel_path}` is outside project root"));
        }
        let mut clean_parts = Vec::new();
        for seg in unified.split('/') {
            match seg {
                "" | "." => continue,
                ".." => {
                    return Err(format!(
                        "parent-directory traversal `{rel_path}` is not allowed"
                    ));
                }
                other => clean_parts.push(other),
            }
        }
        if clean_parts.is_empty() {
            return Err(format!("invalid project-relative path `{rel_path}`"));
        }
        let normalized = clean_parts.join("/");

        #[cfg(not(target_arch = "wasm32"))]
        if self.root.exists() {
            let canon_root = fs::canonicalize(&self.root)
                .map_err(|e| format!("failed to canonicalize project root: {e}"))?;
            let candidate = self.root.join(&normalized);
            let mut probe = candidate.as_path();
            while !probe.exists() && fs::symlink_metadata(probe).is_err() {
                let Some(parent) = probe.parent() else {
                    break;
                };
                probe = parent;
            }
            if probe.exists() || fs::symlink_metadata(probe).is_ok() {
                let canon_probe = fs::canonicalize(probe).map_err(|e| {
                    format!("path `{normalized}` failed canonical boundary check: {e}")
                })?;
                if !canon_probe.starts_with(&canon_root) {
                    return Err(format!(
                        "path `{normalized}` resolves outside project root (`{}`)",
                        canon_probe.display()
                    ));
                }
            }
        }

        Ok(normalized)
    }

    fn read_hson_disk_baseline(&self, rel: &str) -> Result<String, String> {
        if !self.hson_overlay_paths.contains(rel)
            && let Some(bytes) = self.psd_overlay.files.get(rel)
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            return Ok(text.to_string());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let full = self.root.join(rel);
            if full.is_file() {
                return fs::read_to_string(&full)
                    .map_err(|e| format!("Failed reading `{}`: {e}", full.display()));
            }
        }
        Err(format!("HSON file `{rel}` not found in project"))
    }

    fn sync_hson_psd_overlay_entry(&mut self, rel: &str) {
        if let Some(hdoc) = self.hson_documents.get(rel) {
            if cfg!(target_arch = "wasm32") || hdoc.dirty || !self.root.join(rel).is_file() {
                self.psd_overlay.insert_text(rel, hdoc.source.clone());
                self.hson_overlay_paths.insert(rel.to_string());
            } else if self.hson_overlay_paths.remove(rel) {
                self.psd_overlay.files.remove(rel);
            }
        }
    }

    /// Reads the latest in-memory or on-disk `.hson` text for `rel_path`, checking
    /// `self.hson_documents` first, then `self.psd_overlay`, then `self.root` on disk.
    pub fn read_hson_text(&self, rel_path: &str) -> Result<String, String> {
        let rel = self.validate_project_rel_path(rel_path)?;
        if let Some(hdoc) = self.hson_documents.get(&rel) {
            return Ok(hdoc.source.clone());
        }
        if let Some(bytes) = self.psd_overlay.files.get(&rel)
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            return Ok(text.to_string());
        }
        self.read_hson_disk_baseline(&rel)
    }

    /// Returns the tracked in-memory [`HsonDocument`] for `rel_path`, if loaded.
    pub fn hson_document(&self, rel_path: &str) -> Option<&HsonDocument> {
        let rel = self.validate_project_rel_path(rel_path).ok()?;
        self.hson_documents.get(&rel)
    }

    fn ensure_hson_document_loaded(&mut self, rel_path: &str) -> Result<String, String> {
        let rel = self.validate_project_rel_path(rel_path)?;
        if !self.hson_documents.contains_key(&rel) {
            let baseline = self.read_hson_text(&rel)?;
            let disk = self
                .read_hson_disk_baseline(&rel)
                .unwrap_or_else(|_| baseline.clone());
            self.hson_documents
                .insert(rel.clone(), HsonDocument::new(rel.clone(), baseline, disk));
        }
        Ok(rel)
    }

    /// Synchronizes an externally edited working copy (such as an open dirty `.hson` tab in
    /// `ScriptEditorState`) into `self.hson_documents` WITHOUT pushing an Undo step, while
    /// preserving the true on-disk `disk_source` baseline for dirty tracking and Save.
    pub fn sync_hson_working_copy(
        &mut self,
        rel_path: &str,
        current_source: &str,
    ) -> Result<(), String> {
        let rel = self.validate_project_rel_path(rel_path)?;
        if let Some(hdoc) = self.hson_documents.get_mut(&rel) {
            if hdoc.source != current_source {
                hdoc.source = current_source.to_string();
                hdoc.source_generation = hdoc.source_generation.wrapping_add(1);
                hdoc.dirty = hdoc.source != hdoc.disk_source;
            }
        } else {
            let disk = self.read_hson_disk_baseline(&rel).unwrap_or_default();
            let mut hdoc = HsonDocument::new(rel.clone(), current_source.to_string(), disk);
            hdoc.dirty = hdoc.source != hdoc.disk_source || !self.root.join(&rel).is_file();
            self.hson_documents.insert(rel.clone(), hdoc);
        }
        self.sync_hson_psd_overlay_entry(&rel);
        Ok(())
    }

    /// Applies an atomic in-memory edit to an `.hson` file (`.stage.hson`, `.char.hson`, etc.)
    /// with full 80-entry Undo/Redo history and VFS overlay synchronization — **never writing
    /// directly to disk until explicit project Save (`save_all_dirty`)**.
    ///
    /// If `base_override` is supplied (e.g. from an open dirty `ScriptEditorState` tab buffer),
    /// `base_override` is synchronized first as the pre-edit Undo snapshot so `Cmd+Z` restores
    /// the user's unsaved tab text rather than clobbering it with stale disk contents.
    pub fn apply_hson_edit(
        &mut self,
        rel_path: &str,
        base_override: Option<&str>,
        next_source: String,
    ) -> Result<bool, String> {
        let rel = if let Some(base) = base_override {
            self.sync_hson_working_copy(rel_path, base)?;
            self.validate_project_rel_path(rel_path)?
        } else {
            self.ensure_hson_document_loaded(rel_path)?
        };
        let in_tx = self.has_active_transaction_for_doc(&rel);
        let changed = self
            .hson_documents
            .get_mut(&rel)
            .is_some_and(|hdoc| hdoc.apply_new_source_with_undo(next_source, !in_tx));
        if !changed {
            return Ok(false);
        }
        self.sync_hson_psd_overlay_entry(&rel);
        if !in_tx {
            self.last_inline_edit_target = None;
            self.record_recent_undo_target(UndoTargetDoc::Hson(rel.clone()));
        }
        self.mark_draft_dirty();
        self.bump();
        Ok(true)
    }

    const MAX_RECENT_UNDO_TARGETS: usize = 256;

    fn record_recent_undo_target(&mut self, target: UndoTargetDoc) {
        self.recent_undo_targets.push(target);
        if self.recent_undo_targets.len() > Self::MAX_RECENT_UNDO_TARGETS {
            let excess = self.recent_undo_targets.len() - Self::MAX_RECENT_UNDO_TARGETS;
            self.recent_undo_targets.drain(..excess);
        }
        self.recent_redo_targets.clear();
    }

    /// Records that `script_path` (active or inactive `.hks` document) just pushed an Undo snapshot,
    /// placing it at the top of [`EditorProject`]'s unified cross-document Undo target stack.
    pub fn record_hks_undo_target(&mut self, script_path: &str) {
        self.last_inline_edit_target = None;
        self.record_recent_undo_target(UndoTargetDoc::Hks(script_path.to_string()));
    }

    /// Alias for [`Self::record_hks_undo_target`]: records an Undo push on `rel_path` (active or
    /// inactive `.hks` script, such as after `doc.apply_new_source(...)` in Gizmo write-back)
    /// onto the unified cross-document Undo stack and clears the Redo target stack.
    pub fn record_hks_undo_push(&mut self, rel_path: &str) {
        self.record_hks_undo_target(rel_path);
    }

    /// Applies a new source string to `script_path` (active or inactive `.hks` document) with
    /// transaction-aware Undo history, unified cross-document Undo target registration, cache/graph
    /// refresh, and monotonic `source_generation` increment.
    pub fn apply_hks_source_edit(&mut self, script_path: &str, next_source: String) -> bool {
        let in_tx = self.has_active_transaction_for_doc(script_path);
        let changed = if let Some(doc) = self.documents.get_mut(script_path) {
            if doc.source == next_source {
                false
            } else {
                doc.apply_new_source_with_undo(next_source, !in_tx);
                if self.active_tab.as_deref() == Some(script_path)
                    && let Some(sel) = self.selected_command
                    && sel >= doc.commands.len()
                {
                    self.selected_command =
                        (!doc.commands.is_empty()).then_some(doc.commands.len() - 1);
                }
                true
            }
        } else {
            false
        };
        if !changed {
            return false;
        }
        if !in_tx {
            self.last_inline_edit_target = None;
            self.record_recent_undo_target(UndoTargetDoc::Hks(script_path.to_string()));
        }
        self.refresh_script_cache(script_path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.bump();
        true
    }

    /// Monotonically increments `source_generation` for `rel_path` (`.hks` or `.hson`),
    /// ensuring same-length direct buffer edits invalidate per-document AST/index caches.
    pub fn bump_doc_source_generation(&mut self, rel_path: &str) {
        if let Some(doc) = self.documents.get_mut(rel_path) {
            doc.source_generation = doc.source_generation.wrapping_add(1);
            return;
        }
        if let Ok(rel) = self.validate_project_rel_path(rel_path)
            && let Some(hdoc) = self.hson_documents.get_mut(&rel)
        {
            hdoc.source_generation = hdoc.source_generation.wrapping_add(1);
        }
    }

    /// Undoes the most recent in-memory edit on `rel_path` in `self.hson_documents`.
    pub fn undo_hson(&mut self, rel_path: &str) -> bool {
        let Ok(rel) = self.validate_project_rel_path(rel_path) else {
            return false;
        };
        if self.has_active_transaction_for_doc(&rel) {
            self.commit_any_active_edit_transaction();
        }
        let changed = self
            .hson_documents
            .get_mut(&rel)
            .is_some_and(HsonDocument::undo);
        if changed {
            self.sync_hson_psd_overlay_entry(&rel);
            self.mark_draft_dirty();
            self.log_info(format!("Undo in {rel}"));
            self.bump();
        }
        changed
    }

    /// Redoes the most recently undone in-memory edit on `rel_path` in `self.hson_documents`.
    pub fn redo_hson(&mut self, rel_path: &str) -> bool {
        let Ok(rel) = self.validate_project_rel_path(rel_path) else {
            return false;
        };
        let changed = self
            .hson_documents
            .get_mut(&rel)
            .is_some_and(HsonDocument::redo);
        if changed {
            self.sync_hson_psd_overlay_entry(&rel);
            self.mark_draft_dirty();
            self.log_info(format!("Redo in {rel}"));
            self.bump();
        }
        changed
    }

    /// Marks `rel_path` in `self.hson_documents` as saved on disk with `saved_source`
    /// (used when `ScriptEditorState::save_dirty_hson_buffers` flushes an open `.hson` tab).
    pub fn mark_hson_saved(&mut self, rel_path: &str, saved_source: &str) {
        let Ok(rel) = self.validate_project_rel_path(rel_path) else {
            return;
        };
        if let Some(hdoc) = self.hson_documents.get_mut(&rel) {
            if hdoc.source != saved_source {
                hdoc.source = saved_source.to_string();
                hdoc.source_generation = hdoc.source_generation.wrapping_add(1);
            }
            hdoc.disk_source = saved_source.to_string();
            hdoc.dirty = false;
            self.sync_hson_psd_overlay_entry(&rel);
        }
    }

    // -----------------------------------------------------------------------
    // First-Class Atomic Edit / Scrub Transactions (§7.3 & §6.1)
    // -----------------------------------------------------------------------

    /// Returns `true` when an edit transaction matching `(self.workspace_root, doc_path, transaction_id)` is active.
    pub fn is_edit_transaction_active(&self, doc_path: &str, transaction_id: &str) -> bool {
        self.active_edit_transaction.as_ref().is_some_and(|tx| {
            tx.key.workspace_root == self.workspace_root
                && tx.key.doc_path == doc_path
                && tx.key.transaction_id == transaction_id
        })
    }

    /// Returns `true` when any edit transaction on `doc_path` is currently active for `self.workspace_root`.
    pub fn has_active_transaction_for_doc(&self, doc_path: &str) -> bool {
        self.active_edit_transaction.as_ref().is_some_and(|tx| {
            tx.key.workspace_root == self.workspace_root && tx.key.doc_path == doc_path
        })
    }

    /// Finalizes any currently open edit transaction (committing one Undo entry if its document
    /// changed, or dropping stale transactions from a different workspace).
    pub fn commit_any_active_edit_transaction(&mut self) -> bool {
        let Some((doc_path, tx_id, same_ws)) = self.active_edit_transaction.as_ref().map(|tx| {
            (
                tx.key.doc_path.clone(),
                tx.key.transaction_id.clone(),
                tx.key.workspace_root == self.workspace_root,
            )
        }) else {
            return false;
        };
        if !same_ws {
            self.active_edit_transaction = None;
            return false;
        }
        self.commit_edit_transaction(&doc_path, &tx_id)
    }

    /// Begins (or continues if already active with the exact same key) an atomic edit/scrub
    /// transaction scoped by `(self.workspace_root, doc_path, transaction_id)`.
    ///
    /// Snapshots `original_source` **without** pushing onto `undo_stack` yet, guaranteeing zero
    /// history eviction during multi-frame drags even when `undo_stack.len() == 80`.
    pub fn begin_edit_transaction(&mut self, doc_path: &str, transaction_id: &str) -> bool {
        if self.is_edit_transaction_active(doc_path, transaction_id) {
            return true;
        }
        self.commit_any_active_edit_transaction();

        if doc_path.ends_with(".hson") {
            let Ok(rel) = self.ensure_hson_document_loaded(doc_path) else {
                return false;
            };
            let Some(hdoc) = self.hson_documents.get(&rel) else {
                return false;
            };
            self.active_edit_transaction = Some(EditTransaction {
                key: EditTransactionKey {
                    workspace_root: self.workspace_root.clone(),
                    doc_path: rel,
                    transaction_id: transaction_id.to_string(),
                },
                original_source: hdoc.source.clone(),
                original_dirty: hdoc.dirty,
                is_hson: true,
            });
            return true;
        }

        let Some(doc) = self.documents.get(doc_path) else {
            return false;
        };
        let original_source = doc.source.clone();
        let original_dirty = doc.dirty;
        self.last_inline_edit_target = None;
        self.active_edit_transaction = Some(EditTransaction {
            key: EditTransactionKey {
                workspace_root: self.workspace_root.clone(),
                doc_path: doc_path.to_string(),
                transaction_id: transaction_id.to_string(),
            },
            original_source,
            original_dirty,
            is_hson: false,
        });
        true
    }

    /// Updates live `doc.source`, dirty state, and project revisions inside an active transaction
    /// **without** touching `undo_stack` or `redo_stack`.
    pub fn preview_transaction_source(
        &mut self,
        doc_path: &str,
        transaction_id: &str,
        next_source: String,
    ) -> bool {
        if !self.begin_edit_transaction(doc_path, transaction_id) {
            return false;
        }
        if doc_path.ends_with(".hson") {
            let Ok(rel) = self.validate_project_rel_path(doc_path) else {
                return false;
            };
            let changed = self
                .hson_documents
                .get_mut(&rel)
                .is_some_and(|hdoc| hdoc.apply_new_source_with_undo(next_source, false));
            if changed {
                self.sync_hson_psd_overlay_entry(&rel);
                self.mark_draft_dirty();
                self.bump();
            }
            return changed;
        }

        let changed = if let Some(doc) = self.documents.get_mut(doc_path) {
            if doc.source == next_source {
                false
            } else {
                doc.source = next_source;
                doc.source_generation = doc.source_generation.wrapping_add(1);
                doc.dirty = doc.source != doc.disk_source;
                doc.ui_export_fns = detect_ui_export_fns(&doc.source);
                doc.is_ui_script = !doc.ui_export_fns.is_empty();
                if !doc.is_ui_script && doc.parsed {
                    let (commands, parse_error) = parse_command_list(&doc.source);
                    doc.task_analysis = analyze_task_bindings(&commands);
                    doc.commands = commands;
                    doc.parse_error = parse_error;
                } else {
                    doc.parsed = false;
                }
                true
            }
        } else {
            false
        };
        if changed {
            self.refresh_script_cache(doc_path);
            self.mark_draft_dirty();
            self.bump();
        }
        changed
    }

    /// Commits an active edit transaction, pushing `original_source` onto `undo_stack` **once**
    /// (enforcing [`MAX_DOCUMENT_UNDO_ENTRIES`] once at commit time) and clearing `redo_stack`
    /// only when `doc.source != original_source`.
    pub fn commit_edit_transaction(&mut self, doc_path: &str, transaction_id: &str) -> bool {
        let normalized_doc = if doc_path.ends_with(".hson") {
            self.validate_project_rel_path(doc_path)
                .unwrap_or_else(|_| doc_path.to_string())
        } else {
            doc_path.to_string()
        };
        if !self.is_edit_transaction_active(&normalized_doc, transaction_id) {
            return false;
        }
        let Some(tx) = self.active_edit_transaction.take() else {
            return false;
        };
        if tx.is_hson {
            let Some(hdoc) = self.hson_documents.get_mut(&tx.key.doc_path) else {
                return false;
            };
            if hdoc.source != tx.original_source {
                push_bounded_undo(&mut hdoc.undo_stack, tx.original_source);
                hdoc.redo_stack.clear();
                hdoc.dirty = hdoc.source != hdoc.disk_source;
                self.sync_hson_psd_overlay_entry(&tx.key.doc_path);
                self.last_inline_edit_target = None;
                self.record_recent_undo_target(UndoTargetDoc::Hson(tx.key.doc_path));
                return true;
            }
            hdoc.dirty = tx.original_dirty;
            self.sync_hson_psd_overlay_entry(&tx.key.doc_path);
            return false;
        }

        let Some(doc) = self.documents.get_mut(&tx.key.doc_path) else {
            return false;
        };
        if doc.source != tx.original_source {
            push_bounded_undo(&mut doc.undo_stack, tx.original_source);
            doc.redo_stack.clear();
            doc.dirty = doc.source != doc.disk_source;
            self.last_inline_edit_target = None;
            self.record_recent_undo_target(UndoTargetDoc::Hks(tx.key.doc_path));
            return true;
        }
        doc.dirty = tx.original_dirty;
        false
    }

    /// Cancels an active edit transaction, restoring `original_source` and `original_dirty` cleanly
    /// with zero Undo or Redo stack pollution.
    pub fn cancel_edit_transaction(&mut self, doc_path: &str, transaction_id: &str) -> bool {
        let normalized_doc = if doc_path.ends_with(".hson") {
            self.validate_project_rel_path(doc_path)
                .unwrap_or_else(|_| doc_path.to_string())
        } else {
            doc_path.to_string()
        };
        if !self.is_edit_transaction_active(&normalized_doc, transaction_id) {
            return false;
        }
        let Some(tx) = self.active_edit_transaction.take() else {
            return false;
        };
        if tx.is_hson {
            let mut reverted = false;
            if let Some(hdoc) = self.hson_documents.get_mut(&tx.key.doc_path) {
                if hdoc.source != tx.original_source {
                    hdoc.source = tx.original_source;
                    hdoc.source_generation = hdoc.source_generation.wrapping_add(1);
                    reverted = true;
                }
                hdoc.dirty = tx.original_dirty;
            }
            self.sync_hson_psd_overlay_entry(&tx.key.doc_path);
            if reverted {
                self.mark_draft_dirty();
                self.bump();
            }
            return reverted;
        }

        let mut reverted = false;
        if let Some(doc) = self.documents.get_mut(&tx.key.doc_path) {
            if doc.source != tx.original_source {
                doc.source = tx.original_source;
                doc.source_generation = doc.source_generation.wrapping_add(1);
                doc.ui_export_fns = detect_ui_export_fns(&doc.source);
                doc.is_ui_script = !doc.ui_export_fns.is_empty();
                if !doc.is_ui_script && doc.parsed {
                    let (commands, parse_error) = parse_command_list(&doc.source);
                    doc.task_analysis = analyze_task_bindings(&commands);
                    doc.commands = commands;
                    doc.parse_error = parse_error;
                } else {
                    doc.parsed = false;
                }
                reverted = true;
            }
            doc.dirty = tx.original_dirty;
        }
        if reverted {
            self.refresh_script_cache(&tx.key.doc_path);
            self.mark_draft_dirty();
            self.bump();
        }
        reverted
    }

    pub fn open_script(&mut self, path: &str) {
        self.commit_any_active_edit_transaction();
        let switching_tabs = self.active_tab.as_deref() != Some(path);
        let Some(doc) = self.documents.get_mut(path) else {
            return;
        };
        if switching_tabs {
            self.last_inline_edit_target = None;
        }
        doc.ensure_parsed();
        let initial_cmd = doc
            .commands
            .iter()
            .find(|c| c.indent == 0 && c.kind != super::CommandKind::Declaration)
            .map(|c| c.id)
            .or_else(|| (!doc.commands.is_empty()).then_some(0));
        if !self.open_tabs.iter().any(|p| p == path) {
            self.open_tabs.push(path.to_string());
        }
        self.active_tab = Some(path.to_string());
        self.selected_command = initial_cmd;
        self.selected_graph_node = match &self.graph_scope {
            GraphScope::Root => self.graph.node_for_script(path).map(ToString::to_string),
            GraphScope::Folder(_) => Some(path.to_string()),
            GraphScope::Script(scope_path) if scope_path == path => {
                self.selected_graph_node.clone()
            }
            GraphScope::Script(_) => self.selected_graph_node.clone(),
        };
        self.session_dirty = true;
        self.bump();
    }

    pub fn close_tab(&mut self, path: &str) {
        let Some(pos) = self.open_tabs.iter().position(|p| p == path) else {
            return;
        };
        if self.open_tabs.len() <= 1 {
            return;
        }
        self.open_tabs.remove(pos);
        if self.active_tab.as_deref() == Some(path) {
            let next_idx = pos.min(self.open_tabs.len().saturating_sub(1));
            self.active_tab = self.open_tabs.get(next_idx).cloned();
            if let Some(doc) = self.active_doc_mut() {
                doc.ensure_parsed();
            }
            self.selected_command = self
                .active_doc()
                .and_then(|d| (!d.commands.is_empty()).then_some(0));
        }
        self.session_dirty = true;
        self.bump();
    }

    pub fn select_command(&mut self, idx: Option<usize>) {
        self.selected_command = idx;
        self.bump_selection();
    }

    pub fn select_graph_node(&mut self, node_id: Option<String>) {
        self.selected_graph_node = node_id;
        self.bump_selection();
    }

    pub fn enter_folder_scope(&mut self, folder: String) {
        self.log_info(format!("Opened folder: Home > {folder}"));
        if self
            .active_tab
            .as_deref()
            .is_some_and(|p| nested_story_folder(p).as_deref() == Some(folder.as_str()))
        {
            self.selected_graph_node = self.active_tab.clone();
        } else {
            self.selected_graph_node = None;
        }
        self.graph_scope = GraphScope::Folder(folder);
        self.session_dirty = true;
        self.bump_graph();
    }

    /// Returns true if `path` is a loaded UI component script (`global fn ... -> UiNode`).
    pub fn is_ui_script(&self, path: &str) -> bool {
        self.documents.get(path).is_some_and(|d| d.is_ui_script)
    }

    pub fn enter_script_scope(&mut self, path: String) {
        if !self.documents.contains_key(&path) || self.is_ui_script(&path) {
            return;
        }
        self.open_script(&path);
        let name = display_script_name(&path);
        if let Some(folder) = nested_story_folder(&path) {
            self.log_info(format!("Script CFG: Home > {folder} > {name}"));
        } else {
            self.log_info(format!("Script CFG: Home > {name}"));
        }
        self.selected_graph_node = None;
        self.graph_scope = GraphScope::Script(path);
        self.session_dirty = true;
        self.bump_graph();
    }

    /// Steps up one level in the 3-level Story Graph hierarchy (`Script -> Folder -> Root`).
    pub fn step_up_graph_scope(&mut self) -> bool {
        match self.graph_scope.clone() {
            GraphScope::Root => false,
            GraphScope::Folder(_) => {
                self.graph_scope = GraphScope::Root;
                self.session_dirty = true;
                self.log_info("Graph scope: Home");
                self.bump_graph();
                true
            }
            GraphScope::Script(path) => {
                if let Some(folder) = nested_story_folder(&path) {
                    self.log_info(format!("Graph scope: Home > {folder}"));
                    self.graph_scope = GraphScope::Folder(folder);
                } else {
                    self.log_info("Graph scope: Home");
                    self.graph_scope = GraphScope::Root;
                }
                self.session_dirty = true;
                self.bump_graph();
                true
            }
        }
    }

    /// Selects the first command covering `line` in `script_path` and requests Command List auto-scroll.
    pub fn jump_to_script_line(&mut self, script_path: &str, line: usize) {
        if self.active_tab.as_deref() != Some(script_path) {
            self.open_script(script_path);
        }
        if let Some(doc) = self.documents.get(script_path) {
            let best = doc
                .commands
                .iter()
                .find(|c| c.line >= line)
                .or_else(|| doc.commands.iter().filter(|c| c.line <= line).max_by_key(|c| c.line))
                .or_else(|| doc.commands.first());
            if let Some(cmd) = best {
                self.selected_command = Some(cmd.id);
                self.pending_scroll_to_command = Some(cmd.id);
                self.bump();
            }
        }
    }

    /// Selects and scrolls Command List to the exact command covering a live runtime `line`
    /// (matching the playing-row highlighter's `c.line <= line` max-by-line lookup).
    pub fn jump_to_playing_line(&mut self, script_path: &str, line: usize) {
        if self.active_tab.as_deref() != Some(script_path) {
            self.open_script(script_path);
        }
        if let Some(doc) = self.documents.get(script_path) {
            let best = doc
                .commands
                .iter()
                .filter(|c| c.line <= line)
                .max_by_key(|c| c.line)
                .or_else(|| doc.commands.iter().find(|c| c.line >= line))
                .or_else(|| doc.commands.first());
            if let Some(cmd) = best {
                self.selected_command = Some(cmd.id);
                self.pending_scroll_to_command = Some(cmd.id);
                self.bump();
            }
        }
    }

    /// Applies an Inspector edit directly to the active in-memory `.hks` document
    /// without blocking on disk I/O (debounced async write persists to `temp/drafts/`).
    pub fn apply_inspector_edit_and_save(&mut self, fields: CommandFields) -> bool {
        let Some(path) = self.active_tab.clone() else {
            return false;
        };
        let Some(cmd_idx) = self.selected_command else {
            return false;
        };
        let replacement = {
            let Some(doc) = self.documents.get(&path) else {
                return false;
            };
            let Some(item) = doc.commands.get(cmd_idx) else {
                return false;
            };
            super::command_list::render_command_replacement(&doc.source, item, &fields)
        };
        let Some(replacement) = replacement else {
            return false;
        };

        let is_non_structural = matches!(
            fields,
            CommandFields::Dialogue { .. }
                | CommandFields::Background { .. }
                | CommandFields::Character { .. }
                | CommandFields::Audio { .. }
                | CommandFields::AudioStop { .. }
                | CommandFields::Wait { .. }
                | CommandFields::Assign { .. }
                | CommandFields::Variable { .. }
                | CommandFields::Invoke(_)
        );

        let in_tx = self.has_active_transaction_for_doc(&path);

        // Fast surgical path for non-structural single-command Inspector edits:
        // avoids reparsing the entire script, coalesces rapid typing into one undo step,
        // and lets CommandList update ONLY the single edited row's summary text in-place!
        if is_non_structural {
            let coalesce_undo = in_tx
                || self
                    .last_inline_edit_target
                    .as_ref()
                    .is_some_and(|(p, idx)| p == &path && *idx == cmd_idx);
            let was_dirty = self.documents.get(&path).is_some_and(|d| d.dirty);
            if let Some(doc) = self.documents.get_mut(&path) {
                match doc.try_patch_single_command_in_place(cmd_idx, &replacement, coalesce_undo) {
                    Ok(false) => return false,
                    Ok(true) => {
                        let now_dirty = doc.dirty;
                        if !coalesce_undo {
                            self.record_recent_undo_target(UndoTargetDoc::Hks(path.clone()));
                        }
                        if !in_tx {
                            self.last_inline_edit_target = Some((path.clone(), cmd_idx));
                        }
                        self.mark_draft_dirty();
                        self.revision = self.revision.wrapping_add(1);
                        if was_dirty != now_dirty {
                            self.content_revision = self.content_revision.wrapping_add(1);
                        }
                        return true;
                    }
                    Err(()) => {
                        // Fall through to full reparse when multi-line or kind-changing.
                    }
                }
            }
        }

        let next_source = {
            let Some(doc) = self.documents.get(&path) else {
                return false;
            };
            let Some(item) = doc.commands.get(cmd_idx) else {
                return false;
            };
            let mut out = String::with_capacity(doc.source.len() + replacement.len());
            out.push_str(&doc.source[..item.span.start]);
            out.push_str(&replacement);
            out.push_str(&doc.source[item.span.end..]);
            out
        };
        if let Some(doc) = self.documents.get_mut(&path) {
            if doc.source == next_source {
                return false;
            }
            doc.apply_new_source_with_undo(next_source, !in_tx);
            let max_idx = doc.commands.len().saturating_sub(1);
            self.selected_command = (!doc.commands.is_empty()).then_some(cmd_idx.min(max_idx));
        }
        if !in_tx {
            self.last_inline_edit_target = None;
            self.record_recent_undo_target(UndoTargetDoc::Hks(path.clone()));
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        let affects_graph = matches!(
            fields,
            CommandFields::Navigate { .. }
                | CommandFields::Choice { .. }
                | CommandFields::ChoiceOption { .. }
                | CommandFields::If { .. }
                | CommandFields::Else
                | CommandFields::While { .. }
                | CommandFields::Raw { .. }
                | CommandFields::Comment { .. }
        ) || matches!(
            &fields,
            CommandFields::FluentCall { builder_type, modifiers, .. }
                if builder_type.starts_with("Countdown")
                    || modifiers.iter().any(|m| m.method == "onExpire")
        );
        if affects_graph {
            self.rebuild_graph();
        } else if matches!(&self.graph_scope, GraphScope::Script(p) if p == &path) {
            // Keep Level-3 Basic Block preview lines & line ranges live while editing.
            self.graph_revision = self.graph_revision.wrapping_add(1);
        }
        self.bump();
        true
    }

    /// Applies a minimal [`super::command_list::EditPlan`] (`SourcePatch` byte ranges) to the
    /// active `.hks` document, preserving surrounding trivia, annotations, and undo coalescing.
    pub fn apply_edit_plan_and_save(&mut self, plan: &super::command_list::EditPlan) -> bool {
        if plan.is_empty() {
            return false;
        }
        let Some(path) = self.active_tab.clone() else {
            return false;
        };
        let cmd_idx = self.selected_command;
        let next_source = {
            let Some(doc) = self.documents.get(&path) else {
                return false;
            };
            let Ok(applied) = plan.apply(&doc.source) else {
                return false;
            };
            if applied == doc.source {
                return false;
            }
            applied
        };
        let in_tx = self.has_active_transaction_for_doc(&path);
        let coalesce_undo = in_tx
            || cmd_idx.is_some_and(|idx| {
                self.last_inline_edit_target
                    .as_ref()
                    .is_some_and(|(p, prev)| p == &path && *prev == idx)
            });
        let was_dirty = self.documents.get(&path).is_some_and(|d| d.dirty);
        if let Some(idx) = cmd_idx
            && let Some(doc) = self.documents.get_mut(&path)
            && let Some(item) = doc.commands.get(idx).cloned()
            && item.span.end <= doc.source.len()
        {
            let inside = plan
                .patches
                .iter()
                .all(|p| p.range.start >= item.span.start && p.range.end <= item.span.end);
            if inside {
                let delta = next_source.len() as isize - doc.source.len() as isize;
                let new_end = (item.span.end as isize + delta) as usize;
                if new_end >= item.span.start
                    && new_end <= next_source.len()
                    && next_source.is_char_boundary(new_end)
                {
                    let replacement = &next_source[item.span.start..new_end];
                    if let Ok(applied) =
                        doc.try_patch_single_command_in_place(idx, replacement, coalesce_undo)
                    {
                        if !applied {
                            return false;
                        }
                        let now_dirty = doc.dirty;
                        if !coalesce_undo {
                            self.record_recent_undo_target(UndoTargetDoc::Hks(path.clone()));
                        }
                        if !in_tx {
                            self.last_inline_edit_target = Some((path, idx));
                        }
                        self.mark_draft_dirty();
                        self.revision = self.revision.wrapping_add(1);
                        if was_dirty != now_dirty {
                            self.content_revision = self.content_revision.wrapping_add(1);
                        }
                        return true;
                    }
                }
            }
        }
        if let Some(doc) = self.documents.get_mut(&path) {
            doc.apply_new_source_with_undo(next_source, !in_tx);
            if let Some(idx) = cmd_idx {
                let max_idx = doc.commands.len().saturating_sub(1);
                self.selected_command = (!doc.commands.is_empty()).then_some(idx.min(max_idx));
            }
        }
        if !in_tx {
            self.last_inline_edit_target = None;
            self.record_recent_undo_target(UndoTargetDoc::Hks(path.clone()));
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.bump();
        true
    }

    pub fn replace_active_source(&mut self, next_source: String) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            if let Some(sel) = self.selected_command
                && sel >= doc.commands.len()
            {
                self.selected_command = (!doc.commands.is_empty()).then_some(doc.commands.len() - 1);
            }
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.bump();
    }

    fn apply_default_asset_placeholders(&self, mut src: String, preset: NewCommandPreset) -> String {
        if preset == NewCommandPreset::Background
            && let Some(bg_id) = self.assets.default_background_id()
        {
            let escaped = bg_id.replace('\\', "\\\\").replace('"', "\\\"");
            src = src.replacen("bg(\"bg/default\")", &format!("bg(\"{escaped}\")"), 1);
        }
        if preset == NewCommandPreset::Character
            && let Some((char_id, pose_opt)) = self
                .assets
                .engine_catalog
                .characters
                .first()
                .map(|c| {
                    let pose = c
                        .poses
                        .iter()
                        .find(|p| p.eq_ignore_ascii_case("default"))
                        .or_else(|| c.poses.iter().find(|p| !p.starts_with("clear/")))
                        .cloned();
                    (c.id.clone(), pose)
                })
        {
            let c_esc = char_id.replace('\\', "\\\\").replace('"', "\\\"");
            let replacement = if let Some(pose) = pose_opt {
                let p_esc = pose.replace('\\', "\\\\").replace('"', "\\\"");
                format!("char(\"{c_esc}\").pose(\"{p_esc}\")")
            } else {
                format!("char(\"{c_esc}\")")
            };
            src = src.replacen("char(\"Hero\").pose(\"neutral\")", &replacement, 1);
        }
        if preset == NewCommandPreset::Audio
            && let Some(bgm_id) = self.assets.engine_catalog.music.first().map(|m| m.id.clone())
        {
            let escaped = bgm_id.replace('\\', "\\\\").replace('"', "\\\"");
            src = src.replacen("bgm(\"theme\")", &format!("bgm(\"{escaped}\")"), 1);
        }
        src
    }

    /// Appends a new command at the very bottom (top-level) of the active script
    /// regardless of current selection, selects the newly appended command, and scrolls to it.
    pub fn append_command(&mut self, preset: NewCommandPreset) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let (next_source, old_len) = {
            let Some(doc) = self.documents.get(&path) else {
                return;
            };
            let src = insert_command_after(&doc.source, None, preset);
            (self.apply_default_asset_placeholders(src, preset), doc.commands.len())
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            let next_sel = old_len.min(doc.commands.len().saturating_sub(1));
            self.selected_command = (!doc.commands.is_empty()).then_some(next_sel);
            self.pending_scroll_to_command = self.selected_command;
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!("Appended {} command", preset.label()));
        self.bump();
    }

    pub fn insert_command(&mut self, preset: NewCommandPreset) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let sel = self.selected_command;
        // If a `ChoiceOption` header is currently selected, inserting any command adds it
        // cleanly INSIDE that option's `{ ... }` body rather than breaking `choice { ... }` syntax.
        if let Some(sel_idx) = sel
            && let Some(doc) = self.documents.get(&path)
            && doc
                .commands
                .get(sel_idx)
                .is_some_and(|c| c.kind == super::CommandKind::ChoiceOption)
        {
            self.insert_command_inside_selected_block(preset);
            return;
        }
        let (next_source, target_sel_after_insert) = {
            let Some(doc) = self.documents.get(&path) else {
                return;
            };
            let after = sel.and_then(|i| doc.commands.get(i));
            let target_sel = sel.map(|i| super::command_subtree_end(&doc.commands, i));
            let src = insert_command_after(&doc.source, after, preset);
            (self.apply_default_asset_placeholders(src, preset), target_sel)
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            let next_sel = target_sel_after_insert
                .map(|i| i.min(doc.commands.len().saturating_sub(1)))
                .unwrap_or_else(|| doc.commands.len().saturating_sub(1));
            self.selected_command = (!doc.commands.is_empty()).then_some(next_sel);
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!("Inserted {} command", preset.label()));
        self.bump();
    }

    /// Binds a UI `.hks` component screen to a Hiraku UI role (`.title`, `.dialogue`, `.choice`, etc.)
    /// inside `startup.hks`. For `.title`, also wires the title-screen launcher loop before the
    /// first `story.goto(...)` when `startup.hks` does not yet call `ui.open(...)` for the title.
    pub fn bind_ui_screen_in_startup(&mut self, ui_path: &str, role: &str) -> bool {
        let Some(current_src) = self.documents.get("startup.hks").map(|d| d.source.clone()) else {
            self.log_error("startup.hks not found in project");
            return false;
        };
        let fn_name = self
            .documents
            .get(ui_path)
            .and_then(|d| hiraku_script::parse_program(&d.source).ok())
            .and_then(|p| hiraku_ui::exported_ui_functions(&p).into_iter().next())
            .unwrap_or_else(|| role.to_string());
        let mod_ref = Self::format_relative_script_target("startup.hks", ui_path);
        let fn_ref = format!("{mod_ref}.{fn_name}");
        let binding_line = format!("ui.set(.{role}, {fn_ref})");
        let mut lines: Vec<String> = current_src.lines().map(ToString::to_string).collect();
        let role_prefix = format!("ui.set(.{role},");
        if let Some(idx) = lines.iter().position(|l| l.trim_start().starts_with(&role_prefix)) {
            lines[idx] = binding_line;
        } else {
            let insert_at = lines
                .iter()
                .rposition(|l| l.trim_start().starts_with("ui.set("))
                .map(|i| i + 1)
                .unwrap_or_else(|| {
                    lines
                        .iter()
                        .position(|l| !l.trim_start().starts_with("//") && !l.trim().is_empty())
                        .unwrap_or(0)
                });
            lines.insert(insert_at, binding_line);
        }

        let any_doc_opens_title = self
            .documents
            .values()
            .any(|d| d.source.contains("ui.open(.title") || d.source.contains(&format!("ui.open({fn_ref}")));
        if role == "title" && !any_doc_opens_title {
            // Wrap the first top-level `story.goto(...)` inside a clean title menu loop.
            if let Some(goto_idx) = lines
                .iter()
                .position(|l| l.trim_start().starts_with("story.goto("))
            {
                let goto_stmt = lines.remove(goto_idx).trim().to_string();
                let block = vec![
                    "while true {".to_string(),
                    format!("    let action = ui.open({fn_ref})"),
                    "    if action == \"newGame\" {".to_string(),
                    format!("        {goto_stmt}"),
                    "    }".to_string(),
                    "}".to_string(),
                ];
                for (offset, l) in block.into_iter().enumerate() {
                    lines.insert(goto_idx + offset, l);
                }
            }
        }

        let mut next = lines.join("\n");
        next.push('\n');
        self.update_raw_source("startup.hks", next);
        self.log_info(format!("Bound `.{role}` -> `{fn_ref}` in startup.hks"));
        true
    }

    pub fn add_option_to_selected_choice(&mut self) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let Some(sel) = self.selected_command else {
            return;
        };
        let next_source = {
            let Some(doc) = self.documents.get(&path) else {
                return;
            };
            insert_option_into_choice(&doc.source, &doc.commands, sel)
        };
        let Some(next_source) = next_source else {
            return;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            // Select the newly appended ChoiceOption.
            if let Some(new_opt) = doc
                .commands
                .iter()
                .rev()
                .find(|c| c.kind == super::CommandKind::ChoiceOption)
            {
                self.selected_command = Some(new_opt.id);
            }
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info("Added choice option");
        self.bump();
    }

    pub fn add_else_to_selected_if(&mut self) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let Some(sel) = self.selected_command else {
            return;
        };
        let next_source = {
            let Some(doc) = self.documents.get(&path) else {
                return;
            };
            let Some(item) = doc.commands.get(sel) else {
                return;
            };
            insert_else_into_if(&doc.source, item)
        };
        let Some(next_source) = next_source else {
            return;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            if let Some(else_cmd) = doc
                .commands
                .iter()
                .skip(sel + 1)
                .find(|c| c.fields == CommandFields::Else)
            {
                self.selected_command = Some(else_cmd.id);
            }
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info("Added else branch");
        self.bump();
    }

    pub fn insert_command_inside_selected_block(&mut self, preset: NewCommandPreset) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let Some(sel) = self.selected_command else {
            return;
        };
        let (next_source, target_sel) = {
            let Some(doc) = self.documents.get(&path) else {
                return;
            };
            let Some(item) = doc.commands.get(sel) else {
                return;
            };
            let Some(src) = insert_command_into_block(&doc.source, item, preset) else {
                return;
            };
            (src, super::command_subtree_end(&doc.commands, sel))
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            let next_sel = target_sel.min(doc.commands.len().saturating_sub(1));
            self.selected_command = (!doc.commands.is_empty()).then_some(next_sel);
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!("Added {} inside block", preset.label()));
        self.bump();
    }

    /// Splits the selected async command (`par`/`seq`/fluent/action) into a named task handle
    /// (`let task_N = ...`) plus a trailing `task_N.await()` line so the user can drag the await
    /// row down for deferred synchronization.
    pub fn split_selected_command_to_deferred_await(&mut self) -> bool {
        let Some(path) = self.active_tab.clone() else {
            return false;
        };
        let Some(sel) = self.selected_command else {
            return false;
        };
        let result = {
            let Some(doc) = self.documents.get(&path) else {
                return false;
            };
            let Some(item) = doc.commands.get(sel) else {
                return false;
            };
            let handle = super::next_unique_task_handle(&doc.source, "task");
            super::split_command_to_deferred_await(&doc.source, item, &handle)
                .map(|src| (src, handle))
        };
        let Some((next_source, handle)) = result else {
            return false;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            self.selected_command = doc
                .commands
                .iter()
                .find(|c| {
                    matches!(
                        &c.fields,
                        CommandFields::AwaitTask { handle: h, .. } if h == &handle
                    )
                })
                .map(|c| c.id)
                .or(Some(sel.min(doc.commands.len().saturating_sub(1))));
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!("Split deferred await `{handle}`"));
        self.bump();
        true
    }

    pub fn delete_selected_command(&mut self) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let Some(sel) = self.selected_command else {
            return;
        };
        let next_source = {
            let Some(doc) = self.documents.get(&path) else {
                return;
            };
            let Some(item) = doc.commands.get(sel) else {
                return;
            };
            delete_command(&doc.source, item)
        };
        let Some(next_source) = next_source else {
            return;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            self.selected_command = (!doc.commands.is_empty())
                .then_some(sel.min(doc.commands.len().saturating_sub(1)));
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info("Deleted command");
        self.bump();
    }

    pub fn duplicate_selected_command(&mut self) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let Some(sel) = self.selected_command else {
            return;
        };
        let next_source = {
            let Some(doc) = self.documents.get(&path) else {
                return;
            };
            let Some(item) = doc.commands.get(sel) else {
                return;
            };
            let line_start = doc.source[..item.span.start]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            let line_end = doc.source[item.span.end..]
                .find('\n')
                .map(|off| item.span.end + off)
                .unwrap_or(doc.source.len());
            let snippet = &doc.source[line_start..line_end];
            let mut out = String::with_capacity(doc.source.len() + snippet.len() + 2);
            out.push_str(&doc.source[..line_end]);
            out.push('\n');
            out.push_str(snippet);
            out.push_str(&doc.source[line_end..]);
            out
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            let next_sel = (sel + 1).min(doc.commands.len().saturating_sub(1));
            self.selected_command = (!doc.commands.is_empty()).then_some(next_sel);
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info("Duplicated command");
        self.bump();
    }

    pub fn focus_playing(&mut self, script: &str, line: Option<usize>) {
        if !self.documents.contains_key(script) {
            return;
        }
        self.open_script(script);
        if let Some(target_line) = line
            && let Some(doc) = self.documents.get(script)
        {
            // Find the exact line match, or closest command at or before `target_line`.
            let best = doc
                .commands
                .iter()
                .filter(|c| c.line <= target_line)
                .max_by_key(|c| c.line)
                .or_else(|| doc.commands.first());
            if let Some(cmd) = best {
                self.selected_command = Some(cmd.id);
            }
        }
        if let Some(node_id) = self.graph.node_for_script(script).map(ToString::to_string) {
            self.selected_graph_node = Some(node_id);
        }
        self.log_info(match line {
            Some(l) => format!("Focused {script}:{l}"),
            None => format!("Focused {script}"),
        });
        self.bump();
    }

    pub fn search_project(&self, query: &str, limit: usize) -> Vec<GlobalSearchHit> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        // 1. Script filename / path matches first.
        for path in self.documents.keys() {
            if path.to_ascii_lowercase().contains(&needle) {
                hits.push(GlobalSearchHit {
                    path: path.clone(),
                    command_index: None,
                    line: None,
                    preview: format!("Script  {path}"),
                });
                if hits.len() >= limit {
                    return hits;
                }
            }
        }
        // 2. Inline source/command content matches across all project scripts
        //    (scans raw lines for unparsed docs so global search stays instant on 100+ scripts).
        for (path, doc) in &self.documents {
            if doc.parsed {
                for item in &doc.commands {
                    if item.summary.to_ascii_lowercase().contains(&needle)
                        || item.raw_source.to_ascii_lowercase().contains(&needle)
                    {
                        hits.push(GlobalSearchHit {
                            path: path.clone(),
                            command_index: Some(item.id),
                            line: Some(item.line),
                            preview: item.summary.clone(),
                        });
                        if hits.len() >= limit {
                            return hits;
                        }
                    }
                }
            } else {
                for (line_idx, raw_line) in doc.source.lines().enumerate() {
                    if raw_line.to_ascii_lowercase().contains(&needle) {
                        hits.push(GlobalSearchHit {
                            path: path.clone(),
                            command_index: None,
                            line: Some(line_idx + 1),
                            preview: raw_line.trim().to_string(),
                        });
                        if hits.len() >= limit {
                            return hits;
                        }
                    }
                }
            }
        }
        hits
    }

    pub fn move_selected_command(&mut self, delta: isize) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let Some(sel) = self.selected_command else {
            return;
        };
        let result = {
            let Some(doc) = self.documents.get(&path) else {
                return;
            };
            move_top_level_command(&doc.source, &doc.commands, sel, delta)
        };
        let Some((next_source, next_sel)) = result else {
            self.log_warn("Cannot move command further in this block");
            return;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            self.selected_command = Some(next_sel.min(doc.commands.len().saturating_sub(1)));
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.bump();
    }

    /// Reorders `from_idx` to `target_slot` within its movable sibling block (used by Command List drag-and-drop).
    pub fn reorder_command_to_slot(&mut self, from_idx: usize, target_slot: usize) -> bool {
        let Some(path) = self.active_tab.clone() else {
            return false;
        };
        let result = {
            let Some(doc) = self.documents.get(&path) else {
                return false;
            };
            reorder_command_in_siblings(&doc.source, &doc.commands, from_idx, target_slot)
        };
        let Some((next_source, next_sel)) = result else {
            return false;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            self.selected_command = Some(next_sel.min(doc.commands.len().saturating_sub(1)));
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.bump();
        true
    }

    pub fn format_active_script(&mut self) {
        let Some(path) = self.active_tab.clone() else {
            return;
        };
        let formatted = {
            let Some(doc) = self.documents.get(&path) else {
                return;
            };
            hiraku_script::format::format_source(
                &doc.source,
                hiraku_script::format::FormatOptions::default(),
            )
        };
        match formatted {
            Ok(text) => {
                self.replace_active_source(text);
                self.log_info(format!("Formatted {path}"));
            }
            Err(err) => {
                self.log_error(format!("Format failed: {err:?}"));
                self.bump();
            }
        }
    }

    /// Creates a new script (such as a `ui/*.hks` screen) with explicit initial source in memory.
    pub fn create_script_with_source(&mut self, path: &str, source: String) -> Result<String, String> {
        let rel = path.trim().replace('\\', "/").trim_start_matches('/').to_string();
        if rel.is_empty() || rel.contains("..") {
            return Err(format!("invalid script path `{path}`"));
        }
        self.pending_deletes.remove(&rel);
        let is_ui = super::graph::is_ui_script_source(&source);
        self.documents.insert(
            rel.clone(),
            ScriptDocument::from_source(rel.clone(), source, true),
        );
        if is_ui && !self.assets.ui_scripts.contains(&rel) {
            self.assets.ui_scripts.push(rel.clone());
            self.assets.ui_scripts.sort();
            self.assets_revision = self.assets_revision.wrapping_add(1);
        }
        self.mark_draft_dirty();
        self.log_info(format!("Created {rel} (unsaved)"));
        self.bump();
        Ok(rel)
    }

    /// Updates a specific script document's raw source text with Undo/Redo support.
    pub fn update_raw_source(&mut self, path: &str, new_source: String) {
        let in_tx = self.has_active_transaction_for_doc(path);
        let Some(doc) = self.documents.get_mut(path) else {
            return;
        };
        if doc.source == new_source {
            return;
        }
        let prev = std::mem::replace(&mut doc.source, new_source);
        if !in_tx {
            push_bounded_undo(&mut doc.undo_stack, prev);
            doc.redo_stack.clear();
        }
        doc.source_generation = doc.source_generation.wrapping_add(1);
        doc.dirty = doc.source != doc.disk_source;
        doc.parsed = false;
        if !in_tx {
            self.record_hks_undo_target(path);
        }
        self.mark_draft_dirty();
        self.bump();
    }

    pub fn create_new_script(&mut self, folder: Option<&str>) {
        self.create_new_script_at(folder, None);
    }

    /// Freezes all existing nodes' current coordinates in the active scope into `scoped_positions`
    /// so adding a new node never causes existing nodes to jump or re-run global auto-layout.
    fn snapshot_existing_scope_positions(&mut self, target_folder: Option<&str>) {
        // Always ensure root nodes are recorded in `node_positions`.
        for node in &self.graph.nodes {
            self.node_positions
                .entry(node.id.clone())
                .or_insert(node.position);
        }
        if let Some(folder) = target_folder.filter(|f| !f.is_empty()) {
            let folder_scope = GraphScope::Folder(folder.to_string());
            let key = scope_key(&folder_scope);
            let existing_graph = build_folder_subgraph_cached(
                |p| self.documents.get(p).map(|d| d.source.as_str()),
                &self.graph_cache,
                folder,
                &self.startup_script,
                &self.script_may_return,
                self.scoped_positions.get(&key),
            );
            let map = self.scoped_positions.entry(key).or_default();
            for node in &existing_graph.nodes {
                map.entry(node.id.clone()).or_insert(node.position);
            }
        }
    }

    pub fn create_new_script_at(&mut self, folder: Option<&str>, position: Option<Vec2>) -> String {
        self.snapshot_existing_scope_positions(folder);
        let prefix = match folder {
            Some(f) if !f.is_empty() => format!("scripts/{f}"),
            _ => "scripts".to_string(),
        };
        let mut idx = 1usize;
        let path = loop {
            let candidate = format!("{prefix}/scene_{idx}.hks");
            if !self.documents.contains_key(&candidate) {
                break candidate;
            }
            idx += 1;
        };
        let initial = format!(
            "// New scene created in Hiraku Editor.\n\"Narrator\": \"Scene {idx} begins.\"\n"
        );
        // Keep newly created scripts purely in memory (debounced async writer persists to `temp/drafts/`;
        // explicit Save writes to `project/`).
        self.pending_deletes.remove(&path);
        self.documents.insert(
            path.clone(),
            ScriptDocument::from_source(path.clone(), initial, true),
        );
        self.refresh_script_cache(&path);
        if let Some(pos) = position {
            match (&self.graph_scope, folder) {
                (GraphScope::Folder(active_f), Some(f)) if active_f == f => {
                    let key = scope_key(&self.graph_scope);
                    self.scoped_positions
                        .entry(key)
                        .or_default()
                        .insert(format!("script:{path}"), pos);
                }
                (_, Some(f)) if !f.is_empty() => {
                    let node_id = format!("folder:{f}");
                    self.scoped_positions
                        .entry("root".to_string())
                        .or_default()
                        .insert(node_id.clone(), pos);
                    self.node_positions.insert(node_id, pos);
                }
                _ => {
                    let node_id = format!("script:{path}");
                    self.scoped_positions
                        .entry("root".to_string())
                        .or_default()
                        .insert(node_id.clone(), pos);
                    self.node_positions.insert(node_id, pos);
                }
            }
            self.metadata_dirty = true;
        }
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.open_script(&path);
        self.log_info(format!("Created {path} (unsaved)"));
        self.bump_graph();
        path
    }

    /// Creates a new script at an arbitrary validated project-relative path (including nested
    /// subfolders such as `scripts/act1/ch01/ep01.hks`, `scripts/common/helpers.hks`,
    /// `ui/confirm_exit.hks`, `boot.hks`, or `route.hks`) purely in memory, updating `documents`,
    /// `graph_cache`, `assets.ui_scripts`, and the Story Flow Graph.
    pub fn create_script_named(
        &mut self,
        rel_path: &str,
        initial_source: Option<String>,
    ) -> Result<String, String> {
        let rel = validate_new_script_rel_path(rel_path)?;
        if self.documents.contains_key(&rel)
            || self.documents.keys().any(|k| script_paths_match(k, &rel))
        {
            return Err(format!("`{rel}` already exists"));
        }

        let source = initial_source.unwrap_or_else(|| {
            if rel.starts_with("ui/") {
                "global fn view(close: Fn() -> Unit) -> UiNode {\n    canvas {\n        text(\"New Screen\")\n    }\n}\n"
                    .to_string()
            } else {
                "// Created in Hiraku Editor.\n\"Narrator\": \"New scene.\"\n".to_string()
            }
        });

        let folder_opt = nested_story_folder(&rel);
        self.snapshot_existing_scope_positions(folder_opt.as_deref());
        self.pending_deletes.remove(&rel);

        let doc = ScriptDocument::from_source(rel.clone(), source, true);
        let is_ui = doc.is_ui_script;
        self.documents.insert(rel.clone(), doc);
        self.refresh_script_cache(&rel);

        if is_ui {
            if !self.assets.ui_scripts.contains(&rel) {
                self.assets.ui_scripts.push(rel.clone());
                self.assets.ui_scripts.sort();
                self.assets_revision = self.assets_revision.wrapping_add(1);
            }
        }

        self.mark_draft_dirty();
        self.rebuild_graph();
        if !is_ui {
            self.open_script(&rel);
        }
        self.log_info(format!("Created {rel} (unsaved)"));
        self.bump_graph();
        Ok(rel)
    }

    /// Creates a new subfolder at an arbitrary nested path (e.g. `act1/ch01`,
    /// `scripts/act1/ch01`, or `ui/menus`) by initializing a starter script inside it in memory
    /// so the subfolder immediately appears in `documents`, `graph_cache`, Story Graph, and
    /// `assets.ui_scripts` (when under `ui/`). Returns the created starter script path.
    pub fn create_subfolder(&mut self, rel_folder: &str) -> Result<String, String> {
        let folder = normalize_target_folder_path(rel_folder)?;
        let is_ui_folder = folder == "ui" || folder.starts_with("ui/");
        let stem_prefix = if is_ui_folder { "screen" } else { "scene" };
        let mut idx = 1usize;
        let script_path = loop {
            let candidate = format!("{folder}/{stem_prefix}_{idx}.hks");
            if !self.documents.contains_key(&candidate)
                && !self.documents.keys().any(|k| script_paths_match(k, &candidate))
            {
                break candidate;
            }
            idx += 1;
        };
        let starter_source = if is_ui_folder {
            Some(
                "global fn view(close: Fn() -> Unit) -> UiNode {\n    canvas {\n        text(\"New Screen\")\n    }\n}\n"
                    .to_string(),
            )
        } else {
            Some(format!(
                "// New scene created in Hiraku Editor.\n\"Narrator\": \"Scene {idx} begins.\"\n"
            ))
        };
        self.create_script_named(&script_path, starter_source)
    }

    pub fn create_new_folder_script(&mut self) {
        self.create_new_folder_script_at(None);
    }

    pub fn create_new_folder_script_at(&mut self, position: Option<Vec2>) -> String {
        let mut idx = 1usize;
        let folder = loop {
            let candidate = format!("route_{idx}");
            let prefix = format!("scripts/{candidate}/");
            if !self.documents.keys().any(|k| k.starts_with(&prefix)) {
                break candidate;
            }
            idx += 1;
        };
        self.create_new_script_at(Some(&folder), position)
    }

    fn delete_script_in_memory(&mut self, path: &str) -> bool {
        if path == self.startup_script {
            self.log_warn(format!("Cannot delete startup script `{path}`"));
            self.bump();
            return false;
        }
        if self.documents.remove(path).is_none() {
            return false;
        }
        self.graph_cache.remove(path);
        if let Some(pos) = self.assets.ui_scripts.iter().position(|p| p == path) {
            self.assets.ui_scripts.remove(pos);
            self.assets_revision = self.assets_revision.wrapping_add(1);
        }
        // Defer disk deletion until explicit Save; only record if the file actually exists in `project/`.
        if self.root.join(path).is_file() {
            self.pending_deletes.insert(path.to_string());
        }
        self.open_tabs.retain(|t| t != path);
        if self.active_tab.as_deref() == Some(path) {
            if self.open_tabs.is_empty()
                && let Some(fallback) = self
                    .documents
                    .contains_key(&self.startup_script)
                    .then(|| self.startup_script.clone())
                    .or_else(|| self.documents.keys().next().cloned())
            {
                self.open_tabs.push(fallback);
            }
            self.active_tab = self.open_tabs.last().cloned();
            if let Some(doc) = self.active_doc_mut() {
                doc.ensure_parsed();
            }
            self.selected_command = self
                .active_doc()
                .and_then(|d| (!d.commands.is_empty()).then_some(0));
        }
        if matches!(&self.graph_scope, GraphScope::Script(p) if p == path) {
            self.step_up_graph_scope();
        }
        let node_id = format!("script:{path}");
        self.node_positions.remove(&node_id);
        for scope_map in self.scoped_positions.values_mut() {
            scope_map.remove(&node_id);
        }
        self.scoped_positions.remove(&format!("script:{path}"));
        if self.selected_graph_node.as_deref() == Some(node_id.as_str()) {
            self.selected_graph_node = None;
        }
        self.metadata_dirty = true;
        self.session_dirty = true;
        true
    }

    pub fn delete_script(&mut self, path: &str) -> bool {
        if !self.delete_script_in_memory(path) {
            return false;
        }
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!("Deleted {path} (unsaved)"));
        self.bump_graph();
        true
    }

    pub fn delete_folder(&mut self, folder: &str) -> usize {
        let targets: Vec<String> = self
            .documents
            .keys()
            .filter(|p| {
                nested_story_folder(p).as_deref() == Some(folder)
                    && p.as_str() != self.startup_script
            })
            .cloned()
            .collect();
        let mut deleted = 0usize;
        for path in targets {
            if self.delete_script_in_memory(&path) {
                deleted += 1;
            }
        }
        if deleted > 0 {
            let folder_node_id = format!("folder:{folder}");
            self.node_positions.remove(&folder_node_id);
            for scope_map in self.scoped_positions.values_mut() {
                scope_map.remove(&folder_node_id);
            }
            self.scoped_positions.remove(&folder_node_id);
            if matches!(&self.graph_scope, GraphScope::Folder(f) if f == folder) {
                self.graph_scope = GraphScope::Root;
            }
            self.metadata_dirty = true;
            self.session_dirty = true;
            self.mark_draft_dirty();
            self.rebuild_graph();
            self.log_info(format!(
                "Deleted folder `{folder}` ({deleted} script(s), unsaved)"
            ));
            self.bump_graph();
        }
        deleted
    }

    pub fn can_undo_active(&self) -> bool {
        self.recent_undo_targets.iter().rev().any(|target| match target {
            UndoTargetDoc::Hks(p) => self
                .documents
                .get(p)
                .is_some_and(|d| !d.undo_stack.is_empty()),
            UndoTargetDoc::Hson(p) => self
                .hson_documents
                .get(p)
                .is_some_and(|d| !d.undo_stack.is_empty()),
        }) || self.active_doc().is_some_and(|d| !d.undo_stack.is_empty())
    }

    pub fn can_redo_active(&self) -> bool {
        self.recent_redo_targets.iter().rev().any(|target| match target {
            UndoTargetDoc::Hks(p) => self
                .documents
                .get(p)
                .is_some_and(|d| !d.redo_stack.is_empty()),
            UndoTargetDoc::Hson(p) => self
                .hson_documents
                .get(p)
                .is_some_and(|d| !d.redo_stack.is_empty()),
        }) || self.active_doc().is_some_and(|d| !d.redo_stack.is_empty())
    }

    fn undo_hks_doc(&mut self, path: &str) -> bool {
        let changed = self.documents.get_mut(path).is_some_and(ScriptDocument::undo);
        if changed {
            if self.active_tab.as_deref() == Some(path)
                && let Some(doc) = self.documents.get(path)
            {
                if let Some(sel) = self.selected_command
                    && sel >= doc.commands.len()
                {
                    self.selected_command =
                        (!doc.commands.is_empty()).then_some(doc.commands.len() - 1);
                } else if self.selected_command.is_none() && !doc.commands.is_empty() {
                    self.selected_command = Some(0);
                }
            }
            self.refresh_script_cache(path);
            self.mark_draft_dirty();
            self.rebuild_graph();
            self.log_info(format!("Undo in {path}"));
            self.bump();
        }
        changed
    }

    fn redo_hks_doc(&mut self, path: &str) -> bool {
        let changed = self.documents.get_mut(path).is_some_and(ScriptDocument::redo);
        if changed {
            if self.active_tab.as_deref() == Some(path)
                && let Some(doc) = self.documents.get(path)
            {
                if let Some(sel) = self.selected_command
                    && sel >= doc.commands.len()
                {
                    self.selected_command =
                        (!doc.commands.is_empty()).then_some(doc.commands.len() - 1);
                } else if self.selected_command.is_none() && !doc.commands.is_empty() {
                    self.selected_command = Some(0);
                }
            }
            self.refresh_script_cache(path);
            self.mark_draft_dirty();
            self.rebuild_graph();
            self.log_info(format!("Redo in {path}"));
            self.bump();
        }
        changed
    }

    /// Undoes the most recent edit across all tracked `.hks` (active or inactive) and `.hson`
    /// documents, returning the exact [`UndoTargetDoc`] that was reverted so `ScriptEditorState`
    /// syncs only that single document without overwriting unrelated open buffers.
    pub fn undo_active_with_target(&mut self) -> Option<UndoTargetDoc> {
        self.commit_any_active_edit_transaction();
        self.last_inline_edit_target = None;
        while let Some(target) = self.recent_undo_targets.pop() {
            let applied = match &target {
                UndoTargetDoc::Hson(rel) => self.undo_hson(rel),
                UndoTargetDoc::Hks(path) => self.undo_hks_doc(path),
            };
            if applied {
                self.recent_redo_targets.push(target.clone());
                return Some(target);
            }
        }
        let path = self.active_tab.clone()?;
        if self.undo_hks_doc(&path) {
            let target = UndoTargetDoc::Hks(path);
            self.recent_redo_targets.push(target.clone());
            return Some(target);
        }
        None
    }

    /// Redoes the most recently undone edit across all tracked `.hks` (active or inactive) and
    /// `.hson` documents, returning the exact [`UndoTargetDoc`] that was restored.
    pub fn redo_active_with_target(&mut self) -> Option<UndoTargetDoc> {
        self.commit_any_active_edit_transaction();
        self.last_inline_edit_target = None;
        while let Some(target) = self.recent_redo_targets.pop() {
            let applied = match &target {
                UndoTargetDoc::Hson(rel) => self.redo_hson(rel),
                UndoTargetDoc::Hks(path) => self.redo_hks_doc(path),
            };
            if applied {
                self.recent_undo_targets.push(target.clone());
                return Some(target);
            }
        }
        let path = self.active_tab.clone()?;
        if self.redo_hks_doc(&path) {
            let target = UndoTargetDoc::Hks(path);
            self.recent_undo_targets.push(target.clone());
            return Some(target);
        }
        None
    }

    pub fn undo_active(&mut self) -> bool {
        self.undo_active_with_target().is_some()
    }

    pub fn redo_active(&mut self) -> bool {
        self.redo_active_with_target().is_some()
    }

    pub fn save_all_dirty(&mut self) -> Result<usize, String> {
        self.commit_any_active_edit_transaction();
        #[cfg(target_arch = "wasm32")]
        {
            let mut saved = 0usize;
            for doc in self.documents.values_mut() {
                if doc.dirty {
                    self.psd_overlay.insert_text(&doc.path, doc.source.clone());
                    doc.disk_source = doc.source.clone();
                    doc.dirty = false;
                    saved += 1;
                }
            }
            for hdoc in self.hson_documents.values_mut() {
                if hdoc.dirty {
                    self.psd_overlay.insert_text(&hdoc.path, hdoc.source.clone());
                    hdoc.disk_source = hdoc.source.clone();
                    hdoc.dirty = false;
                    saved += 1;
                }
            }
            let pending_dels: Vec<String> = self.pending_deletes.iter().cloned().collect();
            for rel in pending_dels {
                self.psd_overlay.hide_path(&rel);
                self.pending_deletes.remove(&rel);
                saved += 1;
            }
            if self.metadata_dirty {
                self.metadata.graph_positions = self.scoped_positions.clone();
                self.metadata_dirty = false;
                saved += 1;
            }
            self.pending_recovery_drafts = None;
            self.mark_draft_dirty();
            if saved == 0 {
                self.log_info("All project changes already saved in browser session");
            } else {
                self.log_info(format!("Saved {saved} change(s) to browser session"));
            }
            self.bump();
            return Ok(saved);
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
        let mut saved = 0usize;
        let dirty_paths: Vec<String> = self
            .documents
            .values()
            .filter(|d| d.dirty)
            .map(|d| d.path.clone())
            .collect();

        for rel in dirty_paths {
            let safe_rel = self.validate_project_rel_path(&rel)?;
            let full = self.root.join(&safe_rel);
            if let Some(doc) = self.documents.get(&rel) {
                write_file_atomic(&self.root, &full, &doc.source)?;
            }
            if let Some(doc) = self.documents.get_mut(&rel) {
                doc.disk_source = doc.source.clone();
                doc.dirty = false;
                saved += 1;
            }
        }
        let dirty_hson_paths: Vec<String> = self
            .hson_documents
            .values()
            .filter(|d| d.dirty)
            .map(|d| d.path.clone())
            .collect();
        for rel in dirty_hson_paths {
            let safe_rel = self.validate_project_rel_path(&rel)?;
            let full = self.root.join(&safe_rel);
            if let Some(hdoc) = self.hson_documents.get(&rel) {
                write_file_atomic(&self.root, &full, &hdoc.source)?;
            }
            if let Some(hdoc) = self.hson_documents.get_mut(&rel) {
                hdoc.disk_source = hdoc.source.clone();
                hdoc.dirty = false;
                saved += 1;
            }
            self.sync_hson_psd_overlay_entry(&rel);
        }
        let pending_dels: Vec<String> = self.pending_deletes.iter().cloned().collect();
        for rel in pending_dels {
            let safe_rel = self.validate_project_rel_path(&rel)?;
            let full = self.root.join(&safe_rel);
            if full.is_file() {
                fs::remove_file(&full)
                    .map_err(|e| format!("Failed deleting {}: {e}", full.display()))?;
            }
            if let Some(folder) = nested_story_folder(&safe_rel) {
                let folder_dir = self.root.join("scripts").join(&folder);
                if folder_dir.is_dir()
                    && fs::read_dir(&folder_dir).is_ok_and(|mut it| it.next().is_none())
                {
                    let _ = fs::remove_dir(&folder_dir);
                }
            }
            self.pending_deletes.remove(&rel);
            saved += 1;
        }
        if self.metadata_dirty {
            self.metadata.graph_positions = self.scoped_positions.clone();
            let target = self.structure.project_manifest_path();
            save_project_metadata(&target, &self.metadata)?;
            self.metadata_dirty = false;
            saved += 1;
        }
        clear_draft_snapshot(&self.structure.drafts_dir());
        self.pending_recovery_drafts = None;
        self.mark_draft_dirty();
        if saved == 0 {
            self.log_info("All project changes already saved");
        } else {
            self.log_info(format!("Saved {saved} change(s) to project/"));
        }
        self.bump();
        Ok(saved)
        }
    }

    /// Updates `canvasSize: (W, H)` in `project/settings.hson` and refreshes project state.
    pub fn update_project_canvas_size(&mut self, width: u32, height: u32) -> Result<(), String> {
        let width = width.max(320);
        let height = height.max(240);
        let settings_path = self.root.join("settings.hson");
        let existing = fs::read_to_string(&settings_path)
            .map_err(|e| format!("failed to read settings.hson: {e}"))?;
        let next = patch_hson_top_level_field(
            &existing,
            "canvasSize",
            &format!("({width}, {height})"),
        );
        fs::write(&settings_path, next)
            .map_err(|e| format!("failed to write settings.hson: {e}"))?;
        self.canvas_size = (width, height);
        self.mark_draft_dirty();
        self.log_info(format!("Set canvas size to {width}×{height}"));
        self.bump();
        Ok(())
    }

    /// Updates `startup: "<script>"` in `project/settings.hson` and refreshes the story graph.
    pub fn update_project_startup_script(&mut self, startup: &str) -> Result<(), String> {
        let trimmed = startup.trim();
        if trimmed.is_empty() {
            return Err("startup script path cannot be empty".to_string());
        }
        let settings_path = self.root.join("settings.hson");
        let existing = fs::read_to_string(&settings_path)
            .map_err(|e| format!("failed to read settings.hson: {e}"))?;
        let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
        let next = patch_hson_top_level_field(&existing, "startup", &format!("\"{escaped}\""));
        fs::write(&settings_path, next)
            .map_err(|e| format!("failed to write settings.hson: {e}"))?;
        self.startup_script = trimmed.to_string();
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!("Set startup script to {trimmed}"));
        self.bump();
        Ok(())
    }

    /// Collects all `<var_name> -> <character_id>` bindings from `let`, `var`, `global let`, and
    /// `global var` declarations initialized with `char("<id>")` across all loaded non-UI scripts.
    ///
    /// Parses directly from `doc.source` (only for scripts containing `char(`) so lazily-unparsed
    /// shared modules (such as `scripts/characters.hks`) are always discovered.
    pub fn collect_actor_bindings(&self) -> BTreeMap<String, String> {
        let mut bindings = BTreeMap::new();
        for (path, doc) in &self.documents {
            let _ = path;
            if doc.is_ui_script {
                continue;
            }
            collect_actor_bindings_from_source(&doc.source, &mut bindings);
        }
        bindings
    }

    /// Resolves the character ID for a fluent call receiver (`char("<id>")` or an actor variable
    /// bound via `let` / `var` / `global let` / `global var <var> = char("<id>")` locally or in any
    /// loaded project module), falling back to a case-insensitive character catalog ID/display name match.
    pub fn resolve_actor_character_id(
        &self,
        current_script: Option<&str>,
        root_callee: &str,
        receiver_is_var: bool,
        root_args: &[String],
    ) -> Option<String> {
        if !receiver_is_var && root_callee == "char" {
            return root_args.first().and_then(|s| unquote_hks_literal(s));
        }
        if receiver_is_var {
            if let Some(script_path) = current_script
                && let Some(doc) = self.documents.get(script_path)
            {
                let mut local = BTreeMap::new();
                collect_actor_bindings_from_source(&doc.source, &mut local);
                if let Some(id) = local.get(root_callee) {
                    return Some(id.clone());
                }
            }
            let global = self.collect_actor_bindings();
            if let Some(id) = global.get(root_callee) {
                return Some(id.clone());
            }
            if let Some(ch) = self.assets.engine_catalog.characters.iter().find(|c| {
                c.id.eq_ignore_ascii_case(root_callee)
                    || c.display_name.eq_ignore_ascii_case(root_callee)
            }) {
                return Some(ch.id.clone());
            }
        }
        None
    }

    /// Re-scans the project's asset files on disk, refreshes `temp/psd_cache/`, and refreshes
    /// the engine-resolved asset catalog.
    pub fn refresh_assets(&mut self) {
        let psd_sync = super::psd::sync_project_psd_caches(&self.root, &self.structure.temp_dir);
        self.psd_overlay = psd_sync.to_vfs_overlay();
        self.psd_sources = psd_sync.source_psds;
        self.hson_overlay_paths.clear();
        let hson_keys: Vec<String> = self.hson_documents.keys().cloned().collect();
        for key in hson_keys {
            self.sync_hson_psd_overlay_entry(&key);
        }

        let mut assets = AssetCatalogIndex::default();
        collect_project_assets_only(&self.root, &self.root, &mut assets);
        assets.textures.sort();
        assets.characters.sort();
        assets.audio.sort();
        assets.fonts.sort();
        assets.ui_scripts.sort();
        assets.refresh_engine_catalog_with_overlay(&self.root, &self.psd_overlay);
        self.assets = assets;
        self.assets_revision = self.assets_revision.wrapping_add(1);
    }

    /// Incrementally updates a single `.char.hson` character entry inside `self.assets`
    /// without re-walking the entire project asset tree on disk.
    pub fn refresh_single_character(&mut self, rel_path: &str) {
        let rel = rel_path
            .trim()
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string();
        if rel.is_empty() {
            return;
        }
        let full = self.root.join(&rel);
        let source_opt = fs::read_to_string(&full).ok();
        if let Some(source) = source_opt {
            if !self.assets.characters.iter().any(|p| p == &rel) {
                self.assets.characters.push(rel.clone());
                self.assets.characters.sort();
            }
            if let Ok(doc) = super::character_doc::CharacterDocument::parse(&source) {
                let char_id = doc.name.trim().to_string();
                if !char_id.is_empty() {
                    let entry = hiraku_engine::authoring::ProjectCharacterEntry {
                        id: char_id.clone(),
                        display_name: char_id.clone(),
                        kind: doc.kind.as_hson_str().to_string(),
                        poses: doc.public_pose_names(),
                        motions: doc.motion_names(),
                        model_path: doc.model_path(),
                    };
                    if let Some(existing) = self
                        .assets
                        .engine_catalog
                        .characters
                        .iter_mut()
                        .find(|c| c.id == char_id)
                    {
                        *existing = entry;
                    } else {
                        self.assets.engine_catalog.characters.push(entry);
                        self.assets
                            .engine_catalog
                            .characters
                            .sort_by(|a, b| a.id.cmp(&b.id));
                    }
                    self.assets.character_id_set.insert(char_id);
                }
            }
        } else {
            self.assets.characters.retain(|p| p != &rel);
        }
        self.assets_revision = self.assets_revision.wrapping_add(1);
    }

    pub fn run_diagnostics(&mut self) {
        // Refresh the engine-resolved asset catalog so newly copied/edited descriptors are recognized.
        self.assets
            .refresh_engine_catalog_with_overlay(&self.root, &self.psd_overlay);

        let all_sources: Vec<ScriptSource> = self
            .documents
            .values()
            .map(|d| ScriptSource {
                path: d.path.clone(),
                namespace: None,
                source: d.source.clone(),
            })
            .collect();

        let mut diags = hiraku_engine::authoring::check_story_sources(all_sources.clone());
        diags.extend(hiraku_engine::authoring::check_ui_sources(all_sources));
        self.diagnostics = diags
            .into_iter()
            .map(|d| {
                let first = d.labels.first();
                let path = first
                    .map(|l| l.source.as_str().to_string())
                    .unwrap_or_else(|| self.startup_script.clone());
                let (line, column) = first
                    .and_then(|l| {
                        self.documents
                            .get(&path)
                            .map(|doc| byte_offset_to_line_col(&doc.source, l.span.start))
                    })
                    .map_or((None, None), |(l, c)| (Some(l), Some(c)));
                EditorDiagnostic {
                    path,
                    line,
                    column,
                    message: d.message,
                }
            })
            .collect();

        // Static asset-reference, character pose, & bound Choice UI `.params(...)` diagnostics across story scripts.
        let choice_param_req = self.detect_choice_param_requirement();
        let has_engine_textures = !self.assets.engine_catalog.textures.is_empty()
            || self.assets.engine_catalog.warnings.is_empty();
        let has_engine_characters = !self.assets.engine_catalog.characters.is_empty()
            || self.assets.engine_catalog.warnings.is_empty();
        let has_engine_audio = !self.assets.engine_catalog.music.is_empty()
            || !self.assets.engine_catalog.sfx.is_empty()
            || !self.assets.engine_catalog.voices.is_empty()
            || self.assets.engine_catalog.warnings.is_empty();
        let preview_catalog = hiraku_engine::authoring::AuthoringPreviewCatalog::load_with_overlay(
            &self.root,
            &self.psd_overlay,
        )
        .ok();
        let global_actor_bindings = self.collect_actor_bindings();
        let mut static_diags = Vec::new();
        for (path, doc) in &self.documents {
            let _ = path;
            if doc.is_ui_script {
                continue;
            }
            let parsed_items;
            let commands: &[CommandItem] = if doc.parsed {
                &doc.commands
            } else if doc.source.contains("bg(")
                || doc.source.contains("bgm(")
                || doc.source.contains("sfx(")
                || doc.source.contains("voice(")
                || doc.source.contains("char(")
                || doc.source.contains(".pose(")
                || (choice_param_req.is_some() && doc.source.contains("option("))
            {
                parsed_items = parse_command_list(&doc.source).0;
                &parsed_items
            } else {
                continue;
            };

            let mut local_actor_bindings = BTreeMap::new();
            collect_actor_bindings_from_source(&doc.source, &mut local_actor_bindings);

            let resolve_bound_actor = |var_name: &str| -> Option<&str> {
                local_actor_bindings
                    .get(var_name)
                    .or_else(|| global_actor_bindings.get(var_name))
                    .map(String::as_str)
            };

            for item in commands {
                match &item.fields {
                    CommandFields::Background { asset, .. }
                        if has_engine_textures && !asset.trim().is_empty() =>
                    {
                        if !self.assets.has_texture_id(asset.trim()) {
                            static_diags.push(EditorDiagnostic {
                                path: path.clone(),
                                line: Some(item.line),
                                column: None,
                                message: format!("texture `{}` is not defined", asset.trim()),
                            });
                        }
                    }
                    CommandFields::Character { name, pose, .. }
                        if has_engine_characters && !name.trim().is_empty() =>
                    {
                        let char_id = name.trim();
                        if !self.assets.has_character_id(char_id) {
                            static_diags.push(EditorDiagnostic {
                                path: path.clone(),
                                line: Some(item.line),
                                column: None,
                                message: format!("character `{char_id}` is not defined"),
                            });
                        } else if !pose.trim().is_empty() {
                            validate_character_pose_diag(
                                &self.assets,
                                preview_catalog.as_ref(),
                                path,
                                item.line,
                                char_id,
                                pose.trim(),
                                &mut static_diags,
                            );
                        }
                    }
                    CommandFields::Audio { kind, track, .. }
                        if has_engine_audio && !track.trim().is_empty() =>
                    {
                        if !self.assets.has_audio_id(kind.trim(), track.trim()) {
                            static_diags.push(EditorDiagnostic {
                                path: path.clone(),
                                line: Some(item.line),
                                column: None,
                                message: format!("{} `{}` is not defined", kind.trim(), track.trim()),
                            });
                        }
                    }
                    CommandFields::ChoiceOption { label, params, .. } => {
                        if let Some(req) = &choice_param_req
                            && params.trim().is_empty()
                        {
                            static_diags.push(EditorDiagnostic {
                                path: path.clone(),
                                line: Some(item.line),
                                column: None,
                                message: format!(
                                    "choice option \"{label}\" is missing `.params(...)` required by `{}` (`{}: {}`)",
                                    req.ui_path, req.name, req.type_name
                                ),
                            });
                        }
                    }
                    CommandFields::Navigate { target, .. }
                        if !target.trim().is_empty() && !target.contains("${") =>
                    {
                        let resolved = resolve_relative_script(&path, target.trim());
                        if !self.documents.contains_key(&resolved)
                            && !self.documents.keys().any(|k| script_paths_match(k, &resolved))
                        {
                            static_diags.push(EditorDiagnostic {
                                path: path.clone(),
                                line: Some(item.line),
                                column: None,
                                message: format!(
                                    "navigation target `{}` (resolved `{resolved}`) does not exist",
                                    target.trim()
                                ),
                            });
                        }
                    }
                    CommandFields::FluentCall {
                        root_callee,
                        receiver_is_var,
                        builder_type,
                        root_args,
                        modifiers,
                        ..
                    } => {
                        use hiraku_engine::authoring::{AssetHint, FluentParamKind};
                        let schema = crate::model::story_fluent_schema();
                        let resolved_actor_id: Option<String> =
                            if !*receiver_is_var && root_callee == "char" {
                                root_args.first().and_then(|a| unquote_hks_literal(a))
                            } else if *receiver_is_var && builder_type.starts_with("Actor") {
                                resolve_bound_actor(root_callee).map(str::to_string)
                            } else {
                                None
                            };

                        let mut check_param = |hint: AssetHint, raw_arg: &str| {
                            let Some(id) = unquote_hks_literal(raw_arg) else {
                                return;
                            };
                            if id.is_empty() {
                                return;
                            }
                            match hint {
                                AssetHint::Texture if has_engine_textures && !self.assets.has_texture_id(&id) => {
                                    static_diags.push(EditorDiagnostic {
                                        path: path.clone(),
                                        line: Some(item.line),
                                        column: None,
                                        message: format!("texture `{id}` is not defined"),
                                    });
                                }
                                AssetHint::Character if has_engine_characters && !self.assets.has_character_id(&id) => {
                                    static_diags.push(EditorDiagnostic {
                                        path: path.clone(),
                                        line: Some(item.line),
                                        column: None,
                                        message: format!("character `{id}` is not defined"),
                                    });
                                }
                                AssetHint::CharacterPose if has_engine_characters => {
                                    if let Some(char_id) = resolved_actor_id.as_deref()
                                        && self.assets.has_character_id(char_id)
                                    {
                                        validate_character_pose_diag(
                                            &self.assets,
                                            preview_catalog.as_ref(),
                                            path,
                                            item.line,
                                            char_id,
                                            &id,
                                            &mut static_diags,
                                        );
                                    }
                                }
                                AssetHint::CharacterMotion if has_engine_characters => {
                                    if let Some(char_id) = resolved_actor_id.as_deref()
                                        && let Some(entry) = self
                                            .assets
                                            .engine_catalog
                                            .characters
                                            .iter()
                                            .find(|c| c.id.eq_ignore_ascii_case(char_id))
                                    {
                                        let is_builtin_2d_preset = entry.kind == "layered2d"
                                            && matches!(id.as_str(), "breathe" | "bob" | "sway" | "idle");
                                        if !is_builtin_2d_preset
                                            && !entry.motions.is_empty()
                                            && !entry.motions.iter().any(|m| m == &id)
                                        {
                                            static_diags.push(EditorDiagnostic {
                                                path: path.clone(),
                                                line: Some(item.line),
                                                column: None,
                                                message: format!(
                                                    "character `{char_id}` has no motion named `{id}`"
                                                ),
                                            });
                                        }
                                    }
                                }
                                AssetHint::Music if has_engine_audio && !self.assets.has_audio_id("bgm", &id) => {
                                    static_diags.push(EditorDiagnostic {
                                        path: path.clone(),
                                        line: Some(item.line),
                                        column: None,
                                        message: format!("bgm `{id}` is not defined"),
                                    });
                                }
                                AssetHint::Sfx if has_engine_audio && !self.assets.has_audio_id("sfx", &id) => {
                                    static_diags.push(EditorDiagnostic {
                                        path: path.clone(),
                                        line: Some(item.line),
                                        column: None,
                                        message: format!("sfx `{id}` is not defined"),
                                    });
                                }
                                AssetHint::Voice if has_engine_audio && !self.assets.has_audio_id("voice", &id) => {
                                    static_diags.push(EditorDiagnostic {
                                        path: path.clone(),
                                        line: Some(item.line),
                                        column: None,
                                        message: format!("voice `{id}` is not defined"),
                                    });
                                }
                                _ => {}
                            }
                        };
                        if !*receiver_is_var
                            && let Some(ctor) = schema.constructor(root_callee)
                        {
                            for (p, arg) in ctor.params.iter().zip(root_args.iter()) {
                                if let FluentParamKind::String { asset_hint } = p.kind {
                                    check_param(asset_hint, arg);
                                }
                            }
                        }
                        let mut cur_builder = builder_type.as_str();
                        for m in modifiers {
                            let Some(b) = schema.builder(cur_builder) else {
                                break;
                            };
                            let Some(method) = b.methods.iter().find(|entry| entry.name == m.method) else {
                                break;
                            };
                            for (p, arg) in method.params.iter().zip(m.args.iter()) {
                                if let FluentParamKind::String { asset_hint } = p.kind {
                                    check_param(asset_hint, arg);
                                }
                            }
                            cur_builder = method.return_type.as_str();
                        }
                    }
                    CommandFields::Raw { code }
                        if has_engine_characters && code.contains(".pose(") =>
                    {
                        for (rel_line, char_id, pose_name) in
                            extract_pose_calls_from_source(code, &local_actor_bindings, &global_actor_bindings)
                        {
                            let line = item.line + rel_line.saturating_sub(1);
                            if self.assets.has_character_id(&char_id) {
                                validate_character_pose_diag(
                                    &self.assets,
                                    preview_catalog.as_ref(),
                                    path,
                                    line,
                                    &char_id,
                                    &pose_name,
                                    &mut static_diags,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        self.diagnostics.extend(static_diags);

        let snapshot: BTreeMap<String, String> = self
            .documents
            .iter()
            .map(|(k, v)| (k.clone(), v.source.clone()))
            .collect();
        let unreachable_warnings =
            find_unreachable_after_navigation(&snapshot, &self.script_may_return);
        self.warnings = self
            .assets
            .engine_catalog
            .warnings
            .iter()
            .map(|msg| EditorDiagnostic {
                path: "settings.hson".to_string(),
                line: None,
                column: None,
                message: msg.clone(),
            })
            .collect();
        for w in &unreachable_warnings {
            self.warnings.push(EditorDiagnostic {
                path: w.path.clone(),
                line: Some(w.line),
                column: None,
                message: w.message.clone(),
            });
            self.push_log(
                LogLevel::Warn,
                format!("{}:{} — {}", w.path, w.line, w.message),
                Some(w.path.clone()),
                Some(w.line),
            );
        }

        if self.diagnostics.is_empty() {
            if unreachable_warnings.is_empty() {
                self.log_info("Check passed: 0 issues");
            } else {
                self.log_warn(format!(
                    "Check passed: 0 errors, {} unreachable warning(s)",
                    unreachable_warnings.len()
                ));
            }
        } else {
            let count = self.diagnostics.len();
            self.log_error(format!("Check found {count} issue(s)"));
            let items: Vec<(String, Option<usize>, String)> = self
                .diagnostics
                .iter()
                .map(|d| (d.path.clone(), d.line, format!("{} — {}", d.display_location(), d.message)))
                .collect();
            for (path, line, msg) in items {
                self.push_log(LogLevel::Error, msg, Some(path), line);
            }
        }
        self.log_revision = self.log_revision.wrapping_add(1);
        self.bump();
    }

    pub fn apply_runtime_diagnostics(
        &mut self,
        diags: &[hiraku_engine::runtime_control::RuntimeDiagnostic],
        last_error: Option<&str>,
    ) {
        self.diagnostics = diags
            .iter()
            .map(|d| EditorDiagnostic {
                path: if d.path.is_empty() {
                    self.startup_script.clone()
                } else {
                    d.path.clone()
                },
                line: d.line,
                column: d.column,
                message: d.message.clone(),
            })
            .collect();
        if self.diagnostics.is_empty()
            && let Some(err) = last_error
        {
            self.diagnostics.push(EditorDiagnostic {
                path: self.startup_script.clone(),
                line: None,
                column: None,
                message: err.to_string(),
            });
        }
        if !self.diagnostics.is_empty() {
            let count = self.diagnostics.len();
            self.log_error(format!("Runtime error ({count} issue(s))"));
            let items: Vec<(String, Option<usize>, String)> = self
                .diagnostics
                .iter()
                .map(|d| (d.path.clone(), d.line, format!("{} — {}", d.display_location(), d.message)))
                .collect();
            for (path, line, msg) in items {
                self.push_log(LogLevel::Error, msg, Some(path), line);
            }
        }
        self.log_revision = self.log_revision.wrapping_add(1);
        self.bump();
    }

    pub fn set_node_position(&mut self, node_id: String, pos: Vec2) {
        let key = scope_key(&self.graph_scope);
        self.scoped_positions
            .entry(key)
            .or_default()
            .insert(node_id.clone(), pos);
        if self.graph_scope == GraphScope::Root {
            self.node_positions.insert(node_id.clone(), pos);
            if let Some(node) = self.graph.node_mut(&node_id) {
                node.position = pos;
            }
        }
        self.metadata_dirty = true;
        self.mark_draft_dirty();
    }

    pub fn positions_for_scope(&self, scope: &GraphScope) -> Option<&BTreeMap<String, Vec2>> {
        self.scoped_positions.get(&scope_key(scope))
    }

    /// Saves only local session UI layout (`temp/workspace.hson`), leaving `project.hson`
    /// untouched until explicit user Save.
    pub fn persist_session_only(
        &mut self,
        left_width: f32,
        right_width: f32,
        viewport_ratio: f32,
    ) {
        if self.session_dirty {
            let session = WorkspaceSession {
                open_tabs: self.open_tabs.clone(),
                active_tab: self.active_tab.clone(),
                graph_scope: self.graph_scope.clone(),
                show_call_wires: self.show_call_wires,
                expand_all_if_blocks: self.expand_all_if_blocks,
                show_line_numbers: self.show_line_numbers,
                left_width,
                right_width,
                viewport_ratio,
            };
            let target = self.structure.workspace_session_path();
            if let Err(err) = save_workspace_session(&target, &session) {
                self.log_warn(format!("Could not save workspace session: {err}"));
            } else {
                self.session_dirty = false;
            }
        }
    }

    pub fn persist_metadata_and_session(
        &mut self,
        left_width: f32,
        right_width: f32,
        viewport_ratio: f32,
    ) {
        if self.metadata_dirty {
            self.metadata.graph_positions = self.scoped_positions.clone();
            let target = self.structure.project_manifest_path();
            if let Err(err) = save_project_metadata(&target, &self.metadata) {
                self.log_warn(format!("Could not save editor metadata: {err}"));
            } else {
                self.metadata_dirty = false;
            }
        }
        self.persist_session_only(left_width, right_width, viewport_ratio);
    }

    pub fn flush_metadata_and_session(
        &mut self,
        left_width: f32,
        right_width: f32,
        viewport_ratio: f32,
    ) {
        self.session_dirty = true;
        self.persist_session_only(left_width, right_width, viewport_ratio);
    }

    pub fn rebuild_graph(&mut self) {
        let (graph, may_return) = build_story_graph_cached(
            |p| self.documents.get(p).map(|d| d.source.as_str()),
            &self.graph_cache,
            &self.startup_script,
            &self.node_positions,
        );
        self.script_may_return = may_return;
        self.graph = graph;
        for node in &self.graph.nodes {
            self.node_positions
                .entry(node.id.clone())
                .or_insert(node.position);
        }
        self.graph_revision = self.graph_revision.wrapping_add(1);
    }

    /// Computes the cleanest relative script literal from `from_script` to `target_script`
    /// that round-trips through both `hiraku_engine` and `resolve_relative_script`.
    pub fn format_relative_script_target(from_script: &str, target_script: &str) -> String {
        let from_dir: Vec<String> = Path::new(from_script)
            .parent()
            .map(|p| {
                p.components()
                    .filter_map(|c| c.as_os_str().to_str())
                    .filter(|s| !s.is_empty() && *s != ".")
                    .map(hiraku_script::project::normalize_module_segment)
                    .collect()
            })
            .unwrap_or_default();
        let target_clean = target_script.trim().trim_start_matches("./").trim_start_matches('/');
        let target_no_ext = target_clean.strip_suffix(".hks").unwrap_or(target_clean);
        let target_parts: Vec<String> = target_no_ext
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .map(hiraku_script::project::normalize_module_segment)
            .collect();
        if target_parts.is_empty() {
            return String::new();
        }
        // Same directory or nested child directory: `@adv02` or `@ch01.adv01`
        if target_parts.len() > from_dir.len()
            && target_parts[..from_dir.len()] == from_dir[..]
        {
            return format!("@{}", target_parts[from_dir.len()..].join("."));
        }
        // Immediate parent directory (or sibling under immediate parent): `@super.entry`
        if !from_dir.is_empty() {
            let parent_dir = &from_dir[..from_dir.len() - 1];
            if target_parts.len() == parent_dir.len() + 1
                && target_parts[..parent_dir.len()] == parent_dir[..]
            {
                return format!("@super.{}", target_parts[parent_dir.len()]);
            }
        }
        // Cross-tree jump: `@root.scripts.ch02.adv01`
        format!("@root.{}", target_parts.join("."))
    }

    /// Removes a matching `story.goto(...)` or `story.call(...)` statement from `source_script`
    /// targeting `target_script` (with full Undo/Redo support).
    pub fn disconnect_scripts(
        &mut self,
        source_script: &str,
        target_script: &str,
        is_call: bool,
    ) -> bool {
        let next_source = {
            let Some(doc) = self.documents.get_mut(source_script) else {
                return false;
            };
            doc.ensure_parsed();
            let Some(item) = doc.commands.iter().rev().find(|cmd| {
                matches!(
                    &cmd.fields,
                    CommandFields::Navigate {
                        is_call: cmd_is_call,
                        target,
                        ..
                    } if *cmd_is_call == is_call
                        && script_paths_match(&resolve_relative_script(source_script, target), target_script)
                )
            }) else {
                return false;
            };
            delete_command(&doc.source, item)
        };
        let Some(next_source) = next_source else {
            return false;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(source_script) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            if self.active_tab.as_deref() == Some(source_script)
                && let Some(sel) = self.selected_command
                && sel >= doc.commands.len()
            {
                self.selected_command =
                    (!doc.commands.is_empty()).then_some(doc.commands.len().saturating_sub(1));
            }
        }
        if changed {
            self.record_hks_undo_target(source_script);
        }
        self.refresh_script_cache(source_script);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!(
            "Disconnected {} -> {}",
            display_script_name(source_script),
            display_script_name(target_script)
        ));
        self.bump_graph();
        true
    }

    /// Switches an existing `story.goto(...)` ↔ `story.call(...)` link in `source_script`.
    pub fn switch_script_connection_kind(
        &mut self,
        source_script: &str,
        target_script: &str,
        from_is_call: bool,
    ) -> bool {
        let next_source = {
            let Some(doc) = self.documents.get_mut(source_script) else {
                return false;
            };
            doc.ensure_parsed();
            let Some(item) = doc.commands.iter().rev().find(|cmd| {
                matches!(
                    &cmd.fields,
                    CommandFields::Navigate {
                        is_call: cmd_is_call,
                        target,
                        ..
                    } if *cmd_is_call == from_is_call
                        && script_paths_match(&resolve_relative_script(source_script, target), target_script)
                )
            }) else {
                return false;
            };
            let CommandFields::Navigate { target, reset, .. } = &item.fields else {
                return false;
            };
            apply_command_edit(
                &doc.source,
                item,
                &CommandFields::Navigate {
                    is_call: !from_is_call,
                    target: target.clone(),
                    reset: reset.clone(),
                },
            )
        };
        let Some(next_source) = next_source else {
            return false;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(source_script) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
        }
        if changed {
            self.record_hks_undo_target(source_script);
        }
        self.refresh_script_cache(source_script);
        self.mark_draft_dirty();
        self.rebuild_graph();
        let new_label = if from_is_call { "goto" } else { "call" };
        self.log_info(format!(
            "Switched {} -> {} to {new_label}",
            display_script_name(source_script),
            display_script_name(target_script)
        ));
        self.bump_graph();
        true
    }

    /// Sets (connects/reconnects) or clears (`None` -> `""`) the target of the exact
    /// `story.goto(...)` / `story.call(...)` statement at `source_line` in `source_script`.
    pub fn set_connection_target_at_line(
        &mut self,
        source_script: &str,
        source_line: usize,
        target_script: Option<&str>,
    ) -> bool {
        if let Some(target) = target_script
            && (source_script == target || !self.documents.contains_key(target))
        {
            return false;
        }
        let next_source = {
            let Some(doc) = self.documents.get_mut(source_script) else {
                return false;
            };
            doc.ensure_parsed();
            let Some(item) = doc.commands.iter().find(|cmd| {
                cmd.line == source_line && matches!(&cmd.fields, CommandFields::Navigate { .. })
            }) else {
                return false;
            };
            let CommandFields::Navigate { is_call, reset, .. } = &item.fields else {
                return false;
            };
            let new_target = match target_script {
                Some(t) => Self::format_relative_script_target(source_script, t),
                None => String::new(),
            };
            apply_command_edit(
                &doc.source,
                item,
                &CommandFields::Navigate {
                    is_call: *is_call,
                    target: new_target,
                    reset: reset.clone(),
                },
            )
        };
        let Some(next_source) = next_source else {
            return false;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(source_script) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
        }
        if changed {
            self.record_hks_undo_target(source_script);
        }
        self.refresh_script_cache(source_script);
        self.mark_draft_dirty();
        self.rebuild_graph();
        match target_script {
            Some(t) => self.log_info(format!(
                "Connected {}:{} -> {}",
                display_script_name(source_script),
                source_line,
                display_script_name(t)
            )),
            None => self.log_info(format!(
                "Unlinked {}:{}",
                display_script_name(source_script),
                source_line
            )),
        }
        self.bump_graph();
        true
    }

    /// Switches `story.goto` <-> `story.call` at the exact `source_line` in `source_script`.
    pub fn switch_connection_kind_at_line(
        &mut self,
        source_script: &str,
        source_line: usize,
    ) -> bool {
        let next_source = {
            let Some(doc) = self.documents.get_mut(source_script) else {
                return false;
            };
            doc.ensure_parsed();
            let Some(item) = doc.commands.iter().find(|cmd| {
                cmd.line == source_line && matches!(&cmd.fields, CommandFields::Navigate { .. })
            }) else {
                return false;
            };
            let CommandFields::Navigate {
                is_call,
                target,
                reset,
            } = &item.fields
            else {
                return false;
            };
            apply_command_edit(
                &doc.source,
                item,
                &CommandFields::Navigate {
                    is_call: !*is_call,
                    target: target.clone(),
                    reset: reset.clone(),
                },
            )
        };
        let Some(next_source) = next_source else {
            return false;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(source_script) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
        }
        if changed {
            self.record_hks_undo_target(source_script);
        }
        self.refresh_script_cache(source_script);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.bump_graph();
        true
    }

    /// Deletes the `story.goto` / `story.call` statement at `source_line` in `source_script`.
    pub fn delete_connection_at_line(&mut self, source_script: &str, source_line: usize) -> bool {
        let next_source = {
            let Some(doc) = self.documents.get_mut(source_script) else {
                return false;
            };
            doc.ensure_parsed();
            let Some(item) = doc.commands.iter().find(|cmd| {
                cmd.line == source_line && matches!(&cmd.fields, CommandFields::Navigate { .. })
            }) else {
                return false;
            };
            delete_command(&doc.source, item)
        };
        let Some(next_source) = next_source else {
            return false;
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(source_script) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            if self.active_tab.as_deref() == Some(source_script)
                && let Some(sel) = self.selected_command
                && sel >= doc.commands.len()
            {
                self.selected_command =
                    (!doc.commands.is_empty()).then_some(doc.commands.len().saturating_sub(1));
            }
        }
        if changed {
            self.record_hks_undo_target(source_script);
        }
        self.refresh_script_cache(source_script);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!(
            "Removed navigation command at {}:{}",
            display_script_name(source_script),
            source_line
        ));
        self.bump_graph();
        true
    }

    /// Returns the 1-based line number of the transition statement from `source_script` to `target_script`.
    pub fn find_connection_line(
        &mut self,
        source_script: &str,
        target_script: &str,
        is_call: bool,
    ) -> Option<usize> {
        let doc = self.documents.get_mut(source_script)?;
        doc.ensure_parsed();
        doc.commands.iter().rev().find_map(|cmd| match &cmd.fields {
            CommandFields::Navigate {
                is_call: cmd_is_call,
                target,
                ..
            } if *cmd_is_call == is_call
                && script_paths_match(&resolve_relative_script(source_script, target), target_script) =>
            {
                Some(cmd.line)
            }
            _ => None,
        })
    }

    /// Safely renames (or moves to a multi-level path) a script purely in memory, updates
    /// `assets.ui_scripts` for UI scripts, and automatically rewrites all `story.goto(...)`,
    /// `story.call(...)`, and `@module` references (`@scripts.<old>`, `@ui.<old>`, etc.) across
    /// the entire project.
    pub fn rename_script(&mut self, old_path: &str, raw_new_name: &str) -> Result<String, String> {
        if old_path == self.startup_script {
            return Err("Cannot rename startup script".to_string());
        }
        if !self.documents.contains_key(old_path) {
            return Err(format!("Script `{old_path}` does not exist"));
        }
        let cleaned = raw_new_name.trim().replace('\\', "/");
        let new_path = if cleaned.contains('/') {
            validate_new_script_rel_path(&cleaned)?
        } else {
            let stem = cleaned.trim_end_matches(".hks").trim_matches('/');
            let is_top_level = Path::new(old_path)
                .parent()
                .is_none_or(|p| p.as_os_str().is_empty());
            validate_module_segment(stem, is_top_level)?;
            let parent = Path::new(old_path)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if parent.is_empty() {
                format!("{stem}.hks")
            } else {
                format!("{parent}/{stem}.hks")
            }
        };
        if new_path == old_path {
            return Ok(new_path);
        }
        if self.documents.contains_key(&new_path) {
            return Err(format!("`{new_path}` already exists"));
        }

        let updated_refs =
            self.rename_scripts_batch(&[(old_path.to_string(), new_path.clone())]);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!(
            "Renamed {} -> {} ({updated_refs} ref(s) updated, unsaved)",
            display_script_name(old_path),
            display_script_name(&new_path)
        ));
        self.bump_graph();
        Ok(new_path)
    }

    /// Safely renames a folder (including multi-level subfolders like `act1/ch01` -> `act1/ch02`,
    /// `scripts/act1/ch01` -> `scripts/act2/ch01`, or `ui/menus` -> `ui/dialogs`) purely in memory,
    /// updates `assets.ui_scripts`, and rewrites all `story.goto`, `story.call`, and `@module`
    /// references across the project.
    pub fn rename_folder(
        &mut self,
        old_folder: &str,
        raw_new_folder: &str,
    ) -> Result<usize, String> {
        let old_clean = old_folder
            .trim()
            .replace('\\', "/")
            .trim_matches('/')
            .to_string();
        if old_clean.is_empty() {
            return Err("Old folder name cannot be empty".to_string());
        }
        let new_clean = raw_new_folder
            .trim()
            .replace('\\', "/")
            .trim_matches('/')
            .to_string();
        if new_clean.is_empty() {
            return Err("Invalid folder name `` (cannot be empty)".to_string());
        }
        validate_folder_segments(&new_clean)?;

        // Determine canonical project-relative folder prefixes for both old and new paths.
        let (old_rel_dir, new_rel_dir) = if old_clean.starts_with("scripts/") {
            let new_dir = if new_clean.starts_with("scripts/") || new_clean.starts_with("ui/") {
                new_clean.clone()
            } else {
                format!("scripts/{new_clean}")
            };
            (old_clean.clone(), new_dir)
        } else if old_clean.starts_with("ui/") {
            let new_dir = if new_clean.starts_with("ui/") || new_clean.starts_with("scripts/") {
                new_clean.clone()
            } else {
                format!("ui/{new_clean}")
            };
            (old_clean.clone(), new_dir)
        } else {
            let scripts_pref = format!("scripts/{old_clean}/");
            let has_under_scripts = self.documents.keys().any(|k| k.starts_with(&scripts_pref));
            let direct_pref = format!("{old_clean}/");
            let has_direct = self.documents.keys().any(|k| k.starts_with(&direct_pref));
            if has_under_scripts || !has_direct {
                let new_dir = if new_clean.starts_with("scripts/") || new_clean.starts_with("ui/") {
                    new_clean.clone()
                } else {
                    format!("scripts/{new_clean}")
                };
                (format!("scripts/{old_clean}"), new_dir)
            } else {
                (old_clean.clone(), new_clean.clone())
            }
        };

        if old_rel_dir == new_rel_dir {
            return Ok(0);
        }

        let old_prefix = format!("{old_rel_dir}/");
        let new_prefix = format!("{new_rel_dir}/");
        let pairs: Vec<(String, String)> = self
            .documents
            .keys()
            .filter(|p| p.starts_with(&old_prefix) && p.as_str() != self.startup_script)
            .map(|old_p| {
                let tail = old_p.strip_prefix(&old_prefix).unwrap_or(old_p);
                (old_p.clone(), format!("{new_prefix}{tail}"))
            })
            .collect();
        if pairs.is_empty() {
            return Err(format!("Folder `{old_folder}` has no scripts"));
        }
        let moving_from: HashSet<&str> = pairs.iter().map(|(o, _)| o.as_str()).collect();
        for (_, new_p) in &pairs {
            if self.documents.contains_key(new_p) && !moving_from.contains(new_p.as_str()) {
                return Err(format!("Target `{new_p}` already exists"));
            }
        }

        let total_refs = self.rename_scripts_batch(&pairs);

        // Migrate folder node positions, nested folder scopes, and selection.
        let old_story_folder = old_rel_dir
            .strip_prefix("scripts/")
            .unwrap_or(&old_rel_dir)
            .to_string();
        let new_story_folder = new_rel_dir
            .strip_prefix("scripts/")
            .unwrap_or(&new_rel_dir)
            .to_string();
        let remap_folder_name = |name: &str| -> Option<String> {
            if name == old_story_folder {
                Some(new_story_folder.clone())
            } else if let Some(rest) = name.strip_prefix(&format!("{old_story_folder}/")) {
                Some(format!("{new_story_folder}/{rest}"))
            } else {
                None
            }
        };

        let remap_pos_map = |map: &mut BTreeMap<String, Vec2>| {
            let to_move: Vec<(String, String)> = map
                .keys()
                .filter_map(|k| {
                    let f = k.strip_prefix("folder:")?;
                    let next_f = remap_folder_name(f)?;
                    Some((k.clone(), format!("folder:{next_f}")))
                })
                .collect();
            for (old_k, new_k) in to_move {
                if let Some(pos) = map.remove(&old_k) {
                    map.insert(new_k, pos);
                }
            }
        };
        remap_pos_map(&mut self.node_positions);
        for map in self.scoped_positions.values_mut() {
            remap_pos_map(map);
        }
        let scope_keys_to_move: Vec<(String, String)> = self
            .scoped_positions
            .keys()
            .filter_map(|k| {
                let f = k.strip_prefix("folder:")?;
                let next_f = remap_folder_name(f)?;
                Some((k.clone(), format!("folder:{next_f}")))
            })
            .collect();
        for (old_k, new_k) in scope_keys_to_move {
            if let Some(scope_map) = self.scoped_positions.remove(&old_k) {
                self.scoped_positions.insert(new_k, scope_map);
            }
        }
        if let GraphScope::Folder(f) = &self.graph_scope
            && let Some(next_f) = remap_folder_name(f)
        {
            self.graph_scope = GraphScope::Folder(next_f);
        }
        if let Some(sel) = self.selected_graph_node.as_deref()
            && let Some(f) = sel.strip_prefix("folder:")
            && let Some(next_f) = remap_folder_name(f)
        {
            self.selected_graph_node = Some(format!("folder:{next_f}"));
        }

        self.metadata_dirty = true;
        self.session_dirty = true;
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.log_info(format!(
            "Renamed folder `{old_story_folder}` -> `{new_story_folder}` ({} script(s), {total_refs} ref(s) updated, unsaved)",
            pairs.len()
        ));
        self.bump_graph();
        Ok(pairs.len())
    }

    fn rename_scripts_batch(&mut self, pairs: &[(String, String)]) -> usize {
        if pairs.is_empty() {
            return 0;
        }
        let old_doc_paths: Vec<String> = self.documents.keys().cloned().collect();
        let mut new_to_old: BTreeMap<String, String> = BTreeMap::new();
        let mut moved_docs: Vec<(String, ScriptDocument)> = Vec::with_capacity(pairs.len());
        let mut ui_list_changed = false;

        for (old_path, new_path) in pairs {
            let Some(mut doc) = self.documents.remove(old_path) else {
                continue;
            };
            self.graph_cache.remove(old_path);
            if self.root.join(old_path).is_file() {
                self.pending_deletes.insert(old_path.clone());
            }
            doc.path = new_path.clone();
            doc.dirty = true;
            new_to_old.insert(new_path.clone(), old_path.clone());
            moved_docs.push((new_path.clone(), doc));
        }

        for (new_path, doc) in moved_docs {
            let is_ui = doc.is_ui_script;
            let old_path = new_to_old
                .get(&new_path)
                .cloned()
                .unwrap_or_else(|| new_path.clone());
            self.pending_deletes.remove(&new_path);
            self.documents.insert(new_path.clone(), doc);
            self.refresh_script_cache(&new_path);

            // Sync `assets.ui_scripts` when a UI script is renamed/moved.
            if let Some(pos) = self.assets.ui_scripts.iter().position(|p| p == &old_path) {
                if is_ui {
                    self.assets.ui_scripts[pos] = new_path.clone();
                } else {
                    self.assets.ui_scripts.remove(pos);
                }
                ui_list_changed = true;
            } else if is_ui {
                self.assets.ui_scripts.push(new_path.clone());
                ui_list_changed = true;
            }

            // Migrate tabs, scope, selection, and saved node positions.
            for tab in &mut self.open_tabs {
                if tab == &old_path {
                    *tab = new_path.clone();
                }
            }
            if self.active_tab.as_deref() == Some(old_path.as_str()) {
                self.active_tab = Some(new_path.clone());
            }
            if matches!(&self.graph_scope, GraphScope::Script(p) if p == &old_path) {
                self.graph_scope = GraphScope::Script(new_path.clone());
            }
            let old_id = format!("script:{old_path}");
            let new_id = format!("script:{new_path}");
            if let Some(pos) = self.node_positions.remove(&old_id) {
                self.node_positions.insert(new_id.clone(), pos);
            }
            for scope_map in self.scoped_positions.values_mut() {
                if let Some(pos) = scope_map.remove(&old_id) {
                    scope_map.insert(new_id.clone(), pos);
                }
            }
            if let Some(cfg_pos) = self.scoped_positions.remove(&old_id) {
                self.scoped_positions.insert(new_id.clone(), cfg_pos);
            }
            if self.selected_graph_node.as_deref() == Some(old_id.as_str()) {
                self.selected_graph_node = Some(new_id);
            } else if self.selected_graph_node.as_deref() == Some(old_path.as_str()) {
                self.selected_graph_node = Some(new_path.clone());
            }
            for t in &mut self.recent_undo_targets {
                if let UndoTargetDoc::Hks(p) = t
                    && p == &old_path
                {
                    *p = new_path.clone();
                }
            }
            for t in &mut self.recent_redo_targets {
                if let UndoTargetDoc::Hks(p) = t
                    && p == &old_path
                {
                    *p = new_path.clone();
                }
            }
        }

        if ui_list_changed {
            self.assets.ui_scripts.sort();
            self.assets.ui_scripts.dedup();
            self.assets_revision = self.assets_revision.wrapping_add(1);
        }

        self.metadata_dirty = true;
        self.session_dirty = true;

        // Rewrite all `story.goto(...)`, `story.call(...)`, and `@module` references across
        // every document in the project.
        let candidate_paths: Vec<String> = self
            .documents
            .iter()
            .filter(|(_, d)| {
                d.source.contains('@')
                    || d.source.contains("story.goto")
                    || d.source.contains("story.call")
            })
            .map(|(p, _)| p.clone())
            .collect();
        let mut updated_refs = 0usize;
        for new_src_path in candidate_paths {
            let old_src_path = new_to_old
                .get(&new_src_path)
                .map(String::as_str)
                .unwrap_or(new_src_path.as_str());
            let new_source_opt = self.documents.get(&new_src_path).and_then(|d| {
                let (rewritten, count) = rewrite_script_module_refs(
                    old_src_path,
                    &new_src_path,
                    &d.source,
                    pairs,
                    &old_doc_paths,
                );
                if count > 0 {
                    Some((rewritten, count))
                } else {
                    None
                }
            });
            if let Some((rewritten, count)) = new_source_opt {
                let mut changed = false;
                if let Some(d) = self.documents.get_mut(&new_src_path) {
                    let prev_gen = d.source_generation;
                    d.apply_new_source(rewritten);
                    changed = d.source_generation != prev_gen;
                }
                if changed {
                    self.record_hks_undo_target(&new_src_path);
                }
                self.refresh_script_cache(&new_src_path);
                updated_refs += count;
            }
        }
        updated_refs
    }

    /// Toggles `// ` comment prefix on the currently selected command line (Cmd+/).
    pub fn toggle_comment_selected_command(&mut self) -> bool {
        let Some(path) = self.active_tab.clone() else {
            return false;
        };
        let Some(sel) = self.selected_command else {
            return false;
        };
        let next_source = {
            let Some(doc) = self.documents.get(&path) else {
                return false;
            };
            let Some(item) = doc.commands.get(sel) else {
                return false;
            };
            let line_start = doc.source[..item.span.start]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            let line_end = doc.source[item.span.end..]
                .find('\n')
                .map(|off| item.span.end + off)
                .unwrap_or(doc.source.len());
            let line_slice = &doc.source[line_start..line_end];
            // Only toggle single-line commands safely.
            if line_slice.contains('\n') {
                return false;
            }
            let indent_len = line_slice.len() - line_slice.trim_start().len();
            let indent = &line_slice[..indent_len];
            let body = &line_slice[indent_len..];
            let toggled = if let Some(uncommented) = body.strip_prefix("// ") {
                format!("{indent}{uncommented}")
            } else if let Some(uncommented) = body.strip_prefix("//") {
                format!("{indent}{uncommented}")
            } else {
                format!("{indent}// {body}")
            };
            let mut out = String::with_capacity(doc.source.len() + 4);
            out.push_str(&doc.source[..line_start]);
            out.push_str(&toggled);
            out.push_str(&doc.source[line_end..]);
            out
        };
        let mut changed = false;
        if let Some(doc) = self.documents.get_mut(&path) {
            let prev_gen = doc.source_generation;
            doc.apply_new_source(next_source);
            changed = doc.source_generation != prev_gen;
            let max_idx = doc.commands.len().saturating_sub(1);
            self.selected_command = (!doc.commands.is_empty()).then_some(sel.min(max_idx));
        }
        if changed {
            self.record_hks_undo_target(&path);
        }
        self.refresh_script_cache(&path);
        self.mark_draft_dirty();
        self.rebuild_graph();
        self.bump();
        true
    }

    pub fn auto_layout_graph(&mut self) {
        let key = scope_key(&self.graph_scope);
        self.scoped_positions.remove(&key);
        if self.graph_scope == GraphScope::Root {
            compute_auto_layout(&mut self.graph, &self.startup_script);
            self.node_positions.clear();
            for node in &self.graph.nodes {
                self.node_positions.insert(node.id.clone(), node.position);
            }
        }
        self.metadata_dirty = true;
        self.mark_draft_dirty();
        self.log_info("Auto-arranged Story Graph");
        self.bump_graph();
    }
}

fn validate_module_segment(seg: &str, is_top_level: bool) -> Result<(), String> {
    if seg.is_empty() || seg == "." || seg == ".." {
        return Err(format!("Invalid path segment `{seg}`"));
    }
    let norm = hiraku_script::project::normalize_module_segment(seg);
    if !hiraku_script::project::is_valid_module_segment(&norm)
        || hiraku_script::project::RESERVED_MODULE_SEGMENTS.contains(&norm.as_str())
        || (is_top_level && norm == "intrinsics")
    {
        return Err(format!(
            "Invalid name `{seg}` (must be a valid identifier and not reserved: root, super, self, id)"
        ));
    }
    Ok(())
}

fn validate_folder_segments(folder: &str) -> Result<(), String> {
    let segs: Vec<&str> = folder.split('/').collect();
    if segs.is_empty() || segs.iter().any(|s| s.is_empty()) {
        return Err(format!("Invalid folder path `{folder}`"));
    }
    for (idx, seg) in segs.iter().enumerate() {
        validate_module_segment(seg, idx == 0)?;
    }
    Ok(())
}

fn validate_new_script_rel_path(raw: &str) -> Result<String, String> {
    let normalized = raw
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string();
    if normalized.is_empty() || normalized.ends_with('/') {
        return Err(format!("Invalid script path `{raw}`"));
    }
    let no_ext = normalized.strip_suffix(".hks").unwrap_or(&normalized);
    let segs: Vec<&str> = no_ext.split('/').collect();
    if segs.is_empty() || segs.iter().any(|s| s.is_empty()) {
        return Err(format!("Invalid script path `{raw}`"));
    }
    for (idx, seg) in segs.iter().enumerate() {
        validate_module_segment(seg, idx == 0 && segs.len() == 1)?;
    }
    Ok(format!("{}.hks", segs.join("/")))
}

fn normalize_target_folder_path(raw: &str) -> Result<String, String> {
    let clean = raw
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_matches('/')
        .to_string();
    if clean.is_empty() {
        return Err("Folder path cannot be empty".to_string());
    }
    validate_folder_segments(&clean)?;
    if clean == "scripts" || clean == "ui" || clean.starts_with("scripts/") || clean.starts_with("ui/") {
        Ok(clean)
    } else {
        Ok(format!("scripts/{clean}"))
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn rewrite_script_module_refs(
    old_src_path: &str,
    new_src_path: &str,
    source: &str,
    rename_pairs: &[(String, String)],
    old_doc_paths: &[String],
) -> (String, usize) {
    let mut out = String::with_capacity(source.len() + 32);
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut count = 0usize;
    let src_dir_changed = Path::new(old_src_path).parent() != Path::new(new_src_path).parent();

    while i < len {
        // Skip line comments `// ...`
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        // Skip block comments `/* ... */`
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push_str(&source[start..i]);
            continue;
        }
        // Skip string literals `"..."` respecting `\` escapes
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }

        // Legacy quoted `story.goto("...")` / `story.call("...")` targets
        let rest = &source[i..];
        let is_nav_call = (rest.starts_with("story.goto") || rest.starts_with("story.call"))
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && (i + 10 >= len || !is_ident_byte(bytes[i + 10]));
        if is_nav_call {
            let after_fn = i + 10;
            let tail = &source[after_fn..];
            let ws1 = tail.len() - tail.trim_start().len();
            let tail_after_ws1 = &tail[ws1..];
            if let Some(after_paren) = tail_after_ws1.strip_prefix('(') {
                let ws2 = after_paren.len() - after_paren.trim_start().len();
                let after_ws2 = &after_paren[ws2..];
                if let Some(after_quote) = after_ws2.strip_prefix('"')
                    && let Some(end_q) = after_quote.find('"')
                {
                    let lit = &after_quote[..end_q];
                    let resolved = resolve_relative_script(old_src_path, lit);
                    if let Some((_, new_target)) = rename_pairs
                        .iter()
                        .find(|(old_t, _)| script_paths_match(&resolved, old_t))
                    {
                        let replacement =
                            EditorProject::format_relative_script_target(new_src_path, new_target);
                        let quote_start_in_tail = ws1 + 1 + ws2;
                        let quote_end_in_tail = quote_start_in_tail + 1 + end_q + 1;
                        out.push_str(&source[i..after_fn]);
                        out.push_str(&tail[..quote_start_in_tail]);
                        out.push_str(&replacement);
                        i = after_fn + quote_end_in_tail;
                        count += 1;
                        continue;
                    }
                }
            }
            out.push_str(&source[i..after_fn]);
            i = after_fn;
            continue;
        }

        // `@module` references anywhere in code (`@scripts.foo`, `@ui.bar.view`, `@root.x`, `@super.y`, `@local`)
        if bytes[i] == b'@' && (i == 0 || !is_ident_byte(bytes[i - 1])) {
            let start = i;
            let mut end = i + 1;
            while end < len && (is_ident_byte(bytes[end]) || bytes[end] == b'.') {
                end += 1;
            }
            // Do not consume trailing dots not followed by an identifier segment.
            while end > start + 1 && bytes[end - 1] == b'.' {
                end -= 1;
            }
            let raw_chain = &source[start..end];
            let body = &raw_chain[1..];
            let segments: Vec<&str> = body.split('.').collect();
            if !body.is_empty() && segments.iter().all(|s| !s.is_empty()) {
                let min_prefix = if matches!(segments[0], "root" | "super") {
                    2
                } else {
                    1
                };
                let mut matched = false;
                if segments.len() >= min_prefix {
                    for prefix_len in (min_prefix..=segments.len()).rev() {
                        let cand = format!("@{}", segments[..prefix_len].join("."));
                        let resolved_old = resolve_relative_script(old_src_path, &cand);
                        let mapped_target = rename_pairs
                            .iter()
                            .find(|(old_t, _)| script_paths_match(&resolved_old, old_t))
                            .map(|(_, new_t)| new_t.as_str());
                        let target_to_format = if let Some(new_t) = mapped_target {
                            Some(new_t)
                        } else if src_dir_changed {
                            old_doc_paths
                                .iter()
                                .find(|p| script_paths_match(&resolved_old, p))
                                .filter(|actual| {
                                    let resolved_new =
                                        resolve_relative_script(new_src_path, &cand);
                                    !script_paths_match(&resolved_new, actual)
                                })
                                .map(String::as_str)
                        } else {
                            None
                        };
                        if let Some(target_path) = target_to_format {
                            let mut replacement = EditorProject::format_relative_script_target(
                                new_src_path,
                                target_path,
                            );
                            for suffix_seg in &segments[prefix_len..] {
                                replacement.push('.');
                                replacement.push_str(suffix_seg);
                            }
                            if replacement != raw_chain {
                                out.push_str(&replacement);
                                count += 1;
                            } else {
                                out.push_str(raw_chain);
                            }
                            i = end;
                            matched = true;
                            break;
                        }
                    }
                }
                if matched {
                    continue;
                }
            }
            out.push('@');
            i += 1;
            continue;
        }

        // Copy UTF-8 char safely.
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn byte_offset_to_line_col(source: &str, byte_offset: usize) -> (usize, usize) {
    let clamped = byte_offset.min(source.len());
    let prefix = &source[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix
        .rsplit_once('\n')
        .map_or(prefix.chars().count(), |(_, tail)| tail.chars().count())
        + 1;
    (line, col)
}

fn collect_project_files(
    root: &Path,
    dir: &Path,
    docs: &mut BTreeMap<String, ScriptDocument>,
    assets: &mut AssetCatalogIndex,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if name.starts_with('.') || name == "target" {
            continue;
        }
        if path.is_dir() {
            collect_project_files(root, &path, docs, assets);
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");

        if rel_str.ends_with(".hks") {
            if let Ok(source) = fs::read_to_string(&path) {
                if super::graph::is_ui_script_source(&source) {
                    assets.ui_scripts.push(rel_str.clone());
                }
                docs.insert(
                    rel_str.clone(),
                    ScriptDocument::from_source_lazy(rel_str, source, false),
                );
            }
        } else if rel_str.ends_with(".texture.hson") {
            assets.textures.push(rel_str);
        } else if rel_str.ends_with(".char.hson") {
            assets.characters.push(rel_str);
        } else if rel_str.ends_with(".ogg")
            || rel_str.ends_with(".wav")
            || rel_str.ends_with(".flac")
            || rel_str.ends_with(".mp3")
            || rel_str.ends_with(".opus")
        {
            assets.audio.push(rel_str);
        } else if rel_str.ends_with(".ttf")
            || rel_str.ends_with(".otf")
            || rel_str.ends_with(".ttc")
        {
            assets.fonts.push(rel_str);
        }
    }
}

fn collect_project_assets_only(root: &Path, dir: &Path, assets: &mut AssetCatalogIndex) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if name.starts_with('.') || name == "target" {
            continue;
        }
        if path.is_dir() {
            collect_project_assets_only(root, &path, assets);
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");

        if rel_str.ends_with(".hks") {
            if let Ok(source) = fs::read_to_string(&path)
                && super::graph::is_ui_script_source(&source)
            {
                assets.ui_scripts.push(rel_str);
            }
        } else if rel_str.ends_with(".texture.hson") {
            assets.textures.push(rel_str);
        } else if rel_str.ends_with(".char.hson") {
            assets.characters.push(rel_str);
        } else if rel_str.ends_with(".ogg")
            || rel_str.ends_with(".wav")
            || rel_str.ends_with(".flac")
            || rel_str.ends_with(".mp3")
            || rel_str.ends_with(".opus")
        {
            assets.audio.push(rel_str);
        } else if rel_str.ends_with(".ttf")
            || rel_str.ends_with(".otf")
            || rel_str.ends_with(".ttc")
        {
            assets.fonts.push(rel_str);
        }
    }
}

fn validate_character_pose_diag(
    assets: &AssetCatalogIndex,
    preview_catalog: Option<&hiraku_engine::authoring::AuthoringPreviewCatalog>,
    path: &str,
    line: usize,
    char_id: &str,
    pose_name: &str,
    out: &mut Vec<EditorDiagnostic>,
) {
    if let Some(catalog) = preview_catalog {
        if let Err(err) = catalog.compose_character(char_id, &[pose_name.to_string()]) {
            out.push(EditorDiagnostic {
                path: path.to_string(),
                line: Some(line),
                column: None,
                message: err,
            });
        }
        return;
    }
    if let Some(ch) = assets
        .engine_catalog
        .characters
        .iter()
        .find(|c| c.id == char_id)
        && !ch.poses.iter().any(|p| p == pose_name)
    {
        out.push(EditorDiagnostic {
            path: path.to_string(),
            line: Some(line),
            column: None,
            message: format!("character `{char_id}` has no pose named `{pose_name}`"),
        });
    }
}

fn collect_actor_bindings_from_source(source: &str, out: &mut BTreeMap<String, String>) {
    if !source.contains("char(") {
        return;
    }
    let Ok(program) = hiraku_script::parse_program(source) else {
        return;
    };
    collect_actor_bindings_from_stmts(&program.statements, out);
}

fn collect_actor_bindings_from_stmts(
    stmts: &[hiraku_script::ast::Stmt],
    out: &mut BTreeMap<String, String>,
) {
    use hiraku_script::ast::Stmt;
    for stmt in stmts {
        if let Stmt::Let { name, value, .. } | Stmt::Global { name, value: Some(value), .. } = stmt
            && let Some(char_id) = extract_char_call_id(value)
        {
            out.insert(name.clone(), char_id);
        }
        if !matches!(stmt, Stmt::Function { .. }) {
            stmt.visit_blocks(|block, _| collect_actor_bindings_from_stmts(&block.statements, out));
        }
    }
}

fn extract_char_call_id(expr: &hiraku_script::ast::Expr) -> Option<String> {
    use hiraku_script::ast::ExprKind;
    let mut cur = expr;
    loop {
        match &cur.kind {
            ExprKind::Call {
                callee, arguments, ..
            } => match &callee.kind {
                ExprKind::Ident(name) if name == "char" => {
                    if let Some(arg) = arguments.first()
                        && let ExprKind::String { value, .. } = &arg.value.kind
                        && !value.trim().is_empty()
                    {
                        return Some(value.trim().to_string());
                    }
                    return None;
                }
                ExprKind::Member { object, .. } | ExprKind::SafeMember { object, .. } => {
                    cur = object;
                }
                _ => return None,
            },
            ExprKind::Member { object, .. } | ExprKind::SafeMember { object, .. } => {
                cur = object;
            }
            _ => return None,
        }
    }
}

fn extract_pose_calls_from_source(
    source: &str,
    local_bindings: &BTreeMap<String, String>,
    global_bindings: &BTreeMap<String, String>,
) -> Vec<(usize, String, String)> {
    let Ok(program) = hiraku_script::parse_program(source) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_pose_calls_from_stmts(
        source,
        &program.statements,
        local_bindings,
        global_bindings,
        &mut out,
    );
    out
}

fn collect_pose_calls_from_stmts(
    source: &str,
    stmts: &[hiraku_script::ast::Stmt],
    local_bindings: &BTreeMap<String, String>,
    global_bindings: &BTreeMap<String, String>,
    out: &mut Vec<(usize, String, String)>,
) {
    use hiraku_script::ast::Stmt;
    for stmt in stmts {
        match stmt {
            Stmt::Expr(value) | Stmt::Let { value, .. } | Stmt::Assign { value, .. }
            | Stmt::Return { value: Some(value), .. } | Stmt::Global { value: Some(value), .. } => {
                collect_pose_calls_from_expr(source, value, local_bindings, global_bindings, out);
            }
            _ => {}
        }
        if !matches!(stmt, Stmt::Function { .. }) {
            stmt.visit_blocks(|block, _| {
                collect_pose_calls_from_stmts(source, &block.statements, local_bindings, global_bindings, out);
            });
        }
    }
}

fn collect_pose_calls_from_expr(
    source: &str,
    expr: &hiraku_script::ast::Expr,
    local_bindings: &BTreeMap<String, String>,
    global_bindings: &BTreeMap<String, String>,
    out: &mut Vec<(usize, String, String)>,
) {
    use hiraku_script::ast::ExprKind;
    match &expr.kind {
        ExprKind::Call {
            callee,
            arguments,
            ..
        } => {
            if let ExprKind::Member { object, name } = &callee.kind {
                if name == "pose"
                    && let Some(arg) = arguments.first()
                    && let ExprKind::String { value: pose, .. } = &arg.value.kind
                    && !pose.trim().is_empty()
                    && let Some(char_id) =
                        resolve_expr_actor_id(object, local_bindings, global_bindings)
                {
                    let (line, _) = byte_offset_to_line_col(source, arg.value.span.start);
                    out.push((line, char_id, pose.trim().to_string()));
                }
                collect_pose_calls_from_expr(source, object, local_bindings, global_bindings, out);
            } else {
                collect_pose_calls_from_expr(source, callee, local_bindings, global_bindings, out);
            }
            for arg in arguments {
                collect_pose_calls_from_expr(
                    source,
                    &arg.value,
                    local_bindings,
                    global_bindings,
                    out,
                );
            }
        }
        ExprKind::If { condition, .. } => {
            collect_pose_calls_from_expr(source, condition, local_bindings, global_bindings, out);
        }
        _ => {}
    }
}

fn resolve_expr_actor_id(
    expr: &hiraku_script::ast::Expr,
    local_bindings: &BTreeMap<String, String>,
    global_bindings: &BTreeMap<String, String>,
) -> Option<String> {
    use hiraku_script::ast::ExprKind;
    if let Some(id) = extract_char_call_id(expr) {
        return Some(id);
    }
    let mut cur = expr;
    loop {
        match &cur.kind {
            ExprKind::Ident(var_name) => {
                return local_bindings
                    .get(var_name)
                    .or_else(|| global_bindings.get(var_name))
                    .cloned();
            }
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Member { object, .. } | ExprKind::SafeMember { object, .. } => {
                    cur = object;
                }
                _ => return None,
            },
            ExprKind::Member { object, .. } | ExprKind::SafeMember { object, .. } => {
                cur = object;
            }
            _ => return None,
        }
    }
}

fn extract_ui_set_choice_target(source: &str) -> Option<String> {
    let parsed = hiraku_script::parse_program(source).ok()?;
    for stmt in &parsed.statements {
        if let hiraku_script::ast::Stmt::Expr(expr) = stmt
            && let Some(target) = find_ui_set_choice_in_expr(expr)
        {
            return Some(target);
        }
    }
    None
}

fn find_ui_set_choice_in_expr(expr: &hiraku_script::ast::Expr) -> Option<String> {
    use hiraku_script::ast::ExprKind;
    if let ExprKind::Call {
        callee, arguments, ..
    } = &expr.kind
        && let ExprKind::Member { object, name } = &callee.kind
        && matches!(&object.kind, ExprKind::Ident(n) if n == "ui")
        && name == "set"
        && arguments.len() == 2
        && let ExprKind::Symbol(role) = &arguments[0].value.kind
        && role == "choice"
    {
        if let Some((anchor, segments)) = super::graph::flatten_at_module_ref(&arguments[1].value)
            && segments.len() >= 2
        {
            // Drop the trailing exported function name (e.g. `@ui.choice.choice` -> `@ui.choice`)
            let mut out = String::from("@");
            match anchor {
                hiraku_script::ast::ModuleAnchor::Local => {}
                hiraku_script::ast::ModuleAnchor::Root => out.push_str("root."),
                hiraku_script::ast::ModuleAnchor::Super => out.push_str("super."),
            }
            out.push_str(&segments[..segments.len() - 1].join("."));
            return Some(out);
        }
        if let ExprKind::String { value: path, .. } = &arguments[1].value.kind {
            return Some(path.clone());
        }
    }
    None
}

/// Parses `choiceOptions { index: Int, label: String, <name>: <Type> -> ... }` from a choice UI source.
/// Returns `Some((name, type_name))` when a 3rd parameter is declared, or `None` for 2-param UIs.
fn parse_choice_options_third_param(source: &str) -> Option<(String, String)> {
    let idx = source.find("choiceOptions")?;
    let rest = &source[idx + "choiceOptions".len()..];
    let brace = rest.find('{')?;
    let after_brace = &rest[brace + 1..];
    let arrow = after_brace.find("->")?;
    let header = after_brace[..arrow].trim();
    if header.contains('\n') && header.contains('}') {
        return None;
    }
    let params: Vec<&str> = header
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let third = params.get(2)?;
    let (name, ty) = match third.split_once(':') {
        Some((n, t)) => (n.trim().to_string(), t.trim().to_string()),
        None => (third.trim().to_string(), "Value".to_string()),
    };
    (!name.is_empty()).then_some((name, ty))
}

fn unquote_hks_literal(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let inner = trimmed.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                other => out.push(other),
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

/// Losslessly replaces or inserts a top-level `key: value,` entry inside an HSON map file
/// (such as `settings.hson`), preserving all surrounding comments and nested blocks.
fn patch_hson_top_level_field(source: &str, key: &str, value: &str) -> String {
    let mut depth = 0i32;
    let mut lines: Vec<String> = source.lines().map(ToString::to_string).collect();
    let mut replaced = false;
    let quoted_key = format!("\"{key}\"");
    for line in &mut lines {
        let trimmed = line.trim_start();
        let before_depth = depth;
        for ch in trimmed.chars() {
            match ch {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
        }
        if before_depth == 1
            && (trimmed.starts_with(&format!("{key}:"))
                || trimmed.starts_with(&format!("{key} :"))
                || trimmed.starts_with(&format!("{quoted_key}:"))
                || trimmed.starts_with(&format!("{quoted_key} :")))
        {
            let indent_len = line.len() - trimmed.len();
            let indent = &line[..indent_len];
            *line = format!("{indent}{key}: {value},");
            replaced = true;
            break;
        }
    }
    if !replaced {
        if let Some(close_idx) = lines.iter().rposition(|l| l.trim() == "}") {
            lines.insert(close_idx, format!("    {key}: {value},"));
        } else {
            lines.push(format!("    {key}: {value},"));
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDemoCopy(PathBuf);
    impl TempDemoCopy {
        fn new() -> Self {
            let src_demo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("demo_project");
            let dst = std::env::temp_dir().join(format!(
                "hiraku_editor_demo_test_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fn copy_tree(src: &Path, dst: &Path) {
                fs::create_dir_all(dst).unwrap();
                for entry in fs::read_dir(src).unwrap().flatten() {
                    let p = entry.path();
                    let out = dst.join(entry.file_name());
                    if p.is_dir() {
                        copy_tree(&p, &out);
                    } else if p.is_file() {
                        fs::copy(&p, &out).unwrap();
                    }
                }
            }
            fs::create_dir_all(&dst).unwrap();
            fs::copy(src_demo.join("project.hson"), dst.join("project.hson")).unwrap();
            copy_tree(&src_demo.join("project"), &dst.join("project"));
            Self(dst)
        }
    }
    impl Drop for TempDemoCopy {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn loads_demo_project_and_passes_engine_diagnostics() {
        let demo = TempDemoCopy::new();
        let demo_dir = &demo.0;
        let mut project = EditorProject::load_directory(demo_dir);
        assert_eq!(project.root, canonicalize_clean(&demo_dir.join("project")));
        assert!(project.documents.contains_key("startup.hks"));
        assert!(project.documents.contains_key("scripts/entry.hks"));
        assert!(project.graph.nodes.len() >= 5);
        project.run_diagnostics();
        assert!(
            project.diagnostics.is_empty(),
            "demo_project diagnostics: {:?}",
            project.diagnostics
        );
        hiraku_engine::validate_configured_story_project(
            &project.root,
            "settings.hson",
            "startup.hks",
        )
        .expect("demo_project/project should pass full hiraku_engine validation");
    }

    #[test]
    fn edit_command_updates_graph_and_supports_undo_redo() {
        let demo = TempDemoCopy::new();
        let mut project = EditorProject::load_directory(&demo.0);
        project.open_script("scripts/entry.hks");
        let orig = project.active_doc().unwrap().source.clone();

        project.insert_command(NewCommandPreset::Dialogue);
        assert!(project.has_dirty_documents());
        assert_ne!(project.active_doc().unwrap().source, orig);

        assert!(project.undo_active());
        assert_eq!(project.active_doc().unwrap().source, orig);
        assert!(!project.has_dirty_documents());

        assert!(project.redo_active());
        assert!(project.has_dirty_documents());
    }

    #[test]
    fn scaffolded_workspace_validates_with_engine_and_persists_node_positions() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_scaffold_engine_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let ws_root =
            super::super::workspace::scaffold_new_project(&tmp, "Moonlit Tale", (1920, 1080))
                .expect("scaffold project");
        let mut project = EditorProject::load_directory(&ws_root);
        assert_eq!(project.workspace_root, ws_root);
        assert_eq!(project.root, ws_root.join("project"));
        assert_eq!(project.name, "Moonlit Tale");
        assert_eq!(project.canvas_size, (1920, 1080));

        project.run_diagnostics();
        assert!(
            project.diagnostics.is_empty(),
            "scaffolded project diagnostics: {:?}",
            project.diagnostics
        );
        hiraku_engine::validate_configured_story_project(
            &project.root,
            "settings.hson",
            "startup.hks",
        )
        .expect("scaffolded project/ should pass full hiraku_engine validation");

        // Drag a node in Root scope and one in Script scope, then persist & reload.
        project.set_node_position("script:startup.hks".into(), Vec2::new(412.0, 228.0));
        project.enter_script_scope("scripts/entry.hks".into());
        project.set_node_position("block:0".into(), Vec2::new(64.0, 96.0));
        project.persist_metadata_and_session(360.0, 320.0, 0.45);

        let reloaded = EditorProject::load_directory(&ws_root);
        assert_eq!(
            reloaded.node_positions.get("script:startup.hks").copied(),
            Some(Vec2::new(412.0, 228.0))
        );
        assert_eq!(
            reloaded.graph_scope,
            GraphScope::Script("scripts/entry.hks".into())
        );
        assert_eq!(
            reloaded
                .positions_for_scope(&GraphScope::Script("scripts/entry.hks".into()))
                .and_then(|m| m.get("block:0").copied()),
            Some(Vec2::new(64.0, 96.0))
        );
        assert_eq!(reloaded.initial_session.left_width, 360.0);

        // Create script purely in memory, verify `project/` stays untouched until Save,
        // verify `temp/drafts/` crash recovery roundtrips, then save and defer-delete cleanly.
        let mut p2 = EditorProject::load_directory(&ws_root);
        let created = p2.create_new_script_at(None, Some(Vec2::new(777.0, 333.0)));
        assert!(
            !p2.root.join(&created).exists(),
            "new script must stay in memory until explicit Save"
        );
        assert!(p2.has_unsaved_changes());
        assert_eq!(
            p2.node_positions.get(&format!("script:{created}")).copied(),
            Some(Vec2::new(777.0, 333.0))
        );

        // Simulate debounced async write to `temp/drafts/` and reload recovery.
        let snap = p2.build_draft_snapshot();
        crate::model::save_draft_snapshot(&p2.structure.drafts_dir(), &snap)
            .expect("draft snapshot should persist under temp/drafts/");
        let mut recovered = EditorProject::load_directory(&ws_root);
        assert!(recovered.pending_recovery_drafts.is_some());
        assert!(recovered.apply_recovered_drafts() >= 1);
        assert!(recovered.documents.contains_key(&created));

        // Explicit Save flushes to `project/` and clears `temp/drafts/`.
        recovered.save_all_dirty().expect("save should flush to project/");
        assert!(recovered.root.join(&created).is_file());
        assert!(!recovered.has_unsaved_changes());
        assert!(crate::model::load_draft_snapshot(&recovered.structure.drafts_dir()).is_none());

        // Deferred delete keeps `project/` intact until explicit Save; startup stays protected.
        assert!(!recovered.delete_script("startup.hks"), "startup script must be protected");
        assert!(recovered.delete_script(&created));
        assert!(!recovered.documents.contains_key(&created));
        assert!(
            recovered.root.join(&created).is_file(),
            "deletion must remain pending until explicit Save"
        );
        recovered.save_all_dirty().expect("save should execute pending deletes");
        assert!(!recovered.root.join(&created).exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn wire_authoring_and_safe_rename_rewrite_references_and_support_undo() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_wire_rename_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ws_root = crate::model::scaffold_new_project(&tmp, "WireTest", (1920, 1080))
            .expect("scaffold should succeed");
        let mut project = EditorProject::load_directory(&ws_root);

        // Create two in-memory scripts and connect them via Navigate port -> Switch to Call -> Rename -> Disconnect.
        let s1 = project.create_new_script_at(None, Some(Vec2::new(300.0, 100.0)));
        let s2 = project.create_new_script_at(None, Some(Vec2::new(620.0, 100.0)));
        project.open_script(&s1);
        project.insert_command(NewCommandPreset::Navigate);
        let nav_line = project.documents[&s1].commands[project.selected_command.unwrap()].line;
        assert!(project.set_connection_target_at_line(&s1, nav_line, Some(&s2)));
        assert!(project.documents[&s1].source.contains("story.goto(@scene_2)"));
        assert!(project.graph.edges.iter().any(|e| {
            e.source_node_id == format!("script:{s1}")
                && e.target_node_id == format!("script:{s2}")
                && !e.is_call
        }));

        assert!(project.switch_script_connection_kind(&s1, &s2, false));
        assert!(project.documents[&s1].source.contains("story.call(@scene_2)"));
        assert!(project.graph.edges.iter().any(|e| {
            e.source_node_id == format!("script:{s1}")
                && e.target_node_id == format!("script:{s2}")
                && e.is_call
        }));

        // Safe rename must rewrite `story.call(@scene_2)` -> `story.call(@climax)` automatically.
        let renamed = project
            .rename_script(&s2, "climax")
            .expect("rename should succeed");
        assert_eq!(renamed, "scripts/climax.hks");
        assert!(project.documents[&s1].source.contains("story.call(@climax)"));
        assert!(project.graph.edges.iter().any(|e| {
            e.source_node_id == format!("script:{s1}")
                && e.target_node_id == "script:scripts/climax.hks"
                && e.is_call
        }));

        // Reserved module segment names must be rejected cleanly on rename.
        assert!(project.rename_script(&renamed, "root").is_err());
        assert!(project.rename_script(&renamed, "super").is_err());
        assert!(project.rename_script(&renamed, "bad name").is_err());
        assert!(project.rename_script(&renamed, "123bad").is_err());

        // Disconnect removes the call statement cleanly and updates graph edges.
        assert!(project.disconnect_scripts(&s1, &renamed, true));
        assert!(!project.documents[&s1].source.contains("climax"));

        // Comment toggle comments & uncomments selected command cleanly.
        project.open_script(&s1);
        project.select_command(Some(0));
        assert!(project.toggle_comment_selected_command());
        assert!(project.toggle_comment_selected_command());

        // `project/` must still be completely untouched until explicit Save.
        assert!(!project.root.join(&s1).exists());
        assert!(!project.root.join(&renamed).exists());
        project.save_all_dirty().expect("save should succeed");
        assert!(project.root.join(&s1).is_file());
        assert!(project.root.join(&renamed).is_file());

        // Regression test: creating a new script inside Root or Folder scope must NEVER move existing nodes.
        let before_root: BTreeMap<String, Vec2> = project
            .graph
            .nodes
            .iter()
            .map(|n| (n.id.clone(), n.position))
            .collect();
        let _s3 = project.create_new_script_at(None, Some(Vec2::new(980.0, 420.0)));
        for (id, prev_pos) in &before_root {
            let now_pos = project.graph.node(id).map(|n| n.position);
            assert_eq!(
                now_pos,
                Some(*prev_pos),
                "existing root node `{id}` must not move when creating a new script"
            );
        }

        // Folder scope: create folder with 2 scripts, enter folder, snapshot positions, then add 3rd script.
        let f1 = project.create_new_script_at(Some("route_x"), None);
        let f2 = project.create_new_script_at(Some("route_x"), None);
        project.open_script(&f1);
        project.insert_command(NewCommandPreset::Navigate);
        let f1_nav_line = project.documents[&f1].commands[project.selected_command.unwrap()].line;
        assert!(project.set_connection_target_at_line(&f1, f1_nav_line, Some(&f2)));
        project.enter_folder_scope("route_x".to_string());
        // Clear any pre-existing folder positions to reproduce entering an untouched folder.
        project.scoped_positions.remove("folder:route_x");
        let before_folder_graph = build_folder_subgraph_cached(
            |p| project.documents.get(p).map(|d| d.source.as_str()),
            &project.graph_cache,
            "route_x",
            &project.startup_script,
            &project.script_may_return,
            project.positions_for_scope(&project.graph_scope),
        );
        let before_folder: BTreeMap<String, Vec2> = before_folder_graph
            .nodes
            .iter()
            .map(|n| (n.id.clone(), n.position))
            .collect();
        let f3 = project.create_new_script_at(Some("route_x"), Some(Vec2::new(820.0, 260.0)));
        let after_folder_graph = build_folder_subgraph_cached(
            |p| project.documents.get(p).map(|d| d.source.as_str()),
            &project.graph_cache,
            "route_x",
            &project.startup_script,
            &project.script_may_return,
            project.positions_for_scope(&project.graph_scope),
        );
        for (id, prev_pos) in &before_folder {
            assert_eq!(
                after_folder_graph.node(id).map(|n| n.position),
                Some(*prev_pos),
                "existing folder node `{id}` must stay stationary when adding `{f3}`"
            );
        }
        assert_eq!(
            after_folder_graph
                .node(&format!("script:{f3}"))
                .map(|n| n.position),
            Some(Vec2::new(820.0, 260.0))
        );

        // Unconnected Goto & Call ports from Command List can coexist, bind by line, and unlink cleanly.
        project.open_script(&f3);
        project.insert_command(NewCommandPreset::Navigate);
        project.insert_command(NewCommandPreset::Call);
        let f3_graph = build_folder_subgraph_cached(
            |p| project.documents.get(p).map(|d| d.source.as_str()),
            &project.graph_cache,
            "route_x",
            &project.startup_script,
            &project.script_may_return,
            project.positions_for_scope(&project.graph_scope),
        );
        let f3_node = f3_graph
            .node(&format!("script:{f3}"))
            .expect("f3 node should exist");
        let unconnected: Vec<_> = f3_node
            .outgoing_ports
            .iter()
            .filter(|p| p.is_unconnected)
            .collect();
        assert_eq!(unconnected.len(), 2, "both Goto and Call must appear as unconnected ports");
        let goto_line = unconnected.iter().find(|p| !p.is_call).unwrap().source_line;
        let call_line = unconnected.iter().find(|p| p.is_call).unwrap().source_line;
        assert!(project.set_connection_target_at_line(&f3, goto_line, Some(&f1)));
        assert!(project.set_connection_target_at_line(&f3, call_line, Some(&f2)));
        assert!(project.documents[&f3].source.contains("story.goto(@scene_1)"));
        assert!(project.documents[&f3].source.contains("story.call(@scene_2)"));
        assert!(project.set_connection_target_at_line(&f3, goto_line, None));
        assert!(project.documents[&f3].source.contains("story.goto(\"\")"));
        // Reconnect before validating the whole project with `hiraku_engine`,
        // since `story.goto` requires a `Module` target (`@scene_1`), not `""`.
        assert!(project.set_connection_target_at_line(&f3, goto_line, Some(&f1)));
        assert!(project.documents[&f3].source.contains("story.goto(@scene_1)"));

        // Regression test: in-memory VfsOverlay validates both `startup.hks` and newly created
        // unsaved folder/scripts directly in `hiraku_engine` with zero temp disk staging or symlinks.
        let unsaved_folder_script =
            project.create_new_folder_script_at(Some(Vec2::new(500.0, 500.0)));
        assert!(!project.root.join(&unsaved_folder_script).exists());
        let orig_startup = fs::read_to_string(project.root.join("startup.hks")).unwrap();
        hiraku_engine::validate_configured_story_project_with_overlay(
            &project.root,
            "settings.hson",
            "startup.hks",
            project.build_vfs_overlay(),
            None,
        )
        .expect("project with in-memory VfsOverlay must pass full hiraku_engine validation");
        hiraku_engine::validate_configured_story_project_with_overlay(
            &project.root,
            "settings.hson",
            "startup.hks",
            project.build_vfs_overlay(),
            Some(&unsaved_folder_script),
        )
        .expect("unsaved script inside new folder must run directly via VfsOverlay");
        assert_eq!(
            fs::read_to_string(project.root.join("startup.hks")).unwrap(),
            orig_startup,
            "VfsOverlay preview must never modify project/ files"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn engine_asset_catalog_and_choice_params_diagnostics_work_end_to_end() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_advise_diag_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let ws = super::super::workspace::scaffold_new_project(&tmp, "DiagTest", (1920, 1080))
            .expect("scaffold");

        // Write a texture descriptor whose engine `name` differs from its filename!
        let bg_dir = ws.join("project/textures/backgrounds");
        fs::create_dir_all(&bg_dir).unwrap();
        fs::write(bg_dir.join("Background_019_002.png"), b"").unwrap();
        fs::write(
            bg_dir.join("Background_019_002.texture.hson"),
            ".{ name: \"bg/019/002\", image: \"Background_019_002.png\" }\n",
        )
        .unwrap();

        // Switch choice UI to require a 3rd parameter `danger: Bool`.
        fs::write(
            ws.join("project/ui/choice.hks"),
            "global fn view() -> UiNode {\n    canvas {\n        choiceOptions { index: Int, label: String, danger: Bool ->\n            button(index) { text(label) }\n        }\n    }\n}\n",
        )
        .unwrap();

        // Author entry.hks with one valid bg, one missing bg, and one choice option missing `.params(...)`.
        fs::write(
            ws.join("project/scripts/entry.hks"),
            "bg(\"bg/019/002\").frame(50, 50, 1.125, 0, 1).time(300ms)\nbg(\"bg/default\").time(500ms)\nchoice(\"Pick\") {\n    option(\"One\") {\n        \"Narrator\": \"Hi\"\n    }\n    option(\"Two\").params(false) {\n        \"Narrator\": \"Bye\"\n    }\n}\n",
        )
        .unwrap();

        let mut project = EditorProject::load_directory(&ws);
        // Engine catalog resolves the descriptor's `name` (`bg/019/002`), NOT `backgrounds/Background_019_002`.
        assert!(project.assets.has_texture_id("bg/019/002"));
        assert!(!project.assets.has_texture_id("backgrounds/Background_019_002"));
        assert_eq!(
            project.assets.default_background_id().as_deref(),
            Some("bg/019/002")
        );

        let req = project
            .detect_choice_param_requirement()
            .expect("should detect danger: Bool from choice.hks");
        assert_eq!(req.name, "danger");
        assert_eq!(req.type_name, "Bool");

        project.run_diagnostics();
        assert!(
            project.diagnostics.iter().any(|d| d.path == "scripts/entry.hks"
                && d.line == Some(2)
                && d.message.contains("bg/default")),
            "expected missing texture diagnostic at line 2, got: {:?}",
            project.diagnostics
        );
        assert!(
            !project
                .diagnostics
                .iter()
                .any(|d| d.message.contains("bg/019/002")),
            "valid descriptor-named texture must not be flagged"
        );
        assert!(
            project.diagnostics.iter().any(|d| d.path == "scripts/entry.hks"
                && d.line == Some(4)
                && d.message.contains("danger: Bool")),
            "expected missing .params(danger: Bool) at line 4, got: {:?}",
            project.diagnostics
        );
        assert!(
            !project.diagnostics.iter().any(|d| d.line == Some(7)),
            "option with .params(false) must not be flagged"
        );

        // Switching back to 2-param choice UI removes the `.params` diagnostic cleanly.
        project
            .documents
            .get_mut("ui/choice.hks")
            .unwrap()
            .apply_new_source(
                "global fn view() -> UiNode {\n    canvas {\n        choiceOptions { index: Int, label: String ->\n            button(index) { text(label) }\n        }\n    }\n}\n"
                    .into(),
            );
        assert!(project.detect_choice_param_requirement().is_none());
        project.run_diagnostics();
        assert!(
            !project
                .diagnostics
                .iter()
                .any(|d| d.message.contains("missing `.params(...)`"))
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cross_module_actor_pose_diagnostics_catch_typos_and_allow_valid_poses() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_pose_diag_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let ws = super::super::workspace::scaffold_new_project(&tmp, "PoseDiagTest", (1920, 1080))
            .expect("scaffold");
        let assets = ws.join("project");

        // Define a synthetic character "alpha" with one expression ("Default") and one direct part ("part_wink").
        let tex_dir = assets.join("textures/characters");
        fs::create_dir_all(&tex_dir).unwrap();
        fs::write(tex_dir.join("AlphaAtlas.png"), b"").unwrap();
        fs::write(
            tex_dir.join("alpha.texture.hson"),
            ".{\n    image: \"AlphaAtlas.png\",\n    regions: .{\n        \"alpha/body\": (0, 0, 1, 1),\n        \"alpha/wink\": (0, 0, 1, 1),\n    },\n}\n",
        )
        .unwrap();
        fs::write(
            assets.join("characters/Alpha.char.hson"),
            ".{\n    name: \"alpha\",\n    slots: [\"body\", \"eyes\"],\n    parts: .{\n        \"body\": .{ texture: \"alpha/body\", slot: \"body\", offset: (0, 0), layer: 1 },\n        \"part_wink\": .{ texture: \"alpha/wink\", slot: \"eyes\", offset: (0, 0), layer: 2 },\n    },\n    expressions: .{\n        \"Default\": .{ parts: [\"body\"] },\n    },\n    basis: [\"Default\"],\n}\n",
        )
        .unwrap();

        // Shared actor module (remains unopened / lazily unparsed at load time).
        fs::write(
            assets.join("scripts/actors.hks"),
            "global let hero = char(\"alpha\")\n",
        )
        .unwrap();

        // Entry script uses valid expression pose, valid direct part pose, and invalid typos across
        // Character, FluentCall, and Raw (`seq { ... }`) commands.
        fs::write(
            assets.join("scripts/entry.hks"),
            "let .{ hero } = @actors\n\
             hero.pose(\"Default\").pose(\"part_wink\").show()\n\
             char(\"alpha\").pose(\"Default\").show()\n\
             char(\"alpha\").pose(\"TypoCharPose\").show()\n\
             hero.pose(\"Default\").pose(\"TypoFluentPose\").show()\n\
             seq {\n\
                 hero.pose(\"TypoRawPose\").show()\n\
             }\n\
             \"Narrator\": \"Done\"\n",
        )
        .unwrap();

        let mut project = EditorProject::load_directory(&ws);
        // Verify cross-module actor lookup works even before `scripts/actors.hks` is opened/parsed.
        assert_eq!(
            project
                .resolve_actor_character_id(Some("scripts/entry.hks"), "hero", true, &[])
                .as_deref(),
            Some("alpha")
        );

        project.run_diagnostics();
        assert!(
            project.diagnostics.iter().any(|d| d.path == "scripts/entry.hks"
                && d.line == Some(4)
                && d.message.contains("TypoCharPose")),
            "expected invalid Character pose diagnostic at line 4, got: {:?}",
            project.diagnostics
        );
        assert!(
            project.diagnostics.iter().any(|d| d.path == "scripts/entry.hks"
                && d.line == Some(5)
                && d.message.contains("TypoFluentPose")),
            "expected invalid FluentCall pose diagnostic at line 5, got: {:?}",
            project.diagnostics
        );
        assert!(
            project.diagnostics.iter().any(|d| d.path == "scripts/entry.hks"
                && d.line == Some(7)
                && d.message.contains("TypoRawPose")),
            "expected invalid Raw-block pose diagnostic at line 7, got: {:?}",
            project.diagnostics
        );
        assert!(
            !project
                .diagnostics
                .iter()
                .any(|d| d.message.contains("Default") || d.message.contains("part_wink")),
            "valid expression & part poses must not be flagged: {:?}",
            project.diagnostics
        );

        // Replacing typos with valid cross-module poses clears all diagnostics.
        project
            .documents
            .get_mut("scripts/entry.hks")
            .unwrap()
            .apply_new_source(
                "let .{ hero } = @actors\n\
                 hero.pose(\"Default\").pose(\"part_wink\").show()\n\
                 char(\"alpha\").pose(\"Default\").show()\n\
                 \"Narrator\": \"Clean\"\n"
                    .into(),
            );
        project.run_diagnostics();
        assert!(
            project.diagnostics.is_empty(),
            "valid cross-module poses should pass with 0 diagnostics, got: {:?}",
            project.diagnostics
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn append_command_always_appends_at_bottom_and_selects_new_command() {
        let tmp = TempDemoCopy::new();
        let mut project = EditorProject::load_directory(&tmp.0);
        project.open_script("scripts/entry.hks");
        project.select_command(Some(0));
        let before_len = project.active_doc().unwrap().commands.len();
        assert!(before_len >= 2);

        // Even with command 0 selected (and regardless of trailing blocks), append_command
        // must append at the very bottom of the script and select the newly appended command.
        project.append_command(NewCommandPreset::Dialogue);
        let doc = project.active_doc().unwrap();
        assert_eq!(doc.commands.len(), before_len + 1);
        assert_eq!(project.selected_command, Some(before_len));
        assert_eq!(
            doc.commands[before_len].kind,
            crate::model::CommandKind::Dialogue
        );

        // Appending a multi-command block (Choice) selects the block root (`before_len + 1`).
        project.select_command(Some(0));
        let len_before_choice = project.active_doc().unwrap().commands.len();
        project.append_command(NewCommandPreset::Choice);
        let doc = project.active_doc().unwrap();
        assert_eq!(project.selected_command, Some(len_before_choice));
        assert_eq!(
            doc.commands[len_before_choice].kind,
            crate::model::CommandKind::Choice
        );
    }

    #[test]
    fn nested_script_creation_multilevel_rename_and_module_rewriting() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_nested_rename_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let ws = super::super::workspace::scaffold_new_project(&tmp, "NestedTest", (1920, 1080))
            .expect("scaffold");
        let mut project = EditorProject::load_directory(&ws);

        // Create nested story, helper, UI, and root scripts via `create_script_named`.
        let ep1 = project
            .create_script_named(
                "scripts/act1/ch01/ep01.hks",
                Some("// Episode 1\nlet h = @root.scripts.common.helpers\n\"Narrator\": \"Hello\"\nstory.goto(@ep02)\n".into()),
            )
            .expect("create nested ep01");
        assert_eq!(ep1, "scripts/act1/ch01/ep01.hks");
        assert!(project.documents.contains_key(&ep1));
        assert!(project.graph_cache.contains_key(&ep1));

        let ep2 = project
            .create_script_named("scripts/act1/ch01/ep02.hks", None)
            .expect("create nested ep02");
        assert_eq!(ep2, "scripts/act1/ch01/ep02.hks");

        let helpers = project
            .create_script_named(
                "scripts/common/helpers.hks",
                Some("global fn greet() -> String { \"hi\" }\n".into()),
            )
            .expect("create helpers");
        assert_eq!(helpers, "scripts/common/helpers.hks");

        let confirm_ui = project
            .create_script_named("ui/confirm_exit.hks", None)
            .expect("create ui screen");
        assert_eq!(confirm_ui, "ui/confirm_exit.hks");
        assert!(project.documents[&confirm_ui].is_ui_script);
        assert!(project.assets.ui_scripts.contains(&confirm_ui));

        let boot = project
            .create_script_named("boot.hks", None)
            .expect("create root boot");
        assert_eq!(boot, "boot.hks");
        let route = project
            .create_script_named("route.hks", None)
            .expect("create root route");
        assert_eq!(route, "route.hks");

        // Reject duplicates and invalid/reserved segments.
        assert!(project.create_script_named("scripts/act1/ch01/ep01.hks", None).is_err());
        assert!(project.create_script_named("../escape.hks", None).is_err());
        assert!(project.create_script_named("scripts/root/bad.hks", None).is_err());
        assert!(project.create_script_named("intrinsics.hks", None).is_err());

        // `create_subfolder` creates nested story and UI subfolders cleanly.
        let sub_story = project
            .create_subfolder("act2/ch01")
            .expect("create nested story subfolder");
        assert_eq!(sub_story, "scripts/act2/ch01/scene_1.hks");
        assert!(project.documents.contains_key(&sub_story));
        assert!(project.graph_cache.contains_key(&sub_story));

        let sub_ui = project
            .create_subfolder("ui/dialogs")
            .expect("create nested ui subfolder");
        assert_eq!(sub_ui, "ui/dialogs/screen_1.hks");
        assert!(project.assets.ui_scripts.contains(&sub_ui));

        // Add `@module` references (plus string/comment decoys) in `startup.hks`.
        project.update_raw_source(
            "startup.hks",
            "// Keep comment @scripts.common.helpers untouched\n\
             let helper_mod = @scripts.common.helpers\n\
             let label = \"email@scripts.common.helpers\"\n\
             ui.set(.confirm, @ui.confirm_exit.view)\n\
             ui.set(.modal, @ui.dialogs.screen_1.view)\n\
             story.goto(@scripts.act1.ch01.ep01)\n"
                .into(),
        );

        // Rename UI script -> updates `assets.ui_scripts` and `@ui.<old>.view`.
        let renamed_ui = project
            .rename_script("ui/confirm_exit.hks", "confirm_quit")
            .expect("rename ui script");
        assert_eq!(renamed_ui, "ui/confirm_quit.hks");
        assert!(project.assets.ui_scripts.contains(&renamed_ui));
        assert!(!project.assets.ui_scripts.contains(&"ui/confirm_exit.hks".to_string()));
        assert!(project.documents["startup.hks"].source.contains("@ui.confirm_quit.view"));

        // Rename helper module -> rewrites `@scripts.common.helpers` & `@root.scripts.common.helpers`,
        // leaving comments and string literals untouched.
        let renamed_helpers = project
            .rename_script("scripts/common/helpers.hks", "utils")
            .expect("rename helper module");
        assert_eq!(renamed_helpers, "scripts/common/utils.hks");
        let startup_src = &project.documents["startup.hks"].source;
        assert!(startup_src.contains("let helper_mod = @scripts.common.utils"));
        assert!(startup_src.contains("// Keep comment @scripts.common.helpers untouched"));
        assert!(startup_src.contains("\"email@scripts.common.helpers\""));
        assert!(
            project.documents["scripts/act1/ch01/ep01.hks"]
                .source
                .contains("@root.scripts.common.utils")
        );

        // Multi-level folder rename (`act1/ch01` -> `act1/ch02`) moves all nested scripts & rewrites refs.
        let moved_count = project
            .rename_folder("act1/ch01", "act1/ch02")
            .expect("rename multi-level story folder");
        assert_eq!(moved_count, 2);
        assert!(project.documents.contains_key("scripts/act1/ch02/ep01.hks"));
        assert!(project.documents.contains_key("scripts/act1/ch02/ep02.hks"));
        assert!(!project.documents.contains_key("scripts/act1/ch01/ep01.hks"));
        assert!(
            project.documents["startup.hks"]
                .source
                .contains("story.goto(@scripts.act1.ch02.ep01)")
        );
        // Sibling relative ref inside moved folder stays valid `@ep02`.
        assert!(
            project.documents["scripts/act1/ch02/ep01.hks"]
                .source
                .contains("story.goto(@ep02)")
        );

        // Multi-level UI folder rename (`ui/dialogs` -> `ui/modals`) updates `assets.ui_scripts` & `@ui.*`.
        let moved_ui = project
            .rename_folder("ui/dialogs", "ui/modals")
            .expect("rename ui folder");
        assert_eq!(moved_ui, 1);
        assert!(project.assets.ui_scripts.contains(&"ui/modals/screen_1.hks".to_string()));
        assert!(!project.assets.ui_scripts.contains(&"ui/dialogs/screen_1.hks".to_string()));
        assert!(
            project.documents["startup.hks"]
                .source
                .contains("@ui.modals.screen_1.view")
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn synthetic_scale_o1_catalog_lookup_single_char_refresh_and_fast_diagnostics() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_scale_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let ws = super::super::workspace::scaffold_new_project(&tmp, "ScaleProject", (1920, 1080))
            .expect("scaffold");
        let assets_root = ws.join("project");

        // 1. Author 2,000 texture IDs across 20 atlas descriptors (100 regions each).
        let tex_dir = assets_root.join("textures/atlas_batch");
        fs::create_dir_all(&tex_dir).unwrap();
        fs::write(tex_dir.join("sheet.png"), b"").unwrap();
        for sheet in 0..20usize {
            let mut hson = String::from(".{\n    image: \"sheet.png\",\n    regions: .{\n");
            for idx in 0..100usize {
                let global_id = sheet * 100 + idx;
                hson.push_str(&format!(
                    "        \"bg/scene_{global_id:04}\": (0, 0, 1, 1),\n"
                ));
            }
            hson.push_str("    },\n}\n");
            fs::write(tex_dir.join(format!("sheet_{sheet:02}.texture.hson")), hson).unwrap();
        }

        // 2. Author 50 characters (`actor_00`..`actor_49`) referencing valid textures.
        let char_dir = assets_root.join("characters");
        fs::create_dir_all(&char_dir).unwrap();
        for c in 0..50usize {
            let tex_id = format!("bg/scene_{c:04}");
            let content = format!(
                ".{{\n    name: \"actor_{c:02}\",\n    slots: [\"body\"],\n    parts: .{{\n        \"base\": .{{ texture: \"{tex_id}\", slot: \"body\", offset: (0, 0), layer: 1 }},\n    }},\n    expressions: .{{\n        \"Default\": .{{ parts: [\"base\"] }},\n    }},\n    basis: [\"Default\"],\n}}\n"
            );
            fs::write(char_dir.join(format!("actor_{c:02}.char.hson")), content).unwrap();
        }

        // 3. Author 100 story scripts in nested folders referencing valid textures and characters.
        for s in 0..100usize {
            let act = s / 20 + 1;
            let ch = (s % 20) / 10 + 1;
            let ep = s % 10 + 1;
            let dir = assets_root.join(format!("scripts/act{act}/ch{ch:02}"));
            fs::create_dir_all(&dir).unwrap();
            let tex_id = format!("bg/scene_{:04}", (s * 17) % 2000);
            let actor_id = format!("actor_{:02}", s % 50);
            let script_src = format!(
                "// Scale test script {s}\n\
                 bg(\"{tex_id}\")\n\
                 char(\"{actor_id}\").pose(\"Default\").show()\n\
                 \"Narrator\": \"Line {s}\"\n"
            );
            fs::write(dir.join(format!("ep_{ep:02}.hks")), script_src).unwrap();
        }

        let mut project = EditorProject::load_directory(&ws);
        assert!(project.documents.len() >= 100);
        assert!(project.assets.engine_catalog.textures.len() >= 2000);
        assert_eq!(project.assets.engine_catalog.characters.len(), 50);
        assert_eq!(project.assets.texture_id_set.len(), project.assets.engine_catalog.textures.len());
        assert_eq!(project.assets.character_id_set.len(), 50);

        // Verify O(1) lookups across all 2,000 textures and 50 characters.
        for id in 0..2000usize {
            assert!(project.assets.has_texture_id(&format!("bg/scene_{id:04}")));
        }
        assert!(!project.assets.has_texture_id("bg/scene_9999"));
        for c in 0..50usize {
            assert!(project.assets.has_character_id(&format!("actor_{c:02}")));
        }
        assert!(!project.assets.has_character_id("actor_99"));
        assert!(!project.assets.has_voice_id("vo/nonexistent"));
        assert!(!project.assets.has_movie_id("mv/nonexistent"));

        // Verify top-K borrowed candidate matchers (zero-allocation filtering + prefix priority).
        let tex_top5 = project.assets.matching_texture_ids("bg/scene_199", 5);
        assert_eq!(tex_top5.len(), 5);
        assert!(tex_top5.iter().all(|id| id.starts_with("bg/scene_199")));
        assert_eq!(project.assets.matching_texture_ids("", 8).len(), 8);
        assert!(project.assets.matching_texture_ids("bg/scene_00", 0).is_empty());

        let char_top3 = project.assets.matching_character_ids("actor_4", 3);
        assert_eq!(char_top3.len(), 3);
        assert!(char_top3.iter().all(|id| id.starts_with("actor_4")));

        // Populate synthetic audio/movie catalog entries to verify audio/voice/movie helpers too.
        project.assets.engine_catalog.music.push(
            hiraku_engine::authoring::ProjectAssetEntry {
                id: "bgm/main_theme".into(),
                source_path: "audio/bgm/main_theme.ogg".into(),
            },
        );
        project.assets.engine_catalog.sfx.push(
            hiraku_engine::authoring::ProjectAssetEntry {
                id: "sfx/click".into(),
                source_path: "audio/sfx/click.wav".into(),
            },
        );
        project.assets.engine_catalog.voices.push(
            hiraku_engine::authoring::ProjectAssetEntry {
                id: "vo/ep01_001".into(),
                source_path: "audio/voice/ep01_001.ogg".into(),
            },
        );
        project.assets.engine_catalog.movies.push(
            hiraku_engine::authoring::ProjectAssetEntry {
                id: "op_movie".into(),
                source_path: "movies/op_movie.movie.hson".into(),
            },
        );
        project.assets.rebuild_lookup_indices();
        assert!(project.assets.has_audio_id("bgm", "bgm/main_theme"));
        assert!(project.assets.has_audio_id("sfx", "sfx/click"));
        assert!(project.assets.has_audio_id("voice", "vo/ep01_001"));
        assert!(project.assets.has_voice_id("vo/ep01_001"));
        assert!(project.assets.has_movie_id("op_movie"));
        assert_eq!(project.assets.matching_music_ids("main", 4), vec!["bgm/main_theme"]);
        assert_eq!(project.assets.matching_sfx_ids("click", 4), vec!["sfx/click"]);
        assert_eq!(project.assets.matching_voice_ids("ep01", 4), vec!["vo/ep01_001"]);
        assert_eq!(project.assets.matching_movie_ids("op", 4), vec!["op_movie"]);

        // Verify `refresh_single_character` updates an edited character without full rescan.
        let edited_rel = "characters/actor_00.char.hson";
        fs::write(
            assets_root.join(edited_rel),
            ".{\n    name: \"actor_00\",\n    slots: [\"body\"],\n    parts: .{\n        \"base\": .{ texture: \"bg/scene_0000\", slot: \"body\", offset: (0, 0), layer: 1 },\n    },\n    expressions: .{\n        \"Default\": .{ parts: [\"base\"] },\n        \"Happy\": .{ parts: [\"base\"] },\n    },\n    basis: [\"Default\"],\n}\n",
        )
        .unwrap();
        let rev_before = project.assets_revision;
        project.refresh_single_character(edited_rel);
        assert_ne!(project.assets_revision, rev_before);
        let updated_actor = project
            .assets
            .engine_catalog
            .characters
            .iter()
            .find(|c| c.id == "actor_00")
            .expect("actor_00 present");
        assert!(updated_actor.poses.iter().any(|p| p == "Happy"));

        // Verify `create_script_named` works cleanly at scale.
        let nested = project
            .create_script_named("scripts/act9/ch01/ep01.hks", None)
            .expect("nested create_script_named");
        assert_eq!(nested, "scripts/act9/ch01/ep01.hks");

        // Verify `run_diagnostics` passes with 0 errors on 100+ scripts / 50 chars / 2,000 textures.
        let diag_start = Instant::now();
        project.run_diagnostics();
        let diag_elapsed = diag_start.elapsed();
        assert!(
            project.diagnostics.is_empty(),
            "expected 0 diagnostics at scale, got: {:?}",
            project.diagnostics
        );
        assert!(
            diag_elapsed.as_secs() < 15,
            "run_diagnostics took too long at scale: {diag_elapsed:?}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn surgical_inspector_patch_matches_full_parse_and_coalesces_undo_on_large_script() {
        let mut project = EditorProject::load_embedded_demo();
        let path = project
            .active_tab
            .clone()
            .expect("embedded demo has active tab");

        // Build a 3,000-line script containing both top-level commands and nested `if` blocks.
        let mut src = String::with_capacity(180_000);
        for i in 0..1_000 {
            src.push_str(&format!("\"Hero\": \"Opening line {i}\"\n"));
        }
        src.push_str("if true {\n    \"Hero\": \"Nested dialogue\"\n    \"Hero\": \"After nested\"\n}\n");
        for i in 0..1_996 {
            src.push_str(&format!("\"Hero\": \"Trailing line {i}\"\n"));
        }

        project.documents.get_mut(&path).unwrap().disk_source = src.clone();
        project.documents.get_mut(&path).unwrap().source = src.clone();
        project.documents.get_mut(&path).unwrap().dirty = false;
        project.documents.get_mut(&path).unwrap().parsed = false;
        project.documents.get_mut(&path).unwrap().undo_stack.clear();
        project.documents.get_mut(&path).unwrap().ensure_parsed();

        let nested_idx = project.documents[&path]
            .commands
            .iter()
            .position(|c| c.summary.contains("Nested dialogue"))
            .expect("nested dialogue present");
        project.selected_command = Some(nested_idx);

        let initial_content_rev = project.content_revision;
        let mut typed = String::from("Nested dialogue");
        for ch in " — edited smoothly in real time without lag!".chars() {
            typed.push(ch);
            let applied = project.apply_inspector_edit_and_save(CommandFields::Dialogue {
                mode: crate::model::DialogueMode::Speak,
                speaker: "Hero".into(),
                speaker_is_ident: false,
                text: typed.clone(),
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            });
            assert!(applied);
        }

        // Only the very first dirtying edit should bump `content_revision` (for the tab dirty dot);
        // the remaining 43 keystrokes take the surgical in-place path!
        assert_eq!(project.content_revision, initial_content_rev + 1);
        // All 44 keystrokes coalesced into ONE undo snapshot!
        assert_eq!(project.documents[&path].undo_stack.len(), 1);

        // Verify byte-exact parity between incrementally patched commands and a full re-parse!
        let doc = &project.documents[&path];
        let (reparsed, err) = parse_command_list(&doc.source);
        assert!(err.is_none());
        assert_eq!(doc.commands.len(), reparsed.len());
        for (patched, fresh) in doc.commands.iter().zip(reparsed.iter()) {
            assert_eq!(patched.id, fresh.id);
            assert_eq!(patched.kind, fresh.kind);
            assert_eq!(patched.line, fresh.line);
            assert_eq!(patched.span, fresh.span);
            assert_eq!(patched.summary, fresh.summary);
            assert_eq!(patched.fields, fresh.fields);
            assert_eq!(patched.raw_source, fresh.raw_source);
        }

        // Single Undo restores the entire 3,000-line script cleanly.
        assert!(project.documents.get_mut(&path).unwrap().undo());
        assert_eq!(project.documents[&path].source, src);
    }

    #[test]
    fn scrub_at_undo_capacity_preserves_history() {
        let mut project = EditorProject::load_embedded_demo();
        let path = project
            .active_tab
            .clone()
            .expect("embedded demo has active tab");

        // Seed 80 distinct Undo entries (`history_0` .. `history_79`) at full capacity!
        {
            let doc = project.documents.get_mut(&path).unwrap();
            doc.undo_stack.clear();
            doc.redo_stack.clear();
            for i in 0..MAX_DOCUMENT_UNDO_ENTRIES {
                doc.undo_stack.push(format!("\"Hero\": \"history_{i}\"\n"));
            }
            doc.disk_source = "\"Hero\": \"base_before_scrub\"\n".to_string();
            doc.source = doc.disk_source.clone();
            doc.dirty = false;
            assert_eq!(doc.undo_stack.len(), 80);
        }

        // 1. Cancelled 30-step scrub at capacity 80 MUST NOT evict a single entry!
        let tx_cancel = "scrub:cancel_test";
        assert!(project.begin_edit_transaction(&path, tx_cancel));
        for step in 1..=30 {
            assert!(project.preview_transaction_source(
                &path,
                tx_cancel,
                format!("\"Hero\": \"cancel_preview_{step}\"\n"),
            ));
            let stack = &project.documents[&path].undo_stack;
            assert_eq!(stack.len(), 80, "preview step {step} must never touch undo_stack");
            assert_eq!(stack[0], "\"Hero\": \"history_0\"\n");
        }
        assert!(project.cancel_edit_transaction(&path, tx_cancel));
        assert_eq!(
            project.documents[&path].source,
            "\"Hero\": \"base_before_scrub\"\n"
        );
        assert!(!project.documents[&path].dirty);
        assert_eq!(project.documents[&path].undo_stack.len(), 80);
        assert_eq!(
            project.documents[&path].undo_stack[0],
            "\"Hero\": \"history_0\"\n"
        );

        // 2. Committed 30-step scrub at capacity 80 MUST evict only `history_0` once at commit,
        //    leaving 79 old entries (`history_1`..`history_79`) + 1 pre-scrub base = 80 entries!
        let tx_commit = "scrub:commit_test";
        assert!(project.begin_edit_transaction(&path, tx_commit));
        for step in 1..=30 {
            assert!(project.preview_transaction_source(
                &path,
                tx_commit,
                format!("\"Hero\": \"scrub_step_{step}\"\n"),
            ));
            // Zero eviction while scrubbing!
            assert_eq!(project.documents[&path].undo_stack.len(), 80);
            assert_eq!(
                project.documents[&path].undo_stack[0],
                "\"Hero\": \"history_0\"\n"
            );
        }
        assert!(project.commit_edit_transaction(&path, tx_commit));

        let stack = &project.documents[&path].undo_stack;
        assert_eq!(stack.len(), 80);
        assert_eq!(stack[0], "\"Hero\": \"history_1\"\n");
        assert_eq!(stack[78], "\"Hero\": \"history_79\"\n");
        assert_eq!(stack[79], "\"Hero\": \"base_before_scrub\"\n");
        assert_eq!(
            project.documents[&path].source,
            "\"Hero\": \"scrub_step_30\"\n"
        );

        // Undo once restores `base_before_scrub`; Undo a second time restores `history_79`.
        assert!(project.undo_active());
        assert_eq!(
            project.documents[&path].source,
            "\"Hero\": \"base_before_scrub\"\n"
        );
        assert!(project.undo_active());
        assert_eq!(
            project.documents[&path].source,
            "\"Hero\": \"history_79\"\n"
        );
    }

    #[test]
    fn in_memory_hson_overlay_undo_redo_dirty_base_and_path_boundaries() {
        let demo = TempDemoCopy::new();
        let mut project = EditorProject::load_directory(&demo.0);

        // Create an on-disk `.stage.hson` inside `project/stages/room.stage.hson`.
        let stage_rel = "stages/room.stage.hson";
        let stage_full = project.root.join(stage_rel);
        fs::create_dir_all(stage_full.parent().unwrap()).unwrap();
        let disk_hson = ".{\n    anchors: .{\n        \"center\": .{ pos: (0.0, 0.0, 0.0) },\n    },\n}\n";
        fs::write(&stage_full, disk_hson).unwrap();

        // Reject path traversal & absolute paths (§6.2).
        assert!(project.validate_project_rel_path("../outside.stage.hson").is_err());
        assert!(project.validate_project_rel_path("/tmp/outside.stage.hson").is_err());
        assert_eq!(
            project.read_hson_text(stage_rel).unwrap(),
            disk_hson
        );

        // Simulate an open dirty HSON tab buffer (`base_override`) + Gizmo edit (§6.1):
        let dirty_tab_hson =
            "// Unsaved user comment\n.{\n    anchors: .{\n        \"center\": .{ pos: (0.0, 0.0, 0.0) },\n    },\n}\n";
        let gizmo_hson =
            "// Unsaved user comment\n.{\n    anchors: .{\n        \"center\": .{ pos: (3.5, 1.0, -2.0) },\n    },\n}\n";

        assert!(
            project
                .apply_hson_edit(stage_rel, Some(dirty_tab_hson), gizmo_hson.to_string())
                .unwrap()
        );

        // Disk file MUST remain untouched before explicit Save!
        assert_eq!(fs::read_to_string(&stage_full).unwrap(), disk_hson);
        assert!(project.has_dirty_documents());
        assert_eq!(project.read_hson_text(stage_rel).unwrap(), gizmo_hson);
        let overlay = project.build_vfs_overlay();
        assert_eq!(
            std::str::from_utf8(overlay.files.get(stage_rel).unwrap()).unwrap(),
            gizmo_hson
        );

        // Immediate `Cmd+Z` (`project.undo_active()`) restores `dirty_tab_hson` (preserving unsaved user comment!)
        // while keeping `dirty == true` relative to `disk_hson`!
        assert!(project.can_undo_active());
        assert!(project.undo_active());
        assert_eq!(project.read_hson_text(stage_rel).unwrap(), dirty_tab_hson);
        assert!(project.hson_document(stage_rel).unwrap().dirty);

        // `Cmd+Shift+Z` (`project.redo_active()`) restores `gizmo_hson`, and explicit `save_all_dirty` writes atomically!
        assert!(project.can_redo_active());
        assert!(project.redo_active());
        assert_eq!(project.read_hson_text(stage_rel).unwrap(), gizmo_hson);

        let saved_count = project.save_all_dirty().expect("atomic save_all_dirty");
        assert!(saved_count >= 1);
        assert_eq!(fs::read_to_string(&stage_full).unwrap(), gizmo_hson);
        assert!(!project.hson_document(stage_rel).unwrap().dirty);
    }

    #[test]
    fn cross_document_undo_target_tracks_inactive_hks_hson_and_source_generation() {
        let demo = TempDemoCopy::new();
        let mut project = EditorProject::load_directory(&demo.0);

        let active_hks = "startup.hks".to_string();
        let inactive_hks = "scripts/inactive_gizmo_target.hks".to_string();
        let active_base = "\"Hero\": \"active_0\"\n".to_string();
        let inactive_base = "bg(\"bg/default\").pos(0.0, 0.0)\n".to_string();

        project.documents.insert(
            active_hks.clone(),
            ScriptDocument::from_source(active_hks.clone(), active_base.clone(), false),
        );
        project.documents.insert(
            inactive_hks.clone(),
            ScriptDocument::from_source(inactive_hks.clone(), inactive_base.clone(), false),
        );
        project.open_tabs = vec![active_hks.clone()];
        project.active_tab = Some(active_hks.clone());

        let stage_rel = "stages/lab.stage.hson";
        let stage_full = project.root.join(stage_rel);
        fs::create_dir_all(stage_full.parent().unwrap()).unwrap();
        let stage_base = ".{ anchors: .{ \"a\": .{ pos: (0.0, 0.0, 0.0) } } }\n";
        fs::write(&stage_full, stage_base).unwrap();

        // 1. Edit active `.hks` (same-length edit verifies `source_generation` increments!).
        let gen0 = project.documents[&active_hks].source_generation;
        project.replace_active_source("\"Hero\": \"active_1\"\n".to_string());
        let gen1 = project.documents[&active_hks].source_generation;
        assert!(gen1 > gen0);
        project.bump_doc_source_generation(&active_hks);
        assert_eq!(
            project.documents[&active_hks].source_generation,
            gen1.wrapping_add(1)
        );

        // 2. Edit `.stage.hson` (3D Gizmo edit).
        let stage_v1 = ".{ anchors: .{ \"a\": .{ pos: (1.0, 2.0, 3.0) } } }\n";
        assert!(
            project
                .apply_hson_edit(stage_rel, None, stage_v1.to_string())
                .unwrap()
        );
        let hgen1 = project.hson_document(stage_rel).unwrap().source_generation;
        project.bump_doc_source_generation(stage_rel);
        assert_eq!(
            project.hson_document(stage_rel).unwrap().source_generation,
            hgen1.wrapping_add(1)
        );

        // 3. Edit INACTIVE `.hks` via `doc.apply_new_source(...)` + `record_hks_undo_push(...)`
        //    (matching 2D Gizmo write-back while `startup.hks` remains `active_tab`!).
        let inactive_v1 = "bg(\"bg/default\").pos(42.0, -18.0)\n".to_string();
        project
            .documents
            .get_mut(&inactive_hks)
            .unwrap()
            .apply_new_source(inactive_v1.clone());
        project.record_hks_undo_push(&inactive_hks);
        assert_eq!(project.active_tab.as_deref(), Some(active_hks.as_str()));

        // Undo #1 MUST undo `inactive_hks` (NOT `active_hks` and NOT `stage_rel`!).
        assert_eq!(
            project.undo_active_with_target(),
            Some(UndoTargetDoc::Hks(inactive_hks.clone()))
        );
        assert_eq!(project.documents[&inactive_hks].source, inactive_base);
        assert_eq!(project.read_hson_text(stage_rel).unwrap(), stage_v1);
        assert_eq!(
            project.documents[&active_hks].source,
            "\"Hero\": \"active_1\"\n"
        );

        // Undo #2 MUST undo `stage_rel`.
        assert_eq!(
            project.undo_active_with_target(),
            Some(UndoTargetDoc::Hson(stage_rel.to_string()))
        );
        assert_eq!(project.read_hson_text(stage_rel).unwrap(), stage_base);
        assert_eq!(
            project.documents[&active_hks].source,
            "\"Hero\": \"active_1\"\n"
        );

        // Undo #3 MUST undo `active_hks`.
        assert_eq!(
            project.undo_active_with_target(),
            Some(UndoTargetDoc::Hks(active_hks.clone()))
        );
        assert_eq!(project.documents[&active_hks].source, active_base);

        // Redo #1 -> `active_hks`, Redo #2 -> `stage_rel`, Redo #3 -> `inactive_hks`!
        assert_eq!(
            project.redo_active_with_target(),
            Some(UndoTargetDoc::Hks(active_hks.clone()))
        );
        assert_eq!(
            project.redo_active_with_target(),
            Some(UndoTargetDoc::Hson(stage_rel.to_string()))
        );
        assert_eq!(
            project.redo_active_with_target(),
            Some(UndoTargetDoc::Hks(inactive_hks.clone()))
        );
        assert_eq!(project.documents[&inactive_hks].source, inactive_v1);
        assert_eq!(project.read_hson_text(stage_rel).unwrap(), stage_v1);
    }

    #[cfg(unix)]
    #[test]
    fn write_file_atomic_creates_temp_exclusively_and_rejects_out_of_root_parents() {
        let base = std::env::temp_dir().join(format!(
            "hiraku_atomic_write_{}_{}",
            std::process::id(),
            alloc_project_session_id()
        ));
        let root = base.join("project");
        let outside = base.join("outside");
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::create_dir_all(&outside).unwrap();

        // 1. Normal in-root replacement (including creating a missing nested directory).
        let target = root.join("scripts/a.hks");
        fs::write(&target, "old").unwrap();
        write_file_atomic(&root, &target, "new").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        write_file_atomic(&root, &root.join("stages/new/b.stage.hson"), ".{}").unwrap();
        assert_eq!(
            fs::read_to_string(root.join("stages/new/b.stage.hson")).unwrap(),
            ".{}"
        );
        // No temporary files are left behind.
        assert!(
            fs::read_dir(root.join("scripts"))
                .unwrap()
                .all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".hiraku_tmp_"))
        );

        // 2. A parent directory swapped for a symlink escaping the root is refused before writing.
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
        let err = write_file_atomic(&root, &root.join("escape/evil.hks"), "pwned").unwrap_err();
        assert!(err.contains("outside project root"), "{err}");
        assert!(!outside.join("evil.hks").exists());
        // ... including when a missing nested directory would be created under the escaping link.
        let err = write_file_atomic(&root, &root.join("escape/deep/evil.hks"), "pwned").unwrap_err();
        assert!(err.contains("outside project root"), "{err}");
        assert!(!outside.join("deep").exists());

        let _ = fs::remove_dir_all(&base);
    }
}
