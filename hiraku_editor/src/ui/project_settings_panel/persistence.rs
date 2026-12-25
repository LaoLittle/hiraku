use super::*;

pub(super) fn save_settings_to_project(
    state: &mut ProjectSettingsPanelState,
    project: &mut EditorProject,
) -> bool {
    if let Err(err) = state.apply_numeric_buffers() {
        state.status_message = Some(err);
        state.status_is_error = true;
        state.dirty = true;
        return false;
    }

    if let Err(errs) = state.doc.validate() {
        state.status_message = Some(format!("Validation failed: {}", errs.join("; ")));
        state.status_is_error = true;
        state.dirty = true;
        return false;
    }

    let settings_path = project.root.join("settings.hson");
    let serialized = state.doc.to_hson();
    if let Err(err) = state.doc.save(&settings_path) {
        state.status_message = Some(err);
        state.status_is_error = true;
        state.dirty = true;
        return false;
    }
    project.mark_hson_saved("settings.hson", &serialized);

    // Sync live EditorProject fields immediately.
    if let Some(name) = state.doc.name.as_deref().filter(|s| !s.trim().is_empty()) {
        project.name = name.trim().to_string();
    }
    project.settings_icon = state.doc.icon.clone();
    if let Some([w, h]) = state.doc.canvas_size {
        project.canvas_size = (w, h);
    }
    if let Some(startup) = state.doc.effective_startup() {
        project.startup_script = startup.to_string();
    }
    project.refresh_assets();
    project.rebuild_graph();
    project.run_diagnostics();
    project.log_info("Saved project/settings.hson");
    project.bump();

    state.status_message = Some("Saved settings.hson".to_string());
    state.status_is_error = false;
    state.dirty = true;
    true
}

// ---------------------------------------------------------------------------
// Small Formatting / Parsing Utilities
// ---------------------------------------------------------------------------

pub(super) fn non_empty_opt(s: &str) -> Option<String> {
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn fmt_opt_f32(v: Option<f32>) -> String {
    v.map(|f| format!("{f}")).unwrap_or_default()
}

pub(super) fn parse_opt_f32(raw: &str, field: &str) -> Result<Option<f32>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val: f32 = trimmed
        .parse()
        .map_err(|_| format!("Invalid number for `{field}`: `{trimmed}`"))?;
    Ok(Some(val))
}

pub(super) fn toggle_opt_bool(slot: &mut Option<bool>, default_val: bool) {
    let current = slot.unwrap_or(default_val);
    *slot = Some(!current);
}
