use super::components::{ComposerInput, ComposerInputKind, ComposerTabVisual};
use super::state::{CharComposerTab, CharRightMode, CharacterComposerState};
use crate::model::EditorProject;
use crate::model::character_doc::{ActorKind, CharacterDocument};
use crate::ui::character_preview::CharacterPreviewState;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, TextEditChange};
use bevy::ui_widgets::Activate;
use bevy::window::RequestRedraw;
use hiraku_engine::toon::GltfShadingConfig;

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
        ComposerInputKind::SlotName => composer.new_slot_name = next,
        ComposerInputKind::PartId => composer.part_id = next,
        ComposerInputKind::PartTexture => {
            if composer.part_texture != next {
                composer.part_texture = next;
                composer.ui_dirty = true;
            }
        }
        ComposerInputKind::PartOffsetX => composer.part_offset_x = next,
        ComposerInputKind::PartOffsetY => composer.part_offset_y = next,
        ComposerInputKind::PartLayer => composer.part_layer = next,
        ComposerInputKind::PartColorR => composer.part_color_r = next,
        ComposerInputKind::PartColorG => composer.part_color_g = next,
        ComposerInputKind::PartColorB => composer.part_color_b = next,
        ComposerInputKind::PartColorA => composer.part_color_a = next,
        ComposerInputKind::PartRectX => composer.part_rect_x = next,
        ComposerInputKind::PartRectY => composer.part_rect_y = next,
        ComposerInputKind::PartRectW => composer.part_rect_w = next,
        ComposerInputKind::PartRectH => composer.part_rect_h = next,
        ComposerInputKind::PartMaskRef => composer.part_mask_ref = next,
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
        ComposerInputKind::DefaultFadeMs => composer.default_fade_input = next,
        ComposerInputKind::MotionId => composer.motion_id = next,
        ComposerInputKind::MotionClip => composer.motion_clip = next,
        ComposerInputKind::MotionSpeed => composer.motion_speed = next,
        ComposerInputKind::TransFrom => composer.trans_from = next,
        ComposerInputKind::TransTo => composer.trans_to = next,
        ComposerInputKind::TransClip => composer.trans_clip = next,
        ComposerInputKind::TransEntryFade => composer.trans_entry_fade = next,
        ComposerInputKind::TransExitFade => composer.trans_exit_fade = next,
        ComposerInputKind::VideoPoseName => composer.video_pose_name = next,
        ComposerInputKind::VideoPoseClip => composer.video_pose_clip = next,
        ComposerInputKind::VideoPoseMotion => composer.video_pose_motion = next,
        ComposerInputKind::GltfModelPath => composer.gltf_model_input = next,
        ComposerInputKind::GltfCamDist => composer.gltf_cam_dist = next,
        ComposerInputKind::GltfCamFov => composer.gltf_cam_fov = next,
        ComposerInputKind::GltfCamLookX => composer.gltf_cam_look_x = next,
        ComposerInputKind::GltfCamLookY => composer.gltf_cam_look_y = next,
        ComposerInputKind::GltfCamLookZ => composer.gltf_cam_look_z = next,
        ComposerInputKind::GltfCamOffX => composer.gltf_cam_off_x = next,
        ComposerInputKind::GltfCamOffY => composer.gltf_cam_off_y = next,
        ComposerInputKind::GltfCamResW => composer.gltf_cam_res_w = next,
        ComposerInputKind::GltfCamResH => composer.gltf_cam_res_h = next,
        ComposerInputKind::GltfCamLight => composer.gltf_cam_light = next,
        ComposerInputKind::GltfToonOutline => {
            composer.gltf_toon_outline = next;
            if let Ok(v) = composer.gltf_toon_outline.trim().parse::<f32>()
                && v.is_finite()
            {
                let clamped = v.clamp(0.0, 10.0);
                composer.gltf_last_toon_config.outline_width = clamped;
                if let Some(doc) = composer.doc.as_mut()
                    && let GltfShadingConfig::Toon(cfg) = &mut doc.gltf.shading
                {
                    cfg.outline_width = clamped;
                }
            }
        }
        ComposerInputKind::GltfToonSoftness => {
            composer.gltf_toon_softness = next;
            if let Ok(v) = composer.gltf_toon_softness.trim().parse::<f32>()
                && v.is_finite()
            {
                let clamped = v.clamp(0.001, 1.0);
                composer.gltf_last_toon_config.softness = clamped;
                if let Some(doc) = composer.doc.as_mut()
                    && let GltfShadingConfig::Toon(cfg) = &mut doc.gltf.shading
                {
                    cfg.softness = clamped;
                }
            }
        }
        ComposerInputKind::GltfPoseName => composer.gltf_new_pose_name = next,
        ComposerInputKind::GltfMorphSearch => {
            if composer.gltf_morph_search != next {
                composer.gltf_morph_search = next;
                composer.ui_dirty = true;
            }
        }
    }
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
        let changed = composer
            .doc
            .as_mut()
            .is_some_and(|doc| {
                if doc.kind == target_kind {
                    false
                } else {
                    doc.kind = target_kind;
                    true
                }
            });
        if changed {
            if target_kind == ActorKind::Video && composer.composer_tab == CharComposerTab::Parts {
                composer.composer_tab = CharComposerTab::Motions;
            }
            composer.sync_mode_forms_from_doc(&project);
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Switched actor mode to {}", target_kind.label()),
            );
        }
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
        format!(
            "character_{}",
            project.assets.engine_catalog.characters.len() + 1
        )
    } else {
        raw.to_string()
    };
    let kind = composer.new_char_kind;
    let doc = CharacterDocument::new_with_kind(name.clone(), kind);
    match doc.save_to_project(&project.root, None) {
        Ok(rel) => {
            composer.new_char_open = false;
            composer.new_char_name.clear();
            composer.loaded_char_id = Some(name.clone());
            composer.loaded_char_rel = Some(rel.clone());
            composer.doc = Some(doc);
            composer.right_mode = CharRightMode::Composer;
            composer.composer_tab = match kind {
                ActorKind::Video => CharComposerTab::Motions,
                ActorKind::Layered2d | ActorKind::Gltf => CharComposerTab::Parts,
            };
            composer.reset_part_form("body".to_string());
            composer.selected_expr = None;
            composer.expr_rename_input.clear();
            composer.pending_seed_expr_rename = true;
            composer.sync_mode_forms_from_doc(&project);
            composer.ui_dirty = true;

            project.refresh_single_character(&rel);
            preview.selected_character = Some(name.clone());
            preview.selected_poses.clear();
            preview.selected_motion = None;
            preview.reload_catalog_keep_images();
            project.log_info(format!(
                "Created {} character `{name}` ({rel})",
                kind.label()
            ));
            redraw.write(RequestRedraw);
        }
        Err(err) => {
            project.log_error(format!("Failed to create character: {err}"));
        }
    }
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
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}
