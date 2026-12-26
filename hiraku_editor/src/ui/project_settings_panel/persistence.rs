use hiraku_schema::{PropertyLiteral, PropertySchema, ValueDomain};

use super::tabs_general_dirs::{
    SETTINGS_DOC_PATH, build_project_settings_schema_bundle, settings_root_address,
};
use super::*;

/// Commits an imported project icon filename (`icon_rel`) exclusively into [`EditorProject`]'s
/// in-memory `"settings.hson"` working copy via [`PropertySession`] (`HsonSourceBackend`),
/// recording 1 `Cmd+Z` Undo step, marking `"settings.hson"` dirty, synchronizing open UI/code-editor
/// state, and leaving `<project.root>/settings.hson` on disk 100% untouched until explicit Save.
pub fn commit_imported_project_icon(
    project: &mut EditorProject,
    mut settings_panel: Option<&mut ProjectSettingsPanelState>,
    mut script_editor: Option<&mut ScriptEditorState>,
    icon_rel: &str,
) -> Result<(), String> {
    if let Some(panel) = settings_panel.as_deref_mut() {
        panel.active_scrub_owner = None;
    }
    let _ = project.commit_any_active_edit_transaction();

    // Flush any pending unsynced code-editor edits (`!project_synced`) into `project` first so
    // manual typing in `ScriptEditorState` is never clobbered without normalizing untouched CRLF!
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(project);
    }

    // Legacy fallback if a broken project folder has no `settings.hson` on disk or in memory.
    if project.read_hson_text(SETTINGS_DOC_PATH).is_err() {
        project.settings_icon = Some(icon_rel.to_string());
        project.settings_icon_revision = project.settings_icon_revision.wrapping_add(1);
        if let Some(panel) = settings_panel {
            panel.last_synced_icon_revision = project.settings_icon_revision;
            panel.doc.icon = Some(icon_rel.to_string());
            panel.needs_inspector_reconcile = true;
        }
        return Ok(());
    }

    let prev_icon_rev = project.settings_icon_revision;
    let icon_addr = settings_root_address().child(PathSegment::Field("icon".into()));
    let icon_schema = PropertySchema::new("icon", ValueDomain::String);
    let write = LeafWrite::SetLiteral(PropertyLiteral::String(icon_rel.to_string()));

    let commit_res = if let Some(ref panel) = settings_panel {
        // Borrow mutably below so `panel` stays usable for post-commit state sync.
        let _ = panel;
        None
    } else {
        let mut temp_session =
            PropertySession::new().with_schema_bundles(vec![build_project_settings_schema_bundle()]);
        Some(temp_session.commit(project, &icon_addr, &icon_schema, write.clone(), None, None))
    };

    let res = match (commit_res, settings_panel) {
        (None, Some(panel)) => {
            let r = panel
                .session
                .commit(project, &icon_addr, &icon_schema, write, None, None);
            if r.is_ok() {
                if project.settings_icon_revision == prev_icon_rev {
                    project.settings_icon_revision = project.settings_icon_revision.wrapping_add(1);
                }
                let _ = panel.sync_from_project_working_copy(project);
                panel.last_synced_icon_revision = project.settings_icon_revision;
                if project
                    .hson_document(SETTINGS_DOC_PATH)
                    .is_some_and(|d| d.dirty)
                {
                    panel.status_message = Some(
                        "Modified settings.hson (unsaved — Cmd+Z to Undo, Save Settings to write to disk)"
                            .to_string(),
                    );
                }
                panel.status_is_error = false;
                panel.needs_inspector_reconcile = true;
            } else if let Err(ref err) = r {
                let _ = panel.sync_from_project_working_copy(project);
                panel.status_message = Some(err.to_string());
                panel.status_is_error = true;
                panel.needs_inspector_reconcile = true;
            }
            r
        }
        (Some(r), None) => {
            if r.is_ok() && project.settings_icon_revision == prev_icon_rev {
                project.settings_icon_revision = project.settings_icon_revision.wrapping_add(1);
            }
            r
        }
        _ => unreachable!(),
    };

    res.map_err(|e| e.to_string())?;

    if let Some(se) = script_editor {
        se.sync_single_hson_from_project(project, SETTINGS_DOC_PATH);
    }

    Ok(())
}

/// Atomically flushes ONLY `rel_path` (`"settings.hson"`) to `<project.root>/settings.hson`
/// without touching any other dirty `.hson`/`.hks` working copies or pending deletions.
fn flush_single_settings_hson_atomic(
    project: &mut EditorProject,
    rel_path: &str,
    source: &str,
) -> Result<(), String> {
    let safe_rel = project.validate_project_rel_path(rel_path)?;

    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::fs;
        use std::io::Write;
        use std::path::Path;
        use std::sync::atomic::{AtomicU64, Ordering};
        static SETTINGS_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

        fn canonical_dir_within_root(
            root: &Path,
            dir: &Path,
        ) -> Result<std::path::PathBuf, String> {
            let canon_root = fs::canonicalize(root).map_err(|e| {
                format!("Failed to canonicalize project root {}: {e}", root.display())
            })?;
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

        let full = project.root.join(&safe_rel);
        let parent = full.parent().ok_or_else(|| {
            format!(
                "Refusing to write {} without a parent directory",
                full.display()
            )
        })?;
        let file_name = full
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty() && *n != "." && *n != "..")
            .ok_or_else(|| format!("Invalid destination file name: {}", full.display()))?
            .to_string();

        let mut probe = parent;
        while !probe.exists() {
            match probe.parent() {
                Some(p) => probe = p,
                None => break,
            }
        }
        canonical_dir_within_root(&project.root, probe)?;
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
        let canon_parent = canonical_dir_within_root(&project.root, parent)?;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = SETTINGS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = canon_parent.join(format!(
            ".hiraku_settings_tmp_{}_{}_{}_{}",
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
            file.write_all(source.as_bytes())?;
            file.sync_all()
        })();
        if let Err(e) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "Failed writing temporary file {}: {e}",
                tmp_path.display()
            ));
        }

        match canonical_dir_within_root(&project.root, &canon_parent) {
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
    }

    if project.hson_document(&safe_rel).is_none() {
        let _ = project.sync_hson_working_copy(&safe_rel, source);
    }
    project.mark_hson_saved(&safe_rel, source);
    Ok(())
}

/// Validates the live `"settings.hson"` working copy and flushes ONLY `"settings.hson"` atomically
/// to disk (**never** regenerating via `to_hson()`, and never flushing unrelated dirty documents!).
pub(super) fn save_settings_to_project(
    state: &mut ProjectSettingsPanelState,
    project: &mut EditorProject,
    mut script_editor: Option<&mut ScriptEditorState>,
) -> bool {
    // 1. Finalize any in-flight scrub transaction on `"settings.hson"` so its latest value is committed.
    state.active_scrub_owner = None;
    if project.has_active_transaction_for_doc(SETTINGS_DOC_PATH) {
        let _ = project.commit_any_active_edit_transaction();
    }

    // 2. Synchronize any pending unsynced typing burst (`!project_synced`) in `ScriptEditorState`
    //    into `EditorProject` first without normalizing untouched CRLF working copies to LF!
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(project);
    }

    // 3. Validate the exact working-copy HSON text before touching disk.
    let raw = match project.read_hson_text(SETTINGS_DOC_PATH) {
        Ok(text) => text,
        Err(err) => {
            state.status_message = Some(err);
            state.status_is_error = true;
            state.needs_inspector_reconcile = true;
            return false;
        }
    };

    let doc = match ProjectSettingsDocument::parse(&raw) {
        Ok(doc) => doc,
        Err(err) => {
            state.status_message = Some(err);
            state.status_is_error = true;
            state.needs_inspector_reconcile = true;
            return false;
        }
    };

    if let Err(errs) = doc.validate() {
        state.status_message = Some(format!("Validation failed: {}", errs.join("; ")));
        state.status_is_error = true;
        state.needs_inspector_reconcile = true;
        return false;
    }

    // 4. Atomically flush ONLY `settings.hson` (`raw`) to disk without regenerating or flushing
    //    unrelated dirty `.char.hson` / `.stage.hson` / `.hks` working copies or pending deletions!
    if let Err(err) = flush_single_settings_hson_atomic(project, SETTINGS_DOC_PATH, &raw) {
        state.status_message = Some(err);
        state.status_is_error = true;
        state.needs_inspector_reconcile = true;
        return false;
    }

    if let Some(se) = script_editor {
        se.sync_single_hson_from_project(project, SETTINGS_DOC_PATH);
    }

    state.doc = doc;
    let _ = state.sync_from_project_working_copy(project);

    // Refresh project assets, story graph, and diagnostics against the newly saved settings.
    project.refresh_assets();
    project.rebuild_graph();
    project.run_diagnostics();
    project.log_info("Saved project/settings.hson");
    project.bump();

    state.status_message = Some("Saved settings.hson".to_string());
    state.status_is_error = false;
    state.needs_inspector_reconcile = true;
    true
}
