use super::components::{ComposerInput, ComposerInputKind, ComposerTabVisual};
use super::state::CharacterComposerState;
use crate::model::EditorProject;
use crate::ui::character_preview::CharacterPreviewState;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, TextEditChange};
use bevy::ui_widgets::Activate;
use bevy::window::RequestRedraw;

// ---------------------------------------------------------------------------
// Observers
// ---------------------------------------------------------------------------

pub(super) fn on_composer_input_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_inputs: Query<(&ComposerInput, &EditableText)>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((input, editable)) = q_inputs.get(change.event_target()) else {
        return;
    };
    let kind = input.0;
    let next = editable.value().to_string();
    match kind {
        ComposerInputKind::NewCharName => composer.new_char_name = next,
        ComposerInputKind::CharName => composer.char_name_input = next,
        ComposerInputKind::SlotName => composer.new_slot_name = next,
        ComposerInputKind::PartId => composer.part_id = next,
        ComposerInputKind::PartTexture => {
            if composer.part_texture != next {
                composer.part_texture = next;
                composer.ui_dirty = true;
            }
        }
        ComposerInputKind::PartsSearch => {
            if composer.parts_search != next {
                composer.parts_search = next;
                composer.ui_dirty = true;
            }
        }
        ComposerInputKind::ExprName => composer.new_expr_name = next,
        ComposerInputKind::ExprRename => composer.expr_rename_input = next,
        ComposerInputKind::ExprsSearch => {
            if composer.exprs_search != next {
                composer.exprs_search = next;
                composer.ui_dirty = true;
            }
        }
        ComposerInputKind::ExprMembersSearch => {
            if composer.expr_members_search != next {
                composer.expr_members_search = next;
                composer.ui_dirty = true;
            }
        }
        ComposerInputKind::MotionId => composer.motion_id = next,
        ComposerInputKind::MotionClip => composer.motion_clip = next,
        ComposerInputKind::TransFrom => composer.trans_from = next,
        ComposerInputKind::TransTo => composer.trans_to = next,
        ComposerInputKind::TransClip => composer.trans_clip = next,
        ComposerInputKind::VideoPoseName => composer.video_pose_name = next,
        ComposerInputKind::VideoPoseClip => composer.video_pose_clip = next,
        ComposerInputKind::VideoPoseMotion => composer.video_pose_motion = next,
        ComposerInputKind::GltfModelPath => composer.gltf_model_input = next,
        ComposerInputKind::GltfPoseName => composer.gltf_new_pose_name = next,
        ComposerInputKind::GltfMorphSearch => {
            if composer.gltf_morph_search != next {
                composer.gltf_morph_search = next;
                composer.ui_dirty = true;
            }
        }
    }
}

pub(super) fn on_apply_char_name_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let target = composer.char_name_input.trim().to_string();
    if target.is_empty() {
        project.log_warn("Enter a non-empty Character ID");
        return;
    }
    if let Err(err) = composer.edit_character_name(&mut project, Some(&mut preview), &target) {
        project.log_warn(format!("Character rename failed: {err}"));
    }
    redraw.write(RequestRedraw);
}

pub(super) fn on_save_char_file_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    match composer.save_character_to_disk(&mut project) {
        Ok(true) => {}
        Ok(false) => {
            project.log_info("Character file already matches disk");
        }
        Err(err) => {
            project.log_error(format!("Character save failed: {err}"));
        }
    }
    redraw.write(RequestRedraw);
}

pub(super) fn on_new_char_kind_press(
    mut press: On<PointerPress>,
    q_tabs: Query<&ComposerTabVisual>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(ComposerTabVisual::NewCharKind(kind)) = q_tabs.get(press.event_target()) {
        composer.new_char_kind = *kind;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_actor_mode_press(
    mut press: On<PointerPress>,
    q_tabs: Query<&ComposerTabVisual>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(ComposerTabVisual::ActorMode(kind)) = q_tabs.get(press.event_target()) {
        let target_kind = *kind;
        let _ = composer.edit_character_kind(&mut project, Some(&mut preview), target_kind);
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_toggle_new_char_clicked(
    _: On<Activate>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    composer.new_char_open = !composer.new_char_open;
    if composer.new_char_open {
        composer.new_char_name.clear();
        composer.pending_seed_new_char = true;
    }
    composer.ui_dirty = true;
    redraw.write(RequestRedraw);
}

pub(super) fn on_create_char_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let raw = composer.new_char_name.trim();
    let name = if raw.is_empty() {
        let mut idx = project.assets.engine_catalog.characters.len() + 1;
        loop {
            let candidate = format!("character_{idx}");
            if crate::model::character_doc::CharacterDocument::check_create_character_collision(
                &project, &candidate,
            )
            .is_ok()
            {
                break candidate;
            }
            idx += 1;
        }
    } else {
        raw.to_string()
    };
    let kind = composer.new_char_kind;
    if let Err(err) = composer.scaffold_new_character(&mut project, Some(&mut preview), name, kind)
    {
        project.log_error(format!("Failed to create character: {err}"));
    }
    redraw.write(RequestRedraw);
}

pub(super) fn on_right_mode_press(
    mut press: On<PointerPress>,
    q_tabs: Query<&ComposerTabVisual>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(ComposerTabVisual::RightMode(mode)) = q_tabs.get(press.event_target()) {
        composer.right_mode = *mode;
        composer.ui_dirty = true;
        composer.controls_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_composer_tab_press(
    mut press: On<PointerPress>,
    q_tabs: Query<&ComposerTabVisual>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(ComposerTabVisual::ComposerTab(tab)) = q_tabs.get(press.event_target()) {
        composer.composer_tab = *tab;
        composer.ui_dirty = true;
        composer.controls_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}
