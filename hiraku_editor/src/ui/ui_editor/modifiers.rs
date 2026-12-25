use super::actions::ON_CHANGE_PRESETS;
use super::components::{
    AddUiModifierChip, QuickModifierPresetChip, RemoveUiModifierBtn, UiModifierColorChannelInput,
    UiModifierColorSwatch, UiModifierScalarInput, UiModifierValueInput, UiToggleModifierRawModeBtn,
};
use super::inspector::{init_seeded_input, spawn_section_title};
use super::state::{UiEditorState, apply_ui_source_edit, quick_hash};
use crate::layout::Tooltip;
use crate::model::EditorProject;
use crate::model::ui_document::{
    UiModifierCategory, parse_ui_document_entry, remove_widget_modifier_at, ui_modifier_catalog,
    ui_modifier_spec, upsert_widget_modifier, upsert_widget_modifier_at,
};
use crate::theme::colors;
use crate::ui::widgets::{
    ColorPanelCancelled, ColorPanelChange, ColorPanelPopover, FieldSync, NumberConstraints,
    OverlayDismissReason, OverlayDismissed, PetalsColorPanelProps, PetalsColorSwatchProps,
    PetalsScalarInputProps, ScalarDraftChanged, ScalarEditCancelled, ScalarValueChange,
    SegmentOption, SegmentSelected, dismiss_overlay, parse_scalar_text, should_emit_text_edit,
    spawn_color_panel_popover, spawn_color_swatch, spawn_scalar_input, spawn_segmented_chips,
    sync_color_swatch, sync_scalar_input, validate_number_raw,
};
use bevy::feathers::constants::fonts;
use bevy::input_focus::InputFocus;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate, TextEditChange};
use bevy::ui_widgets::Activate;
use bevy::window::SystemCursorIcon;
use hiraku_petals::{PetalsTextInput, PetalsTextInputContainer};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UiScrubKey {
    Modifier(usize),
    InspectorField(super::components::UiFieldKind),
}

/// Shared state for UI Editor per-modifier `fx` raw expression mode toggles.
#[derive(Resource, Default)]
pub(super) struct UiModifierEditState {
    /// `(doc_path, widget_id, modifier_index)` explicitly switched to raw HKS expression editing.
    pub(super) raw_mode_overrides: HashSet<(String, usize, usize)>,
}

fn ui_scrub_transaction_id(widget_id: usize, key: &UiScrubKey) -> String {
    match key {
        UiScrubKey::Modifier(idx) => format!("ui_mod:{widget_id}:{idx}"),
        UiScrubKey::InspectorField(kind) => format!("ui_field:{widget_id}:{kind:?}"),
    }
}

#[derive(Component, Clone, Copy)]
struct ActiveUiModifierColorPopover {
    swatch: Entity,
    modifier_index: usize,
    has_alpha: bool,
}

/// Returns `true` when `method` is a UI RGB/RGBA color modifier.
pub(crate) fn is_ui_color_modifier_method(method: &str) -> bool {
    matches!(
        method,
        "color" | "surface" | "hoveredSurface" | "overlay" | "tint" | "borderColor"
    )
}

/// Parses a literal 3-channel RGB or 4-channel RGBA UI modifier argument list (`0.0..=1.0` floats)
/// into `([r, g, b, a], has_alpha)`. Returns `None` if any argument is a non-literal HKS expression.
pub(crate) fn parse_ui_color_literal_args(args_raw: &str) -> Option<([f32; 4], bool)> {
    let trimmed = args_raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split(',').collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let mut vals = [1.0_f32; 4];
    for (idx, part) in parts.iter().enumerate() {
        let num = parse_scalar_text(part.trim(), true)?;
        vals[idx] = (num as f32).clamp(0.0, 1.0);
    }
    Some((vals, parts.len() == 4))
}

/// Formats a single UI color float channel (`0.0..=1.0`) cleanly without trailing float noise.
pub(crate) fn format_ui_color_channel(val: f32) -> String {
    let clamped = val.clamp(0.0, 1.0);
    let s = format!("{clamped:.3}");
    let trimmed = s.trim_end_matches('0');
    if trimmed.ends_with('.') {
        format!("{trimmed}0")
    } else {
        trimmed.to_string()
    }
}

/// Formats normalized `[r, g, b, a]` into UI `.hks` modifier arguments (`"r, g, b"` or `"r, g, b, a"`).
pub(crate) fn format_ui_color_args(rgba: [f32; 4], has_alpha: bool) -> String {
    let count = if has_alpha { 4 } else { 3 };
    (0..count)
        .map(|i| format_ui_color_channel(rgba[i]))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Returns the authoritative numeric bounds and step quantum for a scalar UI modifier `method`.
///
/// Shared between [`ui_scalar_modifier_constraints`] (control mounting) and
/// [`apply_ui_scalar_modifier_text`] (draft & scrub write-back) so out-of-bounds drafts such as
/// `opacity(2)` can NEVER enter `.hks` source (§7.2).
pub(crate) fn ui_modifier_number_constraints_for_method(method: &str) -> NumberConstraints {
    let allow_float = method != "overlayOrder";
    let (min, max, step) = match method {
        "fontSize" | "lineHeight" => (Some(1.0), None, Some(1.0)),
        "width" | "height" | "padding" | "gap" | "borderRadius" | "borderWidth"
        | "scrollSpeed" => (Some(0.0), None, Some(1.0)),
        "opacity" => (Some(0.0), Some(1.0), Some(0.01)),
        "textAlign" => (Some(0.0), Some(1.0), Some(0.05)),
        "hoverBrightness" => (Some(0.0), None, Some(0.05)),
        "hoverScale" | "pressScale" => (Some(0.0), None, Some(0.01)),
        "rotation" | "overlayOrder" => (None, None, Some(1.0)),
        _ => (None, None, Some(1.0)),
    };
    NumberConstraints {
        allow_float,
        min,
        max,
        step,
    }
}

/// Returns scalar drag/edit constraints when a UI modifier has a single numeric literal argument.
/// Non-literal HKS expressions (e.g. `dialogue.revealedCharacters`, `theme.size`, `.easeOut`, `300ms`)
/// return `None` so they remain editable as raw text without data loss.
pub(crate) fn ui_scalar_modifier_constraints(
    method: &str,
    args_raw: &str,
    has_block: bool,
) -> Option<NumberConstraints> {
    if has_block || is_ui_color_modifier_method(method) {
        return None;
    }
    if ui_modifier_spec(method).is_some_and(|s| s.is_zero_arg || s.is_block) {
        return None;
    }
    let trimmed = args_raw.trim();
    if trimmed.is_empty() || trimmed.contains(',') {
        return None;
    }
    let constraints = ui_modifier_number_constraints_for_method(method);
    parse_scalar_text(trimmed, constraints.allow_float)?;
    Some(constraints)
}

/// Applies a live or committed UI `.hks` edit through [`EditorProject`]'s atomic Edit Transaction
/// API (§7.3) while keeping mounted inspector controls alive mid-drag / mid-popover.
pub(super) fn apply_coalesced_ui_edit(
    project: &mut EditorProject,
    state: &mut UiEditorState,
    _scrub_state: &mut UiModifierEditState,
    widget_id: usize,
    key: UiScrubKey,
    updated: String,
    committed: bool,
    keep_inspector_mounted: bool,
) -> bool {
    let Some(path) = state.active_doc.clone() else {
        return false;
    };
    if hiraku_script::parse_program(&updated).is_err() {
        return false;
    }
    let Some(pre_source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return false;
    };

    let tx_id = ui_scrub_transaction_id(widget_id, &key);
    let tx_active = project.is_edit_transaction_active(&path, &tx_id);

    if updated == pre_source {
        if committed {
            if tx_active {
                project.commit_edit_transaction(&path, &tx_id);
            }
            if !keep_inspector_mounted {
                state.diag_dirty = true;
            }
        }
        return false;
    }

    state.model = parse_ui_document_entry(
        &updated,
        project.canvas_size,
        state.active_entry.as_deref(),
    );
    state.last_doc_source_hash = quick_hash(&updated);

    if !committed {
        project.begin_edit_transaction(&path, &tx_id);
        project.preview_transaction_source(&path, &tx_id, updated);
    } else if tx_active {
        project.preview_transaction_source(&path, &tx_id, updated);
        project.commit_edit_transaction(&path, &tx_id);
    } else {
        project.commit_any_active_edit_transaction();
        project.update_raw_source(&path, updated);
    }

    project.sync_authoring_index();
    state.authoring_index.sync_project(project);
    state.last_project_revision = project.revision;
    state.canvas_dirty = true;
    if committed && !keep_inspector_mounted {
        state.diag_dirty = true;
    }
    true
}

/// Cancels an active UI Editor scrub/popover transaction via [`EditorProject::cancel_edit_transaction`],
/// restoring the pre-interaction `.hks` source with zero Undo pollution (§7.3 & §7.5).
pub(super) fn cancel_coalesced_ui_edit(
    project: &mut EditorProject,
    state: &mut UiEditorState,
    widget_id: usize,
    key: UiScrubKey,
    keep_inspector_mounted: bool,
) -> bool {
    let Some(path) = state.active_doc.clone() else {
        return false;
    };
    let tx_id = ui_scrub_transaction_id(widget_id, &key);
    if !project.is_edit_transaction_active(&path, &tx_id) {
        return false;
    }
    let reverted = project.cancel_edit_transaction(&path, &tx_id);
    if let Some(restored_src) = project.documents.get(&path).map(|d| d.source.clone()) {
        state.model = parse_ui_document_entry(
            &restored_src,
            project.canvas_size,
            state.active_entry.as_deref(),
        );
        state.last_doc_source_hash = quick_hash(&restored_src);
    }
    project.sync_authoring_index();
    state.authoring_index.sync_project(project);
    state.last_project_revision = project.revision;
    state.canvas_dirty = true;
    if !keep_inspector_mounted {
        state.diag_dirty = true;
    }
    reverted
}

pub(super) fn on_modifier_category_selected(
    ev: On<SegmentSelected>,
    mut state: ResMut<UiEditorState>,
) {
    if let Some(&cat) = UiModifierCategory::all()
        .iter()
        .find(|c| c.label() == ev.selected_id)
        && state.modifier_category != cat
    {
        state.modifier_category = cat;
        state.inspector_dirty = true;
    }
}

pub(super) fn on_add_modifier_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AddUiModifierChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let default_val = ui_modifier_spec(&chip.0)
        .map(|s| s.default_syntax)
        .unwrap_or("()");
    let updated = upsert_widget_modifier(&source, &node, &chip.0, default_val);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_remove_modifier_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveUiModifierBtn>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut edit_state: Option<ResMut<UiModifierEditState>>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    if let Some(ref mut es) = edit_state {
        es.raw_mode_overrides.remove(&(path.clone(), sel_id, btn.0));
    }
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(btn.0))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = remove_widget_modifier_at(&source, &modifier);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_toggle_modifier_raw_mode_press(
    mut press: On<PointerPress>,
    q_btns: Query<&UiToggleModifierRawModeBtn>,
    mut state: ResMut<UiEditorState>,
    mut edit_state: ResMut<UiModifierEditState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let key = (path, sel_id, btn.0);
    if !edit_state.raw_mode_overrides.remove(&key) {
        edit_state.raw_mode_overrides.insert(key);
    }
    state.inspector_dirty = true;
}

pub(super) fn on_quick_modifier_preset_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickModifierPresetChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(chip.modifier_index))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = upsert_widget_modifier_at(&source, &modifier, &chip.value);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_ui_modifier_value_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    mut q_inputs: Query<(&UiModifierValueInput, &EditableText, &mut FieldSync)>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let target = change.event_target();
    let Ok((input, editable, mut sync)) = q_inputs.get_mut(target) else {
        return;
    };
    let Some(val) = should_emit_text_edit(target, editable, &mut sync, &focus) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(input.0))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = upsert_widget_modifier_at(&source, &modifier, &val);
    if updated != source && hiraku_script::parse_program(&updated).is_ok() {
        state.model = parse_ui_document_entry(
            &updated,
            project.canvas_size,
            state.active_entry.as_deref(),
        );
        state.last_doc_source_hash = quick_hash(&updated);
        project.update_raw_source(&path, updated);
        project.sync_authoring_index();
        state.authoring_index.sync_project(&project);
        state.canvas_dirty = true;
        state.diag_dirty = true;
    }
}

fn apply_ui_scalar_modifier_text(
    mod_idx: usize,
    raw_val: &str,
    committed: bool,
    project: &mut EditorProject,
    state: &mut UiEditorState,
    edit_state: &mut UiModifierEditState,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(mod_idx))
        .cloned()
    else {
        return;
    };
    let constraints = ui_modifier_number_constraints_for_method(&modifier.method);
    if validate_number_raw(
        raw_val.trim(),
        constraints.allow_float,
        constraints.min,
        constraints.max,
    ) != crate::ui::widgets::ValidationState::Valid
    {
        return;
    }
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = upsert_widget_modifier_at(&source, &modifier, raw_val.trim());
    apply_coalesced_ui_edit(
        project,
        state,
        edit_state,
        sel_id,
        UiScrubKey::Modifier(mod_idx),
        updated,
        committed,
        false,
    );
}

fn on_ui_modifier_scalar_value_change(
    ev: On<ScalarValueChange>,
    q_inputs: Query<&UiModifierScalarInput>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut edit_state: ResMut<UiModifierEditState>,
) {
    if let Ok(input) = q_inputs.get(ev.entity) {
        apply_ui_scalar_modifier_text(
            input.0,
            &ev.formatted,
            ev.committed,
            &mut project,
            &mut state,
            &mut edit_state,
        );
    }
}

fn on_ui_modifier_scalar_draft_changed(
    ev: On<ScalarDraftChanged>,
    q_inputs: Query<&UiModifierScalarInput>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut edit_state: ResMut<UiModifierEditState>,
) {
    if ev.validation != crate::ui::widgets::ValidationState::Valid {
        return;
    }
    if let Ok(input) = q_inputs.get(ev.entity) {
        apply_ui_scalar_modifier_text(
            input.0,
            &ev.text,
            false,
            &mut project,
            &mut state,
            &mut edit_state,
        );
    }
}

fn on_ui_modifier_scalar_cancelled(
    ev: On<ScalarEditCancelled>,
    q_inputs: Query<&UiModifierScalarInput>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if let Ok(input) = q_inputs.get(ev.entity)
        && let Some(sel_id) = state.selected_widget
    {
        cancel_coalesced_ui_edit(
            &mut project,
            &mut state,
            sel_id,
            UiScrubKey::Modifier(input.0),
            false,
        );
    }
}

fn apply_ui_color_channel_modifier_text(
    spec: UiModifierColorChannelInput,
    raw_val: &str,
    committed: bool,
    project: &mut EditorProject,
    state: &mut UiEditorState,
    edit_state: &mut UiModifierEditState,
    commands: &mut Commands,
) {
    if validate_number_raw(raw_val.trim(), true, Some(0.0), Some(1.0))
        != crate::ui::widgets::ValidationState::Valid
    {
        return;
    }
    let Ok(parsed_ch) = raw_val.trim().parse::<f32>() else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(spec.modifier_index))
        .cloned()
    else {
        return;
    };
    let (mut rgba, has_alpha) =
        parse_ui_color_literal_args(&modifier.args_raw).unwrap_or(([1.0; 4], spec.has_alpha));
    if spec.channel_index < 4 {
        rgba[spec.channel_index] = parsed_ch.clamp(0.0, 1.0);
    }
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let formatted_args = format_ui_color_args(rgba, has_alpha);
    let updated = upsert_widget_modifier_at(&source, &modifier, &formatted_args);
    apply_coalesced_ui_edit(
        project,
        state,
        edit_state,
        sel_id,
        UiScrubKey::Modifier(spec.modifier_index),
        updated,
        committed,
        !committed,
    );

    let mod_idx = spec.modifier_index;
    commands.queue(move |world: &mut World| {
        let swatches: Vec<Entity> = world
            .query::<(Entity, &UiModifierColorSwatch)>()
            .iter(world)
            .filter(|(_, s)| s.modifier_index == mod_idx)
            .map(|(e, _)| e)
            .collect();
        for sw in swatches {
            sync_color_swatch(world, sw, rgba, has_alpha, false, false);
        }
    });
}

fn on_ui_modifier_color_channel_value_change(
    ev: On<ScalarValueChange>,
    q_inputs: Query<&UiModifierColorChannelInput>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut edit_state: ResMut<UiModifierEditState>,
    mut commands: Commands,
) {
    if let Ok(&spec) = q_inputs.get(ev.entity) {
        apply_ui_color_channel_modifier_text(
            spec,
            &ev.formatted,
            ev.committed,
            &mut project,
            &mut state,
            &mut edit_state,
            &mut commands,
        );
    }
}

fn on_ui_modifier_color_channel_draft_changed(
    ev: On<ScalarDraftChanged>,
    q_inputs: Query<&UiModifierColorChannelInput>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut edit_state: ResMut<UiModifierEditState>,
    mut commands: Commands,
) {
    if ev.validation != crate::ui::widgets::ValidationState::Valid {
        return;
    }
    if let Ok(&spec) = q_inputs.get(ev.entity) {
        apply_ui_color_channel_modifier_text(
            spec,
            &ev.text,
            false,
            &mut project,
            &mut state,
            &mut edit_state,
            &mut commands,
        );
    }
}

fn on_ui_modifier_color_channel_cancelled(
    ev: On<ScalarEditCancelled>,
    q_inputs: Query<&UiModifierColorChannelInput>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut commands: Commands,
) {
    let Ok(&spec) = q_inputs.get(ev.entity) else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    cancel_coalesced_ui_edit(
        &mut project,
        &mut state,
        sel_id,
        UiScrubKey::Modifier(spec.modifier_index),
        false,
    );
    let restored_rgba = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(spec.modifier_index))
        .and_then(|m| parse_ui_color_literal_args(&m.args_raw))
        .map(|(rgba, _)| rgba)
        .unwrap_or([1.0; 4]);
    let mod_idx = spec.modifier_index;
    let has_alpha = spec.has_alpha;
    commands.queue(move |world: &mut World| {
        let swatches: Vec<Entity> = world
            .query::<(Entity, &UiModifierColorSwatch)>()
            .iter(world)
            .filter(|(_, s)| s.modifier_index == mod_idx)
            .map(|(e, _)| e)
            .collect();
        for sw in swatches {
            sync_color_swatch(world, sw, restored_rgba, has_alpha, false, false);
        }
    });
}

fn on_ui_modifier_color_swatch_activate(
    ev: On<Activate>,
    q_swatches: Query<&UiModifierColorSwatch>,
    mut commands: Commands,
) {
    let swatch = ev.entity;
    let Ok(&sw_meta) = q_swatches.get(swatch) else {
        return;
    };
    commands.queue(move |world: &mut World| {
        if world.get_entity(swatch).is_err() {
            return;
        }
        let existing_popovers: Vec<(Entity, Entity)> = world
            .query::<(Entity, &ColorPanelPopover)>()
            .iter(world)
            .map(|(overlay_root, pop)| (overlay_root, pop.overlay.anchor))
            .collect();
        let mut closed_same = false;
        for (overlay_root, anchor) in existing_popovers {
            dismiss_overlay(world, overlay_root, OverlayDismissReason::Programmatic);
            if anchor == swatch {
                closed_same = true;
            }
        }
        if closed_same {
            return;
        }
        let rgba = world
            .get::<crate::ui::widgets::PetalsColorSwatchState>(swatch)
            .map(|s| s.rgba)
            .unwrap_or([1.0, 1.0, 1.0, 1.0]);
        let popover = spawn_color_panel_popover(
            world,
            swatch,
            PetalsColorPanelProps {
                rgba,
                has_alpha: sw_meta.has_alpha,
                is_byte_range: false,
            },
        );
        world
            .entity_mut(popover.color_panel)
            .insert(ActiveUiModifierColorPopover {
                swatch,
                modifier_index: sw_meta.modifier_index,
                has_alpha: sw_meta.has_alpha,
            })
            .observe(on_ui_modifier_color_panel_change)
            .observe(on_ui_modifier_color_panel_cancelled);
        world
            .entity_mut(popover.overlay.root)
            .observe(|_: On<OverlayDismissed>, mut st: ResMut<UiEditorState>| {
                st.diag_dirty = true;
            });
    });
}

fn on_ui_modifier_color_panel_change(
    ev: On<ColorPanelChange>,
    q_popovers: Query<&ActiveUiModifierColorPopover>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut edit_state: ResMut<UiModifierEditState>,
    mut commands: Commands,
) {
    let Ok(&link) = q_popovers.get(ev.entity) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(link.modifier_index))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let formatted_args = format_ui_color_args(ev.rgba, link.has_alpha);
    let updated = upsert_widget_modifier_at(&source, &modifier, &formatted_args);
    apply_coalesced_ui_edit(
        &mut project,
        &mut state,
        &mut edit_state,
        sel_id,
        UiScrubKey::Modifier(link.modifier_index),
        updated,
        ev.committed,
        true,
    );

    let swatch = link.swatch;
    let mod_idx = link.modifier_index;
    let has_alpha = link.has_alpha;
    let rgba = ev.rgba;
    commands.queue(move |world: &mut World| {
        if world.get_entity(swatch).is_ok() {
            sync_color_swatch(world, swatch, rgba, has_alpha, false, false);
        }
        let channels: Vec<(Entity, usize)> = world
            .query::<(Entity, &UiModifierColorChannelInput)>()
            .iter(world)
            .filter(|(_, c)| c.modifier_index == mod_idx)
            .map(|(e, c)| (e, c.channel_index))
            .collect();
        for (ch_ent, ch_idx) in channels {
            if ch_idx < 4 {
                let formatted = format_ui_color_channel(rgba[ch_idx]);
                let props = PetalsScalarInputProps::new(formatted, true)
                    .with_range(Some(0.0), Some(1.0))
                    .with_step(Some(0.01))
                    .with_prefix(["R", "G", "B", "A"][ch_idx]);
                sync_scalar_input(world, ch_ent, &props);
            }
        }
    });
}

fn on_ui_modifier_color_panel_cancelled(
    ev: On<ColorPanelCancelled>,
    q_popovers: Query<&ActiveUiModifierColorPopover>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut commands: Commands,
) {
    let Ok(&link) = q_popovers.get(ev.entity) else {
        return;
    };
    if let Some(sel_id) = state.selected_widget {
        cancel_coalesced_ui_edit(
            &mut project,
            &mut state,
            sel_id,
            UiScrubKey::Modifier(link.modifier_index),
            true,
        );
    }
    let swatch = link.swatch;
    let mod_idx = link.modifier_index;
    let has_alpha = link.has_alpha;
    let rgba = ev.restored_rgba;
    commands.queue(move |world: &mut World| {
        if world.get_entity(swatch).is_ok() {
            sync_color_swatch(world, swatch, rgba, has_alpha, false, false);
        }
        let channels: Vec<(Entity, usize)> = world
            .query::<(Entity, &UiModifierColorChannelInput)>()
            .iter(world)
            .filter(|(_, c)| c.modifier_index == mod_idx)
            .map(|(e, c)| (e, c.channel_index))
            .collect();
        for (ch_ent, ch_idx) in channels {
            if ch_idx < 4 {
                let formatted = format_ui_color_channel(rgba[ch_idx]);
                let props = PetalsScalarInputProps::new(formatted, true)
                    .with_range(Some(0.0), Some(1.0))
                    .with_step(Some(0.01))
                    .with_prefix(["R", "G", "B", "A"][ch_idx]);
                sync_scalar_input(world, ch_ent, &props);
            }
        }
    });
}

pub(super) fn spawn_modifiers_section(
    commands: &mut Commands,
    insp_ent: Entity,
    state: &UiEditorState,
    node: &crate::model::ui_document::UiWidgetNode,
) {
    commands.queue(|world: &mut World| {
        world.init_resource::<UiModifierEditState>();
    });

    // 1. Applied Modifiers list (excluding `at`/`size` which are in TRANSFORM)
    let visible_mods: Vec<(usize, &crate::model::ui_document::UiModifier)> = node
        .modifiers
        .iter()
        .enumerate()
        .filter(|(_, m)| !matches!(m.method.as_str(), "at" | "size"))
        .collect();

    let applied_hdr = spawn_section_title(
        commands,
        &format!("MODIFIERS ({})", visible_mods.len()),
    );
    commands.entity(insp_ent).add_child(applied_hdr);

    let active_path = state.active_doc.clone().unwrap_or_default();
    let widget_id = node.id;

    for (mod_idx, m) in visible_mods {
        let method_lbl = format!(".{}", m.method);
        let cat_lbl = m.category.label();
        let edit_seed = m.edit_value();
        let color_lit = if m.block_raw.is_none() && is_ui_color_modifier_method(&m.method) {
            parse_ui_color_literal_args(&m.args_raw)
        } else {
            None
        };
        let scalar_constraints =
            ui_scalar_modifier_constraints(&m.method, &m.args_raw, m.block_raw.is_some());
        let supports_structured = color_lit.is_some() || scalar_constraints.is_some();

        let right_actions = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
            })
            .id();

        if supports_structured {
            let fx_chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(4), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    UiToggleModifierRawModeBtn(mod_idx)
                    Tooltip("Toggle structured control / raw HKS expression")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_toggle_modifier_raw_mode_press)
                    Children [
                        Text("fx")
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(8.5) }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(right_actions).add_child(fx_chip);
        }

        let rm_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(1)),
                    border_radius: BorderRadius::all(px(2)),
                }
                RemoveUiModifierBtn(mod_idx)
                Tooltip("Remove Modifier")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_remove_modifier_press)
                Children [
                    Text("×")
                    TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                    TextColor({colors::ERROR_RED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(right_actions).add_child(rm_btn);

        let header_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                    }
                    Children [
                        Text({method_lbl})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.5) }
                        TextColor({colors::CALL_CYAN})
                        --
                        Text({cat_lbl})
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.0) }
                        TextColor({colors::TEXT_MUTED})
                    ]
                ]
            })
            .add_child(right_actions)
            .id();

        let control_host = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
                ..default()
            })
            .id();

        let doc_key = active_path.clone();
        let raw_args_clone = m.args_raw.clone();
        commands.queue(move |world: &mut World| {
            if world.get_entity(control_host).is_err() {
                return;
            }
            world.init_resource::<UiModifierEditState>();
            let force_raw = world
                .resource::<UiModifierEditState>()
                .raw_mode_overrides
                .contains(&(doc_key, widget_id, mod_idx));

            if !force_raw
                && let Some((rgba, has_alpha)) = color_lit
            {
                let swatch = spawn_color_swatch(
                    world,
                    control_host,
                    PetalsColorSwatchProps {
                        rgba,
                        has_alpha,
                        show_hex: false,
                        swatch_width: 20.0,
                        swatch_height: 19.0,
                        disabled: false,
                    },
                );
                world
                    .entity_mut(swatch.root)
                    .insert(UiModifierColorSwatch {
                        modifier_index: mod_idx,
                        has_alpha,
                    })
                    .observe(on_ui_modifier_color_swatch_activate);

                let raw_parts: Vec<&str> = raw_args_clone.split(',').map(str::trim).collect();
                let ch_count = if has_alpha { 4 } else { 3 };
                for ch_idx in 0..ch_count {
                    let ch_text = raw_parts
                        .get(ch_idx)
                        .copied()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format_ui_color_channel(rgba[ch_idx]));
                    let props = PetalsScalarInputProps::new(ch_text, true)
                        .with_range(Some(0.0), Some(1.0))
                        .with_step(Some(0.01))
                        .with_prefix(["R", "G", "B", "A"][ch_idx]);
                    let scalar = spawn_scalar_input(world, control_host, props);
                    if let Some(mut node) = world.get_mut::<Node>(scalar.root) {
                        node.min_width = px(0.0);
                        node.padding = UiRect::axes(px(4.0), px(2.0));
                    }
                    world
                        .entity_mut(scalar.root)
                        .insert(UiModifierColorChannelInput {
                            modifier_index: mod_idx,
                            channel_index: ch_idx,
                            has_alpha,
                        })
                        .observe(on_ui_modifier_color_channel_value_change)
                        .observe(on_ui_modifier_color_channel_draft_changed)
                        .observe(on_ui_modifier_color_channel_cancelled);
                }
            } else if !force_raw
                && let Some(constraints) = scalar_constraints
            {
                let props = PetalsScalarInputProps::new(raw_args_clone.trim(), constraints.allow_float)
                    .with_range(constraints.min, constraints.max)
                    .with_step(constraints.step);
                let scalar = spawn_scalar_input(world, control_host, props);
                world
                    .entity_mut(scalar.root)
                    .insert(UiModifierScalarInput(mod_idx))
                    .observe(on_ui_modifier_scalar_value_change)
                    .observe(on_ui_modifier_scalar_draft_changed)
                    .observe(on_ui_modifier_scalar_cancelled);
            } else if world.contains_resource::<AssetServer>()
                && world.contains_resource::<Assets<bevy::scene::ScenePatch>>()
            {
                let mod_input_box = world
                    .spawn_scene(bsn! {
                        @PetalsTextInputContainer
                        Node {
                            width: percent(100),
                            height: px(23),
                            align_items: AlignItems::Center,
                        }
                        Children [
                            @PetalsTextInput
                            UiModifierValueInput(mod_idx)
                            on(on_ui_modifier_value_changed)
                        ]
                    })
                    .expect("spawn modifier text input")
                    .id();
                world.entity_mut(mod_input_box).insert(ChildOf(control_host));
                if let Some(children) = world.get::<Children>(mod_input_box).map(|c| c.to_vec()) {
                    for child in children {
                        if let Some(mut editable) = world.get_mut::<EditableText>(child) {
                            editable.pending_edits.clear();
                            editable.pending_paste = None;
                            editable.editor_mut().set_text(&edit_seed);
                            world.entity_mut(child).insert(FieldSync {
                                last_committed: edit_seed.clone(),
                                pending_seed: None,
                            });
                        }
                    }
                }
            } else {
                let text_ent = crate::ui::widgets::spawn_text_field(
                    world,
                    control_host,
                    &edit_seed,
                    "",
                    true,
                );
                world
                    .entity_mut(text_ent)
                    .insert(UiModifierValueInput(mod_idx))
                    .observe(on_ui_modifier_value_changed);
            }
        });

        let mod_card = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    padding: UiRect::all(px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_BG})
                BorderColor::all(colors::PANEL_BORDER)
            })
            .add_children(&[header_row, control_host])
            .id();

        // Structured quick presets for common event & state modifiers
        let presets: &[(&str, &str)] = match m.method.as_str() {
            "onBack" => &[
                ("close()", "{ close() }"),
                ("ui.close", "{ ui.close(()) }"),
                ("Hide UI", "{ story.hideInterface() }"),
            ],
            "onShortcut" => &[
                ("Esc -> close", "(\"Escape\") { close() }"),
                ("RightClick", "(\"MouseRight\") { close() }"),
                ("H -> History", "(\"KeyH\") { ui.open(.history) }"),
            ],
            "onHoverChange" => &[("No-op", "{ h: Bool -> () }")],
            "onChange" => ON_CHANGE_PRESETS,
            "onCommit" => &[
                ("Float", "{ v: Float -> () }"),
                ("String", "{ v: String -> () }"),
            ],
            "after" => &[("close()", "{ close() }"), ("ui.close", "{ ui.close(()) }")],
            _ => &[],
        };
        if !presets.is_empty() {
            let p_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(3),
                        row_gap: px(3),
                    }
                })
                .id();
            for (plbl, pval) in presets {
                let p_label = (*plbl).to_string();
                let p_val = (*pval).to_string();
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(5), px(1)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        QuickModifierPresetChip {
                            modifier_index: {mod_idx},
                            value: {p_val},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_quick_modifier_preset_press)
                        Children [
                            Text({p_label})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.0) }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(p_row).add_child(chip);
            }
            commands.entity(mod_card).add_child(p_row);
        }

        commands.entity(insp_ent).add_child(mod_card);
    }

    // 2. Categorized `+ ADD MODIFIER` picker via shared `SegmentedChips`
    let add_hdr = spawn_section_title(commands, "+ ADD MODIFIER");
    commands.entity(insp_ent).add_child(add_hdr);

    let cat_host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            ..default()
        })
        .id();
    commands.entity(insp_ent).add_child(cat_host);
    let selected_cat = state.modifier_category.label().to_string();
    let cat_options: Vec<SegmentOption> = UiModifierCategory::all()
        .iter()
        .map(|cat| SegmentOption {
            id: cat.label().into(),
            label: cat.label().into(),
            ..default()
        })
        .collect();
    commands.queue(move |world: &mut World| {
        if world.get_entity(cat_host).is_ok() {
            let group = spawn_segmented_chips(world, cat_host, &selected_cat, &cat_options);
            world.entity_mut(group).observe(on_modifier_category_selected);
        }
    });

    let specs_wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(4),
            }
        })
        .id();
    for spec in ui_modifier_catalog()
        .iter()
        .filter(|s| s.category == state.modifier_category && !matches!(s.method, "at" | "size"))
    {
        let present = node.modifiers.iter().any(|m| m.method == spec.method);
        let lbl = format!("+ .{}", spec.method);
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if present { colors::ROW_SELECTED_BG } else { colors::TOOLBAR_BG }})
                BorderColor::all(if present { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                AddUiModifierChip({spec.method.to_string()})
                Tooltip({spec.description})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_add_modifier_chip_press)
                Children [
                    Text({lbl})
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                    TextColor({if present { colors::TEXT_PRIMARY } else { colors::CALL_CYAN }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(specs_wrap).add_child(chip);
    }
    commands.entity(insp_ent).add_child(specs_wrap);
    let _ = init_seeded_input;
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod scalar_and_color_modifier_tests {
    use super::*;
    use crate::model::project::ScriptDocument;
    use crate::model::ui_document::parse_ui_document;
    use crate::ui::widgets::{EditorWidgetsPlugin, OverlayStack, ScalarInputConfig};

    #[test]
    fn ui_editor_scalar_and_color_modifiers_round_trip_and_preserve_non_literal_expressions() {
        let initial_ui_hks = r#"global fn view(close: Fn() -> Unit) -> UiNode {
    canvas {
        column {
            text("Title").fontSize(32).color(1.0, 0.8, 0.4, 1.0).reveal(dialogue.revealedCharacters)
        }.padding(16).gap(12).surface(0.12, 0.14, 0.2, 0.9).opacity(0.85).color(themeR, 1.0, 1.0, 1.0)
    }
}
"#;

        // 1. Pure classifier checks: literal scalars/colors upgrade; arbitrary expressions stay raw text.
        assert!(ui_scalar_modifier_constraints("fontSize", "32", false).is_some());
        assert!(ui_scalar_modifier_constraints("padding", "16", false).is_some());
        assert!(ui_scalar_modifier_constraints("opacity", "0.85", false).is_some());
        assert!(ui_scalar_modifier_constraints("borderRadius", "8", false).is_some());
        assert!(ui_scalar_modifier_constraints("borderWidth", "2", false).is_some());
        assert!(
            ui_scalar_modifier_constraints("reveal", "dialogue.revealedCharacters", false)
                .is_none(),
            "non-literal HKS expression must remain a raw text input"
        );
        assert_eq!(
            parse_ui_color_literal_args("0.12, 0.14, 0.2, 0.9"),
            Some(([0.12, 0.14, 0.2, 0.9], true))
        );
        assert_eq!(
            parse_ui_color_literal_args("0.25, 0.5, 1.0"),
            Some(([0.25, 0.5, 1.0, 1.0], false))
        );
        assert!(
            parse_ui_color_literal_args("themeR, 1.0, 1.0, 1.0").is_none(),
            "color modifier with variable expression must remain editable as raw text"
        );

        // 2. Full ECS round-trip: mount `spawn_modifiers_section` on the `column` widget.
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            EditorWidgetsPlugin,
        ))
        .init_asset::<Font>()
        .init_resource::<ButtonInput<KeyCode>>();

        let mut project = EditorProject::load_embedded_demo();
        project.documents.insert(
            "ui/test_card.hks".into(),
            ScriptDocument::from_source("ui/test_card.hks".into(), initial_ui_hks.into(), false),
        );

        let mut ui_state = UiEditorState::default();
        ui_state.active_doc = Some("ui/test_card.hks".into());
        ui_state.model = parse_ui_document(initial_ui_hks, (1920, 1080));
        let col_node = ui_state
            .model
            .nodes
            .iter()
            .find(|n| n.callee_name == "column")
            .expect("column widget")
            .clone();
        ui_state.selected_widget = Some(col_node.id);

        app.insert_resource(project);
        app.insert_resource(ui_state);

        let insp_root = app.world_mut().spawn(Node::default()).id();
        {
            let st_snapshot = app
                .world()
                .resource::<UiEditorState>()
                .model
                .node(col_node.id)
                .unwrap()
                .clone();
            let mut commands = app.world_mut().commands();
            let st = UiEditorState {
                active_doc: Some("ui/test_card.hks".into()),
                selected_widget: Some(col_node.id),
                ..default()
            };
            spawn_modifiers_section(&mut commands, insp_root, &st, &st_snapshot);
        }
        app.update();

        // `.padding(16)`, `.gap(12)`, `.opacity(0.85)` mounted as `UiModifierScalarInput` with neutral accents.
        let scalar_mods: Vec<(Entity, usize, Option<Color>)> = app
            .world_mut()
            .query::<(Entity, &UiModifierScalarInput, &ScalarInputConfig)>()
            .iter(app.world())
            .map(|(e, m, cfg)| (e, m.0, cfg.prefix_accent))
            .collect();
        assert_eq!(scalar_mods.len(), 3);
        assert!(scalar_mods.iter().all(|(_, _, acc)| acc.is_none()));

        // `.surface(0.12, 0.14, 0.2, 0.9)` mounted a `UiModifierColorSwatch` + 4 neutral R/G/B/A scalar channels.
        let swatch = app
            .world_mut()
            .query::<(Entity, &UiModifierColorSwatch)>()
            .single(app.world())
            .expect("surface color swatch")
            .0;
        let ch_count = app
            .world_mut()
            .query::<&UiModifierColorChannelInput>()
            .iter(app.world())
            .count();
        assert_eq!(ch_count, 4);

        // Non-literal `.color(themeR, 1.0, 1.0, 1.0)` stayed a raw text `UiModifierValueInput` with zero data loss!
        let raw_inputs: Vec<String> = app
            .world_mut()
            .query::<(&UiModifierValueInput, &EditableText)>()
            .iter(app.world())
            .map(|(_, ed)| ed.value().to_string())
            .collect();
        assert_eq!(raw_inputs, vec!["themeR, 1.0, 1.0, 1.0"]);

        // 3. Scrub `.padding(16)` scalar modifier across live frames -> commits 1 single Undo step!
        let padding_idx = col_node
            .modifiers
            .iter()
            .position(|m| m.method == "padding")
            .unwrap();
        let padding_scalar = scalar_mods
            .iter()
            .find(|(_, idx, _)| *idx == padding_idx)
            .unwrap()
            .0;
        for (val, committed) in [(20.0, false), (24.0, false), (24.0, true)] {
            app.world_mut().trigger(ScalarValueChange {
                entity: padding_scalar,
                value: val,
                formatted: format!("{}", val as i32),
                committed,
            });
            app.world_mut().flush();
        }
        assert!(
            app.world().resource::<EditorProject>().documents["ui/test_card.hks"]
                .source
                .contains(".padding(24)")
        );
        assert_eq!(
            app.world().resource::<EditorProject>().documents["ui/test_card.hks"]
                .undo_stack
                .len(),
            1,
            "multi-frame scalar modifier scrub must coalesce into 1 undo step"
        );

        // 4. Click `.surface(...)` swatch -> open ColorPanelPopover -> scrub + commit -> Escape dismiss!
        app.world_mut().trigger(Activate { entity: swatch });
        app.world_mut().flush();
        assert_eq!(app.world().resource::<OverlayStack>().entries.len(), 1);
        let popover = *app
            .world_mut()
            .query::<&ColorPanelPopover>()
            .single(app.world())
            .expect("UI modifier ColorPanelPopover");

        app.world_mut().trigger(ColorPanelChange {
            entity: popover.color_panel,
            rgba: [0.2, 0.35, 0.65, 0.92],
            committed: false,
        });
        app.world_mut().flush();
        app.world_mut().trigger(ColorPanelChange {
            entity: popover.color_panel,
            rgba: [0.2, 0.4, 0.8, 0.95],
            committed: true,
        });
        app.world_mut().flush();

        let updated_src = app.world().resource::<EditorProject>().documents["ui/test_card.hks"]
            .source
            .clone();
        assert!(
            updated_src.contains(".surface(0.2, 0.4, 0.8, 0.95)"),
            "expected updated .surface modifier in:\n{updated_src}"
        );
        assert!(
            updated_src.contains(".color(themeR, 1.0, 1.0, 1.0)"),
            "non-literal sibling modifier expression must be preserved verbatim"
        );
        assert!(hiraku_script::parse_program(&updated_src).is_ok());
        assert_eq!(
            app.world().resource::<EditorProject>().documents["ui/test_card.hks"]
                .undo_stack
                .len(),
            2,
            "padding scrub + color popover scrub should produce exactly 2 undo steps total"
        );

        // Escape dismisses the ColorPanelPopover via OverlayStack.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.reset_all();
            keys.press(KeyCode::Escape);
        }
        app.update();
        assert!(app.world().resource::<OverlayStack>().entries.is_empty());
    }

    #[test]
    fn ui_editor_rejects_out_of_bounds_opacity_drafts_and_preserves_80_undo_entries_on_scrub() {
        use crate::model::project::MAX_DOCUMENT_UNDO_ENTRIES;
        use crate::ui::widgets::ValidationState;

        let initial_ui_hks = r#"global fn view(close: Fn() -> Unit) -> UiNode {
    canvas {
        column {
            text("Title")
        }.padding(16).opacity(0.85).surface(0.1, 0.2, 0.3, 1.0)
    }
}
"#;

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            EditorWidgetsPlugin,
        ))
        .init_asset::<Font>()
        .init_resource::<ButtonInput<KeyCode>>();

        let mut project = EditorProject::load_embedded_demo();
        let mut doc =
            ScriptDocument::from_source("ui/test_bounds.hks".into(), initial_ui_hks.into(), false);
        for i in 0..MAX_DOCUMENT_UNDO_ENTRIES {
            doc.undo_stack.push(format!("// undo_entry_{i}\n{initial_ui_hks}"));
        }
        project.documents.insert("ui/test_bounds.hks".into(), doc);

        let mut ui_state = UiEditorState::default();
        ui_state.active_doc = Some("ui/test_bounds.hks".into());
        ui_state.model = parse_ui_document(initial_ui_hks, (1920, 1080));
        let col_node = ui_state
            .model
            .nodes
            .iter()
            .find(|n| n.callee_name == "column")
            .unwrap()
            .clone();
        ui_state.selected_widget = Some(col_node.id);

        app.insert_resource(project);
        app.insert_resource(ui_state);

        let insp_root = app.world_mut().spawn(Node::default()).id();
        {
            let mut commands = app.world_mut().commands();
            let st = UiEditorState {
                active_doc: Some("ui/test_bounds.hks".into()),
                selected_widget: Some(col_node.id),
                ..default()
            };
            spawn_modifiers_section(&mut commands, insp_root, &st, &col_node);
        }
        app.update();

        let opacity_idx = col_node
            .modifiers
            .iter()
            .position(|m| m.method == "opacity")
            .unwrap();
        let opacity_scalar = app
            .world_mut()
            .query::<(Entity, &UiModifierScalarInput)>()
            .iter(app.world())
            .find(|(_, m)| m.0 == opacity_idx)
            .unwrap()
            .0;

        // 1. §7.2: Out-of-bounds `opacity` draft ("2" > max 1.0, or "-0.5" < min 0.0) MUST NEVER
        //    enter `.hks` source!
        for bad in ["2", "1.5", "-0.5"] {
            app.world_mut().trigger(ScalarDraftChanged {
                entity: opacity_scalar,
                text: bad.to_string(),
                validation: ValidationState::Error("Out of range".into()),
            });
            app.world_mut().flush();
            app.world_mut()
                .resource_scope(|world, mut proj: Mut<EditorProject>| {
                    world.resource_scope(|_world, mut st: Mut<UiEditorState>| {
                        apply_ui_scalar_modifier_text(
                            opacity_idx,
                            bad,
                            false,
                            &mut proj,
                            &mut st,
                            &mut UiModifierEditState::default(),
                        );
                    });
                });
        }
        assert!(
            app.world().resource::<EditorProject>().documents["ui/test_bounds.hks"]
                .source
                .contains(".opacity(0.85)"),
            "out-of-bounds opacity drafts must never overwrite .opacity(0.85) in .hks source"
        );
        assert!(
            !app.world().resource::<EditorProject>().documents["ui/test_bounds.hks"]
                .source
                .contains(".opacity(2)")
        );

        // 2. §7.3: 30-step scrub on `.opacity(...)` at 80 undo capacity preserves 79 old + 1 pre-scrub base!
        for step in 1..=30 {
            let v = (step as f64) * 0.02;
            let formatted = format!("{v:.2}");
            app.world_mut().trigger(ScalarValueChange {
                entity: opacity_scalar,
                value: v,
                formatted,
                committed: false,
            });
            app.world_mut().flush();
            let stack =
                &app.world().resource::<EditorProject>().documents["ui/test_bounds.hks"].undo_stack;
            assert_eq!(stack.len(), 80);
            assert!(stack[0].starts_with("// undo_entry_0\n"));
        }
        app.world_mut().trigger(ScalarValueChange {
            entity: opacity_scalar,
            value: 0.6,
            formatted: "0.6".to_string(),
            committed: true,
        });
        app.world_mut().flush();

        let doc = &app.world().resource::<EditorProject>().documents["ui/test_bounds.hks"];
        assert!(doc.source.contains(".opacity(0.6)"));
        assert_eq!(doc.undo_stack.len(), 80);
        assert!(doc.undo_stack[0].starts_with("// undo_entry_1\n"));
        assert!(doc.undo_stack[78].starts_with("// undo_entry_79\n"));
        assert_eq!(doc.undo_stack[79], initial_ui_hks);
    }
}
