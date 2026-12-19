use super::state::ScriptEditorState;
use super::template_support::overlay_template_highlights;
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::theme::ThemeManager;
use crate::ui::start_screen::{AppViewMode, HubState};
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::FocusedInput;
use bevy::prelude::{KeyCode, On, Res, ResMut};
use hiraku_lsp::{Diagnostic, DocumentKind, Severity, is_builtin_uri};
use std::collections::BTreeSet;

/// Prevents `bevy_input_focus::tab_navigation::handle_tab_navigation` from stealing `Tab`
/// away from the focused `CodeEditorSurface` so `Tab` always indents or accepts LSP completions.
pub(super) fn on_code_surface_focused_key(mut ev: On<FocusedInput<KeyboardInput>>) {
    if matches!(
        ev.input.key_code,
        KeyCode::Tab | KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape
    ) {
        ev.propagate(false);
    }
}

pub(super) fn canonical_module_name(rel_path: &str) -> Option<String> {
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

pub(super) fn document_kind_for_path(rel_path: &str) -> DocumentKind {
    if rel_path.ends_with(".hson") {
        DocumentKind::Hson
    } else {
        DocumentKind::Hks
    }
}

pub(super) fn load_file_source(project: &EditorProject, rel_path: &str, kind: DocumentKind) -> String {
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

pub(super) fn scan_project_hson_files(project: &EditorProject) -> Vec<String> {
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

pub(super) fn diag_error_warn_counts(diags: &[Diagnostic]) -> (usize, usize) {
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

pub(super) fn sync_lsp_and_project_files(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    hub: Option<Res<HubState>>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
) {
    if *view_mode != AppViewMode::Workbench {
        return;
    }

    if let Some(hub) = hub.as_deref()
        && state.word_wrap != hub.config.code_word_wrap
    {
        state.word_wrap = hub.config.code_word_wrap;
        state.preferred_wrap_x = None;
        if state.word_wrap {
            for entry in state.buffers.values_mut() {
                entry.scroll_x = 0.0;
            }
        }
        state.content_dirty = true;
        state.overlay_dirty = true;
        state.completion_dirty = true;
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

        // Re-scan `.hson` files and font catalog when assets or project structure changed.
        if state.hson_scan_revision != project.assets_revision {
            state.project_hson_files = scan_project_hson_files(&project);
            state.project_fonts = project.assets.fonts.clone();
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
                let new_templates = snap.text_templates.clone();
                let new_highlights =
                    overlay_template_highlights(&doc.source, snap.highlights.clone(), &new_templates);
                if let Some(entry) = state.buffers.get_mut(&path) {
                    entry.buffer.replace_all_text(&doc.source, false);
                    entry.diagnostics = new_diags;
                    entry.highlights = new_highlights;
                    entry.text_templates = new_templates;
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
