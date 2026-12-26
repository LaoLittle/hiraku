use super::components::{
    ApplyGltfCamPresetAction, ComposerColorRole, ComposerConditionalSection,
    ComposerDynamicContainer, ComposerDynamicLabel, ComposerInputKind, ComposerScalarRole,
    ComposerScalarSlot, ComposerTabVisual, DeleteGltfPoseAction, DeleteVideoPoseAction,
    PickGltfModelAction, PickVideoPoseClipAction, SelectGltfPoseAction, SetGltfMorphWeightAction,
    ToggleExprBasisAction, ToggleExprDefaultAction, ToggleGltfNodeVisibilityAction,
};
use super::expressions::{on_toggle_expr_basis_press, on_toggle_expr_default_press};
use super::scene::{color_slot_scene, compact_input_scene, mini_label, scalar_slot_scene};
use super::state::{CharacterComposerState, ComposerDialogAction, MAX_VISIBLE_COMPOSER_CHIPS};
use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::EditorProject;
use crate::model::asset_import::{list_project_gltf_models, list_project_video_clips};
use crate::model::character_doc::CharacterDocument;
use crate::theme::colors;
use crate::ui::character_preview::CharacterPreviewState;
use crate::ui::file_dialog::{
    FileDialogFilter, FileDialogMode, FileDialogPurpose, OpenFileDialogRequest,
};
use bevy::feathers::constants::fonts;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::ui_widgets::Activate;
use bevy::window::{RequestRedraw, SystemCursorIcon};
use hiraku_petals::{PetalsButton, PetalsButtonVariant, PetalsToolButton, petals_caption};

pub(super) fn gltf_model_pane_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            row_gap: px(10),
        }
        ComposerConditionalSection::GltfModelPane
        Children [
            // 3D glTF Model file card
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(8)),
                row_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Text("3D GLTF MODEL (.GLB / .GLTF)")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Import .glb") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    Tooltip("Import a .glb or .gltf model (with external sidecars) into models/")
                    on(on_import_gltf_model_clicked)
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{compact_input_scene(ComposerInputKind::GltfModelPath, None)}
                    --
                    @PetalsButton {
                        @caption: bsn! { @petals_caption("Apply") },
                        @variant: PetalsButtonVariant::Primary,
                    }
                    on(on_apply_gltf_model_clicked)
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(3),
                    row_gap: px(3),
                }
                ComposerDynamicContainer::GltfModelQuickList
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(6),
                }
                Children [
                    Text("No glTF model inspected yet.")
                    ComposerDynamicLabel::GltfInspectStatus
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("Re-Inspect") },
                        @variant: PetalsButtonVariant::Plain,
                    }
                    Tooltip("Re-scan the .glb/.gltf file for morph targets, animation clips, and mesh nodes")
                    on(on_reinspect_gltf_clicked)
                ]
            ]
            --
            // 3D Camera Framing card (Live 60Hz PetalsScalarInput controls)
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(8)),
                row_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text("3D CAMERA FRAMING")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    column_gap: px(4),
                }
                Children [
                    @{gltf_cam_preset_btn("Full Body", 2.35, 35.0, 0.70)}
                    --
                    @{gltf_cam_preset_btn("Bust / Waist", 1.50, 30.0, 0.98)}
                    --
                    @{gltf_cam_preset_btn("Close-Up", 1.05, 28.0, 1.12)}
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{mini_label("Dist")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamDist, None)}
                    --
                    @{mini_label("FOV")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamFov, None)}
                    --
                    @{mini_label("Light")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamLight, Some(58.0))}
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{mini_label("Look")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamLookAxis(0), None)}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamLookAxis(1), None)}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamLookAxis(2), None)}
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{mini_label("Off")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamOffAxis(0), None)}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamOffAxis(1), None)}
                    --
                    @{mini_label("Res")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamResAxis(0), Some(66.0))}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfCamResAxis(1), Some(66.0))}
                ]
            ]
            --
            // 3D Shading card (PBR / Toon toggle + PetalsScalarInput & PetalsColorSwatch Toon controls)
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(8)),
                row_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text("3D SHADING")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    column_gap: px(4),
                }
                Children [
                    @{gltf_shading_mode_btn("PBR", false)}
                    --
                    @{gltf_shading_mode_btn("Toon / Cel", true)}
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                    row_gap: px(4),
                }
                ComposerConditionalSection::GltfToonParamsRow
                Children [
                    @{mini_label("Outline")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfToonOutline, Some(68.0))}
                    --
                    @{mini_label("Soft")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::GltfToonSoftness, Some(64.0))}
                    --
                    @{mini_label("Shade")}
                    --
                    @{color_slot_scene(ComposerColorRole::GltfToonShadeColor)}
                    --
                    @{mini_label("Line")}
                    --
                    @{color_slot_scene(ComposerColorRole::GltfToonOutlineColor)}
                ]
            ]
        ]
    }
}

fn gltf_shading_mode_btn(label: &'static str, is_toon: bool) -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            height: px(22),
            display: Display::Flex,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        ComposerTabVisual::GltfShadingMode(is_toon)
        BackgroundColor({Color::NONE})
        BorderColor::all(colors::PANEL_BORDER)
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_select_gltf_shading_mode_press)
        Children [
            Text(label)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(9.5),
            }
            TextColor({colors::TEXT_PRIMARY})
            Pickable::IGNORE
        ]
    }
}

fn gltf_cam_preset_btn(label: &'static str, distance: f32, fov_deg: f32, look_y: f32) -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            height: px(22),
            display: Display::Flex,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        ApplyGltfCamPresetAction { distance, fov_deg, look_y }
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_apply_gltf_cam_preset_press)
        Children [
            Text(label)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(9.5),
            }
            TextColor({colors::TEXT_PRIMARY})
            Pickable::IGNORE
        ]
    }
}

pub(super) fn gltf_poses_pane_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            row_gap: px(8),
        }
        ComposerConditionalSection::GltfPosesPane
        Children [
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
            Children [
                @{compact_input_scene(ComposerInputKind::GltfPoseName, None)}
                --
                @PetalsButton {
                    @caption: bsn! { @petals_caption("+ 3D Pose") },
                    @variant: PetalsButtonVariant::Primary,
                }
                on(on_add_gltf_pose_clicked)
            ]
            --
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(4),
            }
            ComposerDynamicContainer::GltfPosesList
            --
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(5),
            }
            Children [
                @{icons::icon(Icon::Search, 11.5, colors::TEXT_MUTED)}
                --
                @{compact_input_scene(ComposerInputKind::GltfMorphSearch, None)}
            ]
            --
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
            }
            ComposerDynamicContainer::GltfPoseDetailBody
        ]
    }
}

pub(super) fn video_poses_pane_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            row_gap: px(8),
        }
        ComposerConditionalSection::VideoPosesPane
        Children [
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(8)),
                row_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text("ADD / EDIT VIDEO POSE VARIANT")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Children [
                    @{mini_label("Pose")}
                    --
                    @{compact_input_scene(ComposerInputKind::VideoPoseName, None)}
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Children [
                    @{mini_label("Clip")}
                    --
                    @{compact_input_scene(ComposerInputKind::VideoPoseClip, None)}
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(3),
                    row_gap: px(3),
                }
                ComposerDynamicContainer::VideoPoseClipQuickList
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Children [
                    @{mini_label("Motion")}
                    --
                    @{compact_input_scene(ComposerInputKind::VideoPoseMotion, None)}
                    --
                    @PetalsButton {
                        @caption: bsn! { @petals_caption("Save Pose") },
                        @variant: PetalsButtonVariant::Primary,
                    }
                    on(on_save_video_pose_clicked)
                ]
            ]
            --
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
            }
            ComposerDynamicContainer::VideoPosesList
        ]
    }
}

// ---------------------------------------------------------------------------
// Multi-Mode Actor Observers (3D glTF & Video Poses via Lossless Session Ops)
// ---------------------------------------------------------------------------

fn on_import_gltf_model_clicked(
    _: On<Activate>,
    mut composer: ResMut<CharacterComposerState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    composer.pending_dialog = Some(ComposerDialogAction::ImportGltfModel);
    file_dialog.write(OpenFileDialogRequest {
        title: "Import 3D glTF Model (.glb / .gltf)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "3D glTF Model (.glb, .gltf)",
            &["glb", "gltf"],
        )],
        purpose: FileDialogPurpose::CharacterPreviewImport,
    });
}

fn on_apply_gltf_model_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let model = composer.gltf_model_input.trim().to_string();
    if let Err(err) = composer.commit_gltf_model_path(&mut project, Some(&mut preview), &model) {
        project.log_warn(err.to_string());
    } else {
        composer.inspect_active_gltf_model(&project, true);
    }
}

fn on_pick_gltf_model_press(
    mut press: On<PointerPress>,
    q: Query<&PickGltfModelAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let model = act.0.clone();
        composer.gltf_model_input = model.clone();
        composer.pending_seed_gltf_model = true;
        if let Err(err) = composer.commit_gltf_model_path(&mut project, Some(&mut preview), &model)
        {
            project.log_warn(err.to_string());
        } else {
            composer.inspect_active_gltf_model(&project, true);
        }
        press.propagate(false);
    }
}

fn on_reinspect_gltf_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    composer.inspect_active_gltf_model(&project, true);
    composer.ui_dirty = true;
    redraw.write(RequestRedraw);
}

fn on_apply_gltf_cam_preset_press(
    mut press: On<PointerPress>,
    q: Query<&ApplyGltfCamPresetAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(preset) = q.get(press.event_target()) {
        let preset = *preset;
        if let Err(err) = composer.commit_gltf_camera_preset(
            &mut project,
            Some(&mut preview),
            preset.distance,
            preset.fov_deg,
            preset.look_y,
        ) {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}

fn on_select_gltf_shading_mode_press(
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
    let Ok(ComposerTabVisual::GltfShadingMode(want_toon)) = q_tabs.get(press.event_target()) else {
        return;
    };
    if let Err(err) = composer.commit_gltf_shading_mode(&mut project, Some(&mut preview), *want_toon)
    {
        project.log_warn(err);
    }
    press.propagate(false);
    redraw.write(RequestRedraw);
}

fn on_add_gltf_pose_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let name = composer.gltf_new_pose_name.trim().to_string();
    if name.is_empty() {
        return;
    }
    match composer.commit_add_gltf_pose(&mut project, Some(&mut preview), &name) {
        Ok(_) => {
            composer.gltf_selected_pose = Some(name.clone());
            composer.gltf_new_pose_name.clear();
            composer.pending_seed_gltf_pose = true;
            preview.selected_poses = vec![name];
            preview.mark_render_dirty();
        }
        Err(err) => {
            project.log_warn(err);
        }
    }
}

fn on_select_gltf_pose_press(
    mut press: On<PointerPress>,
    q: Query<&SelectGltfPoseAction>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.gltf_selected_pose = Some(act.0.clone());
        composer.ui_dirty = true;
        composer.controls_dirty = true;
        preview.selected_poses = vec![act.0.clone()];
        preview.mark_render_dirty();
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_delete_gltf_pose_press(
    mut press: On<PointerPress>,
    q: Query<&DeleteGltfPoseAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let name = act.0.clone();
        preview.selected_poses.retain(|p| p != &name);
        if let Ok(true) = composer.commit_delete_gltf_pose(&mut project, Some(&mut preview), &name)
            && composer.gltf_selected_pose.as_deref() == Some(name.as_str())
        {
            composer.gltf_selected_pose = composer
                .doc
                .as_ref()
                .and_then(|d| d.gltf.poses.keys().next().cloned());
        }
        press.propagate(false);
    }
}

fn on_set_gltf_morph_weight_press(
    mut press: On<PointerPress>,
    q: Query<&SetGltfMorphWeightAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let pose = act.pose.clone();
        let morph = act.morph.clone();
        let weight = f64::from(act.weight);
        preview.selected_poses = vec![pose.clone()];
        let _ = composer.edit_gltf_morph_weight(
            &mut project,
            Some(&mut preview),
            &pose,
            &morph,
            weight,
            true,
        );
        press.propagate(false);
    }
}

fn on_toggle_gltf_node_visibility_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleGltfNodeVisibilityAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let pose = act.pose.clone();
        let node = act.node.clone();
        let hide = act.hide;
        preview.selected_poses = vec![pose.clone()];
        if let Err(err) = composer.commit_toggle_gltf_node_visibility(
            &mut project,
            Some(&mut preview),
            &pose,
            &node,
            hide,
        ) {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}

fn on_pick_video_pose_clip_press(
    mut press: On<PointerPress>,
    q: Query<&PickVideoPoseClipAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.video_pose_clip = act.0.clone();
        if composer.video_pose_name.trim().is_empty() {
            let stem = std::path::Path::new(&act.0)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("default")
                .to_string();
            composer.video_pose_name = stem;
        }
        composer.pending_seed_video_pose = true;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_save_video_pose_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if let Err(err) = composer.commit_upsert_video_pose_from_form(&mut project, Some(&mut preview))
    {
        project.log_warn(err);
    }
}

fn on_delete_video_pose_press(
    mut press: On<PointerPress>,
    q: Query<&DeleteVideoPoseAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let name = act.0.clone();
        preview.selected_poses.retain(|p| p != &name);
        if let Err(err) = composer.commit_delete_video_pose(&mut project, Some(&mut preview), &name)
        {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}

pub(super) fn rebuild_gltf_composer_ui(
    commands: &mut Commands,
    project: &EditorProject,
    composer: &CharacterComposerState,
    doc: &CharacterDocument,
    model_quick_ent: Option<Entity>,
    poses_list_ent: Option<Entity>,
    pose_detail_ent: Option<Entity>,
) {
    if let Some(ent) = model_quick_ent {
        for model_rel in list_project_gltf_models(&project.root).into_iter().take(12) {
            let active = doc.gltf.model == model_rel;
            let label = model_rel.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    PickGltfModelAction({model_rel})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_gltf_model_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(ent).add_child(chip);
        }
    }

    if let Some(ent) = poses_list_ent {
        for pose_name in doc.gltf.poses.keys().take(MAX_VISIBLE_COMPOSER_CHIPS) {
            let selected = composer.gltf_selected_pose.as_deref() == Some(pose_name.as_str());
            let in_basis = doc.basis.iter().any(|b| b == pose_name);
            let is_default = doc.default_expression.as_deref() == Some(pose_name.as_str());
            let label = match (in_basis, is_default) {
                (true, true) => format!("★◆ {pose_name}"),
                (true, false) => format!("★ {pose_name}"),
                (false, true) => format!("◆ {pose_name}"),
                (false, false) => pose_name.clone(),
            };
            let sel_id = pose_name.clone();
            let del_id = pose_name.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        padding: UiRect::axes(px(7), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    SelectGltfPoseAction({sel_id})
                    BackgroundColor({if selected { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.5) }})
                    BorderColor::all(if selected { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_select_gltf_pose_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({if selected { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                        --
                        Node { padding: UiRect::horizontal(px(2)) }
                        DeleteGltfPoseAction({del_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_delete_gltf_pose_press)
                        Children [
                            @{icons::icon(Icon::X, 10.0, colors::TEXT_MUTED)}
                        ]
                    ]
                })
                .id();
            commands.entity(ent).add_child(chip);
        }
    }

    if let Some(detail_ent) = pose_detail_ent
        && let Some(sel_pose_name) = composer.gltf_selected_pose.as_deref()
        && let Some(pose) = doc.gltf.poses.get(sel_pose_name)
    {
        let in_basis = doc.basis.iter().any(|b| b == sel_pose_name);
        let is_default = doc.default_expression.as_deref() == Some(sel_pose_name);
        let header = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(4),
                    row_gap: px(4),
                    padding: UiRect::axes(px(8), px(6)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Text({format!("3D Pose: {sel_pose_name}")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        column_gap: px(4),
                    }
                    Children [
                        Node {
                            padding: UiRect::axes(px(6), px(2)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        ToggleExprBasisAction({sel_pose_name.to_string()})
                        BackgroundColor({if in_basis { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                        BorderColor::all(if in_basis { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_expr_basis_press)
                        Children [
                            Text({if in_basis { "★ Basis" } else { "Set Basis" }})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            padding: UiRect::axes(px(6), px(2)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        ToggleExprDefaultAction({sel_pose_name.to_string()})
                        BackgroundColor({if is_default { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                        BorderColor::all(if is_default { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_expr_default_press)
                        Children [
                            Text({if is_default { "◆ Default" } else { "Set Default" }})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                    ]
                ]
            })
            .id();
        commands.entity(detail_ent).add_child(header);

        let mut morph_names: Vec<String> = pose.morphs.keys().cloned().collect();
        if let Some(ref sum) = composer.gltf_summary {
            for name in &sum.morph_target_names {
                if !morph_names.iter().any(|m| m == name) {
                    morph_names.push(name.clone());
                }
            }
        }
        let needle = composer.gltf_morph_search.trim().to_ascii_lowercase();
        let filtered_morphs: Vec<String> = morph_names
            .into_iter()
            .filter(|m| needle.is_empty() || m.to_ascii_lowercase().contains(&needle))
            .collect();

        let morph_hdr = commands
            .spawn_scene(bsn! {
                Text({format!("MORPH TARGETS ({} active / {} shown)", pose.morphs.len(), filtered_morphs.len())})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(detail_ent).add_child(morph_hdr);

        if filtered_morphs.is_empty() {
            let note = commands
                .spawn_scene(bsn! {
                    Text("No morph targets discovered. Select a .glb/.gltf model in Model & Cam tab.")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(detail_ent).add_child(note);
        } else {
            let weights: &[(f32, &str)] = &[(0.0, "0"), (0.5, ".5"), (1.0, "1")];
            for morph in filtered_morphs.iter().take(MAX_VISIBLE_COMPOSER_CHIPS) {
                let current_w = pose.morphs.get(morph).copied().unwrap_or(0.0);
                let active_row = current_w > 0.001;
                let row = commands
                    .spawn(Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(4),
                        padding: UiRect::axes(px(6), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        ..default()
                    })
                    .insert((
                        BackgroundColor(if active_row {
                            colors::TAB_ACTIVE_BG.with_alpha(0.35)
                        } else {
                            colors::GRAPH_PORT_BG.with_alpha(0.35)
                        }),
                        BorderColor::all(if active_row {
                            colors::TAB_ACTIVE_BORDER
                        } else {
                            colors::PANEL_BORDER
                        }),
                    ))
                    .id();
                let name_ent = commands
                    .spawn_scene(bsn! {
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            overflow: Overflow::clip(),
                        }
                        Children [
                            Text({morph.clone()})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({if active_row { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            TextLayout { linebreak: LineBreak::NoWrap }
                        ]
                    })
                    .id();
                commands.entity(row).add_child(name_ent);

                let scalar_slot = commands
                    .spawn((
                        Node {
                            width: px(58.0),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            align_items: AlignItems::Center,
                            ..default()
                        },
                        ComposerScalarSlot(ComposerScalarRole::GltfMorphWeight {
                            pose: sel_pose_name.to_string(),
                            morph: morph.clone(),
                        }),
                    ))
                    .id();
                commands.entity(row).add_child(scalar_slot);

                let btns = commands
                    .spawn(Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        column_gap: px(2),
                        flex_shrink: 0.0,
                        ..default()
                    })
                    .id();
                for &(w, lbl) in weights {
                    let is_sel = (current_w - w).abs() < 0.04;
                    let btn = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(4), px(1)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            SetGltfMorphWeightAction {
                                pose: {sel_pose_name.to_string()},
                                morph: {morph.clone()},
                                weight: w,
                            }
                            BackgroundColor({if is_sel { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                            BorderColor::all(if is_sel { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_set_gltf_morph_weight_press)
                            Children [
                                Text(lbl)
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(9.0),
                                }
                                TextColor({if is_sel { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(btns).add_child(btn);
                }
                commands.entity(row).add_child(btns);
                commands.entity(detail_ent).add_child(row);
            }
            if filtered_morphs.len() > MAX_VISIBLE_COMPOSER_CHIPS {
                let extra = filtered_morphs.len() - MAX_VISIBLE_COMPOSER_CHIPS;
                let hint = commands
                    .spawn_scene(bsn! {
                        Text({format!("+{extra} more morphs — search above to narrow")})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                    })
                    .id();
                commands.entity(detail_ent).add_child(hint);
            }
        }

        let mut node_names: Vec<String> = Vec::new();
        for n in pose.hide_nodes.iter().chain(pose.show_nodes.iter()) {
            if !node_names.iter().any(|x| x == n) {
                node_names.push(n.clone());
            }
        }
        if let Some(ref sum) = composer.gltf_summary {
            for n in &sum.mesh_nodes {
                if !node_names.iter().any(|x| x == n) {
                    node_names.push(n.clone());
                }
            }
        }
        if !node_names.is_empty() {
            let node_hdr = commands
                .spawn_scene(bsn! {
                    Text({format!("MESH NODES ({} hidden / {} shown)", pose.hide_nodes.len(), pose.show_nodes.len())})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(detail_ent).add_child(node_hdr);

            let wrap = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(4),
                    row_gap: px(4),
                    ..default()
                })
                .id();
            for node in node_names.into_iter().take(48) {
                let is_hidden = pose.hide_nodes.iter().any(|n| n == &node);
                let is_shown = pose.show_nodes.iter().any(|n| n == &node);
                let (prefix, next_hide) = if is_hidden {
                    ("Hide:", false)
                } else if is_shown {
                    ("Show:", true)
                } else {
                    ("Auto:", true)
                };
                let label = format!("{prefix} {node}");
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(5), px(2)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        ToggleGltfNodeVisibilityAction {
                            pose: {sel_pose_name.to_string()},
                            node: {node},
                            hide: next_hide,
                        }
                        BackgroundColor({if is_hidden { colors::ERROR_RED.with_alpha(0.25) } else if is_shown { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                        BorderColor::all(if is_hidden { colors::ERROR_RED } else if is_shown { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_gltf_node_visibility_press)
                        Children [
                            Text({label})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(wrap).add_child(chip);
            }
            commands.entity(detail_ent).add_child(wrap);
        }
    }
}

pub(super) fn rebuild_video_poses_composer_ui(
    commands: &mut Commands,
    project: &EditorProject,
    composer: &CharacterComposerState,
    doc: &CharacterDocument,
    clip_quick_ent: Option<Entity>,
    poses_list_ent: Option<Entity>,
) {
    if let Some(ent) = clip_quick_ent {
        for clip in list_project_video_clips(&project.root).into_iter().take(12) {
            let active = composer.video_pose_clip == clip;
            let label = clip.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    PickVideoPoseClipAction({clip})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_video_pose_clip_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(ent).add_child(chip);
        }
    }

    if let Some(ent) = poses_list_ent {
        let hdr = commands
            .spawn_scene(bsn! {
                Text({format!("VIDEO POSES ({})", doc.video.poses.len())})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(ent).add_child(hdr);

        for (pose_name, pose) in &doc.video.poses {
            let del_id = pose_name.clone();
            let meta = match (&pose.clip, &pose.motion) {
                (Some(c), Some(m)) => format!("clip: {c} · motion: {m}"),
                (Some(c), None) => format!("clip: {c}"),
                (None, Some(m)) => format!("motion: {m}"),
                (None, None) => "empty pose".to_string(),
            };
            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(7), px(4)),
                        column_gap: px(4),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.45)})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(1),
                            overflow: Overflow::clip(),
                        }
                        Children [
                            Text({pose_name.clone()})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(10.5),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            --
                            Text({meta})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                        ]
                        --
                        Node { padding: UiRect::all(px(2)) }
                        DeleteVideoPoseAction({del_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_delete_video_pose_press)
                        Children [
                            @{icons::icon(Icon::Trash2, 11.0, colors::ERROR_RED.with_alpha(0.85))}
                        ]
                    ]
                })
                .id();
            commands.entity(ent).add_child(row);
        }
    }
}
