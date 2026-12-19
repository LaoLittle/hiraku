use super::components::{
    CharComposerScrollArea, CharComposerScrollContent, ComposerConditionalSection,
    ComposerDynamicContainer, ComposerDynamicLabel, ComposerInput, ComposerInputKind,
    ComposerTabVisual, DeleteExprAction, DeletePartAction, DuplicatePartAction,
    FilterExprPartsSlotAction, FilterPartsSlotAction, PickPartSlotAction, PickPartTexAction,
    RemoveSlotAction, SelectExprAction, SelectPartForEditAction, SetExprClearSlotAction,
    ToggleExprBasisAction, ToggleExprDefaultAction, ToggleExprNestedAction, ToggleExprPartAction,
};
use super::expressions::{
    on_delete_expr_press, on_select_expr_press, on_set_expr_clear_slot_press,
    on_toggle_expr_basis_press, on_toggle_expr_default_press, on_toggle_expr_nested_press,
    on_toggle_expr_part_press,
};
use super::gltf_video::{rebuild_gltf_composer_ui, rebuild_video_poses_composer_ui};
use super::motions::rebuild_motions_composer_ui;
use super::parts::{
    on_delete_part_press, on_duplicate_part_press, on_filter_expr_parts_slot_press,
    on_filter_parts_slot_press, on_pick_part_slot_press, on_pick_part_tex_press,
    on_remove_slot_press, on_select_part_for_edit_press,
};
use super::state::{
    CharComposerTab, CharRightMode, CharacterComposerState, MAX_QUICK_TEXTURE_CHIPS,
    MAX_VISIBLE_COMPOSER_CHIPS, PartMaskEditorMode, PartSourceMode,
};
use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::EditorProject;
use crate::model::character_doc::{
    ActorKind, CharacterPartDoc, PartBlendMode, PartMaskKind,
};
use crate::theme::colors;
use crate::ui::character_preview::{CharLayersScrollArea, CharacterPreviewState};
use crate::ui::multi_window::{DetachablePanel, MultiWindowManager};
use bevy::ecs::system::SystemParam;
use bevy::feathers::constants::fonts;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::picking::cursor::EntityCursor;
use bevy::picking::hover::HoverMap;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate, TextEdit};
use bevy::window::{RequestRedraw, SystemCursorIcon};

// ---------------------------------------------------------------------------
// Systems
// ---------------------------------------------------------------------------

pub(super) fn handle_composer_scroll(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    composer: Res<CharacterComposerState>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    mut wheel: MessageReader<MouseWheel>,
    mut q_scroll: Query<(Entity, &ComputedNode, &mut ScrollPosition), With<CharComposerScrollArea>>,
    q_body: Query<&ComputedNode, (With<CharComposerScrollContent>, Without<CharComposerScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let visible = *workspace_tab == WorkbenchWorkspaceTab::Characters
        || multi_window.is_detached(DetachablePanel::Characters);
    if !visible || composer.right_mode != CharRightMode::Composer {
        return;
    }
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }
    let Ok((scroll_ent, scroll_comp, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|map| {
        map.keys()
            .any(|&e| e == scroll_ent || parents.iter_ancestors(e).any(|a| a == scroll_ent))
    });
    if hovered {
        let vp_h = (scroll_comp.size().y * scroll_comp.inverse_scale_factor() - 16.0).max(1.0);
        let content_h = q_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - vp_h).max(0.0);
        let next = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next;
            redraw.write(RequestRedraw);
        }
    }
}

pub(super) fn sync_character_composer_doc(
    project: Res<EditorProject>,
    preview: Res<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if composer.last_project_rev != project.revision {
        composer.last_project_rev = project.revision;
        composer.ui_dirty = true;
    }
    if preview.selected_character != composer.loaded_char_id {
        if let Some(ref cid) = preview.selected_character {
            composer.load_for_character(&project, cid);
        } else {
            composer.loaded_char_id = None;
            composer.loaded_char_rel = None;
            composer.doc = None;
            composer.editing_part_id = None;
            composer.selected_expr = None;
            composer.expr_rename_input.clear();
            composer.pending_seed_expr_rename = true;
            composer.ui_dirty = true;
        }
    }
}

pub(super) fn seed_composer_inputs(
    mut composer: ResMut<CharacterComposerState>,
    mut q_inputs: Query<(&ComposerInput, &mut EditableText)>,
) {
    let any_pending = composer.pending_seed_new_char
        || composer.pending_seed_slot
        || composer.pending_seed_part
        || composer.pending_seed_expr
        || composer.pending_seed_expr_rename
        || composer.pending_seed_fade
        || composer.pending_seed_motion
        || composer.pending_seed_transition
        || composer.pending_seed_video_pose
        || composer.pending_seed_gltf_model
        || composer.pending_seed_gltf_cam
        || composer.pending_seed_gltf_shading
        || composer.pending_seed_gltf_pose;
    if !any_pending {
        return;
    }

    let seed = |ed: &mut EditableText, val: &str| {
        ed.queue_edit(TextEdit::SelectAll);
        ed.queue_edit(TextEdit::Insert(val.to_string().into()));
    };

    for (input, mut ed) in &mut q_inputs {
        match input.0 {
            ComposerInputKind::NewCharName if composer.pending_seed_new_char => {
                seed(&mut ed, &composer.new_char_name);
            }
            ComposerInputKind::SlotName if composer.pending_seed_slot => {
                seed(&mut ed, &composer.new_slot_name);
            }
            ComposerInputKind::PartId if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_id);
            }
            ComposerInputKind::PartTexture if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_texture);
            }
            ComposerInputKind::PartOffsetX if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_offset_x);
            }
            ComposerInputKind::PartOffsetY if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_offset_y);
            }
            ComposerInputKind::PartLayer if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_layer);
            }
            ComposerInputKind::PartColorR if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_color_r);
            }
            ComposerInputKind::PartColorG if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_color_g);
            }
            ComposerInputKind::PartColorB if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_color_b);
            }
            ComposerInputKind::PartColorA if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_color_a);
            }
            ComposerInputKind::PartRectX if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_rect_x);
            }
            ComposerInputKind::PartRectY if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_rect_y);
            }
            ComposerInputKind::PartRectW if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_rect_w);
            }
            ComposerInputKind::PartRectH if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_rect_h);
            }
            ComposerInputKind::PartMaskRef if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_mask_ref);
            }
            ComposerInputKind::ExprName if composer.pending_seed_expr => {
                seed(&mut ed, &composer.new_expr_name);
            }
            ComposerInputKind::ExprRename if composer.pending_seed_expr_rename => {
                seed(&mut ed, &composer.expr_rename_input);
            }
            ComposerInputKind::DefaultFadeMs if composer.pending_seed_fade => {
                seed(&mut ed, &composer.default_fade_input);
            }
            ComposerInputKind::MotionId if composer.pending_seed_motion => {
                seed(&mut ed, &composer.motion_id);
            }
            ComposerInputKind::MotionClip if composer.pending_seed_motion => {
                seed(&mut ed, &composer.motion_clip);
            }
            ComposerInputKind::MotionSpeed if composer.pending_seed_motion => {
                seed(&mut ed, &composer.motion_speed);
            }
            ComposerInputKind::TransFrom if composer.pending_seed_transition => {
                seed(&mut ed, &composer.trans_from);
            }
            ComposerInputKind::TransTo if composer.pending_seed_transition => {
                seed(&mut ed, &composer.trans_to);
            }
            ComposerInputKind::TransClip if composer.pending_seed_transition => {
                seed(&mut ed, &composer.trans_clip);
            }
            ComposerInputKind::TransEntryFade if composer.pending_seed_transition => {
                seed(&mut ed, &composer.trans_entry_fade);
            }
            ComposerInputKind::TransExitFade if composer.pending_seed_transition => {
                seed(&mut ed, &composer.trans_exit_fade);
            }
            ComposerInputKind::VideoPoseName if composer.pending_seed_video_pose => {
                seed(&mut ed, &composer.video_pose_name);
            }
            ComposerInputKind::VideoPoseClip if composer.pending_seed_video_pose => {
                seed(&mut ed, &composer.video_pose_clip);
            }
            ComposerInputKind::VideoPoseMotion if composer.pending_seed_video_pose => {
                seed(&mut ed, &composer.video_pose_motion);
            }
            ComposerInputKind::GltfModelPath if composer.pending_seed_gltf_model => {
                seed(&mut ed, &composer.gltf_model_input);
            }
            ComposerInputKind::GltfCamDist if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_dist);
            }
            ComposerInputKind::GltfCamFov if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_fov);
            }
            ComposerInputKind::GltfCamLookX if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_look_x);
            }
            ComposerInputKind::GltfCamLookY if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_look_y);
            }
            ComposerInputKind::GltfCamLookZ if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_look_z);
            }
            ComposerInputKind::GltfCamOffX if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_off_x);
            }
            ComposerInputKind::GltfCamOffY if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_off_y);
            }
            ComposerInputKind::GltfCamResW if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_res_w);
            }
            ComposerInputKind::GltfCamResH if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_res_h);
            }
            ComposerInputKind::GltfCamLight if composer.pending_seed_gltf_cam => {
                seed(&mut ed, &composer.gltf_cam_light);
            }
            ComposerInputKind::GltfToonOutline if composer.pending_seed_gltf_shading => {
                seed(&mut ed, &composer.gltf_toon_outline);
            }
            ComposerInputKind::GltfToonSoftness if composer.pending_seed_gltf_shading => {
                seed(&mut ed, &composer.gltf_toon_softness);
            }
            ComposerInputKind::GltfPoseName if composer.pending_seed_gltf_pose => {
                seed(&mut ed, &composer.gltf_new_pose_name);
            }
            _ => {}
        }
    }

    composer.pending_seed_new_char = false;
    composer.pending_seed_slot = false;
    composer.pending_seed_part = false;
    composer.pending_seed_expr = false;
    composer.pending_seed_expr_rename = false;
    composer.pending_seed_fade = false;
    composer.pending_seed_motion = false;
    composer.pending_seed_transition = false;
    composer.pending_seed_video_pose = false;
    composer.pending_seed_gltf_model = false;
    composer.pending_seed_gltf_cam = false;
    composer.pending_seed_gltf_shading = false;
    composer.pending_seed_gltf_pose = false;
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
pub(super) struct ComposerUiQueries<'w, 's> {
    sections: Query<
        'w,
        's,
        (&'static ComposerConditionalSection, &'static mut Node),
        Without<CharLayersScrollArea>,
    >,
    layers_scroll: Query<
        'w,
        's,
        &'static mut Node,
        (With<CharLayersScrollArea>, Without<ComposerConditionalSection>),
    >,
    tabs_visual: Query<
        'w,
        's,
        (
            &'static ComposerTabVisual,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
    >,
    labels: Query<'w, 's, (&'static ComposerDynamicLabel, &'static mut Text)>,
    containers: Query<'w, 's, (Entity, &'static ComposerDynamicContainer)>,
}

pub(super) fn rebuild_character_composer_ui(
    project: Res<EditorProject>,
    mut composer: ResMut<CharacterComposerState>,
    mut ui: ComposerUiQueries,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !composer.ui_dirty {
        return;
    }
    composer.ui_dirty = false;
    redraw.write(RequestRedraw);

    let in_composer = composer.right_mode == CharRightMode::Composer;
    let active_kind = composer
        .doc
        .as_ref()
        .map(|d| d.kind)
        .unwrap_or(ActorKind::Layered2d);
    if active_kind == ActorKind::Video && composer.composer_tab == CharComposerTab::Parts {
        composer.composer_tab = CharComposerTab::Motions;
    }
    let has_editing_part = composer
        .editing_part_id
        .as_deref()
        .is_some_and(|id| composer.doc.as_ref().is_some_and(|d| d.parts.contains_key(id)));
    let has_selected_expr = composer.selected_expr.as_deref().is_some_and(|name| {
        composer
            .doc
            .as_ref()
            .is_some_and(|d| d.expressions.contains_key(name))
    });

    if let Ok(mut n) = ui.layers_scroll.single_mut() {
        n.display = if in_composer {
            Display::None
        } else {
            Display::Flex
        };
    }

    let active_gltf_toon = composer
        .doc
        .as_ref()
        .is_some_and(|d| d.gltf.shading.is_toon());

    for (&section, mut node) in &mut ui.sections {
        let show = match section {
            ComposerConditionalSection::NewBar => composer.new_char_open,
            ComposerConditionalSection::ComposerRoot => in_composer,
            ComposerConditionalSection::Tab1Btn => active_kind != ActorKind::Video,
            ComposerConditionalSection::PartsPane => {
                active_kind == ActorKind::Layered2d
                    && composer.composer_tab == CharComposerTab::Parts
            }
            ComposerConditionalSection::ExprsPane => {
                active_kind == ActorKind::Layered2d
                    && composer.composer_tab == CharComposerTab::Expressions
            }
            ComposerConditionalSection::GltfModelPane => {
                active_kind == ActorKind::Gltf && composer.composer_tab == CharComposerTab::Parts
            }
            ComposerConditionalSection::GltfToonParamsRow => {
                active_kind == ActorKind::Gltf && active_gltf_toon
            }
            ComposerConditionalSection::GltfPosesPane => {
                active_kind == ActorKind::Gltf
                    && composer.composer_tab == CharComposerTab::Expressions
            }
            ComposerConditionalSection::VideoPosesPane => {
                active_kind == ActorKind::Video
                    && composer.composer_tab == CharComposerTab::Expressions
            }
            ComposerConditionalSection::MotionsPane => {
                composer.composer_tab == CharComposerTab::Motions
            }
            ComposerConditionalSection::VideoMotionImportRow
            | ComposerConditionalSection::VideoTransImportRow => active_kind == ActorKind::Video,
            ComposerConditionalSection::PartTexQuickRow => {
                composer.part_source_mode == PartSourceMode::Texture
            }
            ComposerConditionalSection::PartRectRow => composer.part_rect_enabled,
            ComposerConditionalSection::PartMaskFieldsRow => {
                composer.part_mask_mode != PartMaskEditorMode::Off
            }
            ComposerConditionalSection::PartEditActionsRow => has_editing_part,
            ComposerConditionalSection::ExprSelectedControls => has_selected_expr,
        };
        node.display = if show { Display::Flex } else { Display::None };
    }

    for (&visual, mut bg, mut border) in &mut ui.tabs_visual {
        let (active, inactive_border) = match visual {
            ComposerTabVisual::RightMode(m) => (m == composer.right_mode, Color::NONE),
            ComposerTabVisual::ComposerTab(t) => (t == composer.composer_tab, colors::PANEL_BORDER),
            ComposerTabVisual::ActorMode(k) => (k == active_kind, colors::PANEL_BORDER),
            ComposerTabVisual::NewCharKind(k) => {
                (k == composer.new_char_kind, colors::PANEL_BORDER)
            }
            ComposerTabVisual::GltfShadingMode(is_toon) => {
                (is_toon == active_gltf_toon, colors::PANEL_BORDER)
            }
        };
        bg.0 = if active {
            colors::TAB_ACTIVE_BG
        } else {
            Color::NONE
        };
        *border = BorderColor::all(if active {
            colors::TAB_ACTIVE_BORDER
        } else {
            inactive_border
        });
    }

    for (&kind, mut lbl) in &mut ui.labels {
        lbl.0 = match kind {
            ComposerDynamicLabel::PartSource => composer.part_source_mode.label().to_string(),
            ComposerDynamicLabel::PartBlend => format!("Blend: {}", composer.part_blend.label()),
            ComposerDynamicLabel::PartRectToggle => {
                if composer.part_rect_enabled {
                    "Rect: On".to_string()
                } else {
                    "Rect: Off".to_string()
                }
            }
            ComposerDynamicLabel::PartMaskKind => {
                format!("Mask: {}", composer.part_mask_mode.label())
            }
            ComposerDynamicLabel::PartMaskVisible => match composer.part_mask_visible {
                None => "Vis: Default".to_string(),
                Some(false) => "Vis: Hidden".to_string(),
                Some(true) => "Vis: True".to_string(),
            },
            ComposerDynamicLabel::PartMaskCoverage => match composer.part_mask_coverage {
                None => "Cov: Default".to_string(),
                Some(cov) => format!("Cov: {}", cov.label()),
            },
            ComposerDynamicLabel::Tab1Label => match active_kind {
                ActorKind::Gltf => "Model & Cam".to_string(),
                ActorKind::Layered2d | ActorKind::Video => "Slots & Parts".to_string(),
            },
            ComposerDynamicLabel::Tab2Label => match active_kind {
                ActorKind::Layered2d => "Expressions".to_string(),
                ActorKind::Video => "Poses".to_string(),
                ActorKind::Gltf => "Morph Poses".to_string(),
            },
            ComposerDynamicLabel::MotionLooped => {
                if composer.motion_looped {
                    "Loop: On".to_string()
                } else {
                    "Loop: Off".to_string()
                }
            }
            ComposerDynamicLabel::MotionLayout => match composer.motion_layout.as_deref() {
                Some("vertical") => "Matte: Vert".to_string(),
                Some("horizontal") => "Matte: Horiz".to_string(),
                _ => "Matte: Auto".to_string(),
            },
            ComposerDynamicLabel::GltfInspectStatus => {
                if let Some(ref sum) = composer.gltf_summary {
                    format!(
                        "{} clips · {} morphs · {} nodes",
                        sum.animation_clips.len(),
                        sum.morph_target_names.len(),
                        sum.mesh_nodes.len()
                    )
                } else if let Some(ref err) = composer.gltf_summary_error {
                    format!("Inspect error: {err}")
                } else {
                    "Import or pick a .glb/.gltf model.".to_string()
                }
            }
        };
    }

    if !in_composer {
        return;
    }

    let container_of = |target: ComposerDynamicContainer| -> Option<Entity> {
        ui.containers
            .iter()
            .find_map(|(e, &k)| (k == target).then_some(e))
    };

    for (ent, _) in &ui.containers {
        commands.entity(ent).despawn_children();
    }

    let Some(doc) = composer.doc.as_ref() else {
        if let Some(parts_ent) = container_of(ComposerDynamicContainer::PartsList) {
            let msg = commands
                .spawn_scene(bsn! {
                    Text("Select or create a character to compose parts, poses, and motions.")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(parts_ent).add_child(msg);
        }
        return;
    };

    // 1. Slots chips
    if let Some(slots_ent) = container_of(ComposerDynamicContainer::SlotsList) {
        for slot in &doc.slots {
            let label = slot.clone();
            let remove_id = slot.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.65)})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                        --
                        Node { padding: UiRect::horizontal(px(2)) }
                        RemoveSlotAction({remove_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_remove_slot_press)
                        Children [
                            @{icons::icon(Icon::X, 10.0, colors::TEXT_MUTED)}
                        ]
                    ]
                })
                .id();
            commands.entity(slots_ent).add_child(chip);
        }
    }

    // 2. Quick texture picker chips (top-K borrowed matches via AssetCatalogIndex, zero full clone)
    if composer.part_source_mode == PartSourceMode::Texture
        && let Some(tex_ent) = container_of(ComposerDynamicContainer::PartTexQuickList)
    {
        for tex_id in project
            .assets
            .matching_texture_ids(&composer.part_texture, MAX_QUICK_TEXTURE_CHIPS)
        {
            let active = tex_id == composer.part_texture;
            let owned_id = tex_id.to_string();
            let label = owned_id.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    PickPartTexAction({owned_id})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_part_tex_press)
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
            commands.entity(tex_ent).add_child(chip);
        }
    }

    // 3. Part slot selector pills (None + declared slots)
    if let Some(slot_pick_ent) = container_of(ComposerDynamicContainer::PartSlotList) {
        let none_active = composer.part_slot.trim().is_empty();
        let none_chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                PickPartSlotAction({String::new()})
                BackgroundColor({if none_active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                BorderColor::all(if none_active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_pick_part_slot_press)
                Children [
                    Text("slot: none")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if none_active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(slot_pick_ent).add_child(none_chip);

        for slot in &doc.slots {
            let active = composer.part_slot == *slot;
            let slot_id = slot.clone();
            let label = format!("slot: {slot}");
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    PickPartSlotAction({slot_id})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_part_slot_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(slot_pick_ent).add_child(chip);
        }
    }

    // 4. Parts slot filter pills + filtered/capped parts list
    if let Some(filter_ent) = container_of(ComposerDynamicContainer::PartsSlotFilterList) {
        let all_active = composer.parts_slot_filter.is_none();
        let all_chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                FilterPartsSlotAction({None})
                BackgroundColor({if all_active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                BorderColor::all(if all_active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_filter_parts_slot_press)
                Children [
                    Text("All")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if all_active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(filter_ent).add_child(all_chip);

        for slot in &doc.slots {
            let active = composer.parts_slot_filter.as_deref() == Some(slot.as_str());
            let label = slot.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    FilterPartsSlotAction({Some(slot.clone())})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_filter_parts_slot_press)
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
            commands.entity(filter_ent).add_child(chip);
        }
    }

    if let Some(parts_ent) = container_of(ComposerDynamicContainer::PartsList) {
        let needle = composer.parts_search.trim().to_ascii_lowercase();
        let matching_parts: Vec<(&String, &CharacterPartDoc)> = doc
            .parts
            .iter()
            .filter(|(pid, part)| {
                if let Some(ref slot_filter) = composer.parts_slot_filter
                    && part.slot.as_deref() != Some(slot_filter.as_str())
                {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                pid.to_ascii_lowercase().contains(&needle)
                    || part
                        .texture
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                    || part
                        .path
                        .as_deref()
                        .is_some_and(|p| p.to_ascii_lowercase().contains(&needle))
                    || part
                        .slot
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(&needle))
            })
            .collect();

        let total_matches = matching_parts.len();
        let header_text = if total_matches == doc.parts.len() {
            format!("PARTS ({})", doc.parts.len())
        } else {
            format!("PARTS ({}/{})", total_matches, doc.parts.len())
        };
        let header = commands
            .spawn_scene(bsn! {
                Text({header_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(parts_ent).add_child(header);

        for (pid, part) in matching_parts.iter().take(MAX_VISIBLE_COMPOSER_CHIPS) {
            let active = composer.editing_part_id.as_deref() == Some(pid.as_str());
            let edit_id = (*pid).clone();
            let dup_id = (*pid).clone();
            let del_id = (*pid).clone();
            let title = (*pid).clone();
            let mut badges = Vec::new();
            if part.blend == PartBlendMode::Multiply {
                badges.push("MUL".to_string());
            }
            if part.path.is_some() && part.texture.is_none() {
                badges.push("PATH".to_string());
            }
            if part.rect.is_some() {
                badges.push("RECT".to_string());
            }
            if let Some(m) = part.mask {
                let k = match m.kind {
                    PartMaskKind::Write => "W",
                    PartMaskKind::Read => "R",
                };
                badges.push(format!("M:{k}#{}", m.reference));
            }
            if part.color != [255, 255, 255, 255] {
                badges.push(format!("a={}", part.color[3]));
            }
            let badge_str = if badges.is_empty() {
                String::new()
            } else {
                format!(" [{}]", badges.join(" "))
            };
            let meta = format!(
                "{} · ({:.0},{:.0}) z={:.0}{} · {}",
                part.slot.as_deref().unwrap_or("-"),
                part.offset[0],
                part.offset[1],
                part.layer,
                badge_str,
                part.texture.as_deref().or(part.path.as_deref()).unwrap_or("-"),
            );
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
                    SelectPartForEditAction({edit_id})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.45) }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_select_part_for_edit_press)
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(1),
                            overflow: Overflow::clip(),
                        }
                        Pickable::IGNORE
                        Children [
                            Text({title})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            --
                            Text({meta})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                            TextLayout { linebreak: LineBreak::NoWrap }
                        ]
                        --
                        Node { padding: UiRect::all(px(2)) }
                        DuplicatePartAction({dup_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Duplicate part")
                        on(on_duplicate_part_press)
                        Children [
                            @{icons::icon(Icon::Copy, 11.0, colors::TEXT_MUTED)}
                        ]
                        --
                        Node { padding: UiRect::all(px(2)) }
                        DeletePartAction({del_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Delete part")
                        on(on_delete_part_press)
                        Children [
                            @{icons::icon(Icon::Trash2, 11.5, colors::ERROR_RED.with_alpha(0.85))}
                        ]
                    ]
                })
                .id();
            commands.entity(parts_ent).add_child(row);
        }

        if total_matches > MAX_VISIBLE_COMPOSER_CHIPS {
            let extra = total_matches - MAX_VISIBLE_COMPOSER_CHIPS;
            let hint = commands
                .spawn_scene(bsn! {
                    Text({format!("+{extra} more parts — search or pick a slot to narrow")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(parts_ent).add_child(hint);
        }
    }

    // 5. Expressions list chips (filtered + capped at 48, selected expression prioritized)
    if let Some(exprs_ent) = container_of(ComposerDynamicContainer::ExprsList) {
        let needle = composer.exprs_search.trim().to_ascii_lowercase();
        let matching: Vec<&String> = doc
            .expressions
            .keys()
            .filter(|name| needle.is_empty() || name.to_ascii_lowercase().contains(&needle))
            .collect();
        let total_expr_matches = matching.len();

        for expr_name in matching.into_iter().take(MAX_VISIBLE_COMPOSER_CHIPS) {
            let selected = composer.selected_expr.as_deref() == Some(expr_name.as_str());
            let in_basis = doc.basis.iter().any(|b| b == expr_name);
            let is_default = doc.default_expression.as_deref() == Some(expr_name.as_str());
            let label = match (in_basis, is_default) {
                (true, true) => format!("★◆ {expr_name}"),
                (true, false) => format!("★ {expr_name}"),
                (false, true) => format!("◆ {expr_name}"),
                (false, false) => expr_name.clone(),
            };
            let sel_id = expr_name.clone();
            let del_id = expr_name.clone();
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
                    SelectExprAction({sel_id})
                    BackgroundColor({if selected { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.5) }})
                    BorderColor::all(if selected { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_select_expr_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({if selected { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                        --
                        Node { padding: UiRect::horizontal(px(2)) }
                        DeleteExprAction({del_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_delete_expr_press)
                        Children [
                            @{icons::icon(Icon::X, 10.0, colors::TEXT_MUTED)}
                        ]
                    ]
                })
                .id();
            commands.entity(exprs_ent).add_child(chip);
        }

        if total_expr_matches > MAX_VISIBLE_COMPOSER_CHIPS {
            let extra = total_expr_matches - MAX_VISIBLE_COMPOSER_CHIPS;
            let hint = commands
                .spawn_scene(bsn! {
                    Node { width: percent(100), padding: UiRect::top(px(2)) }
                    Children [
                        Text({format!("+{extra} more expressions — search to narrow")})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(exprs_ent).add_child(hint);
        }
    }

    // 6. Selected expression detail editor (Basis + Default + Slot Clear + Parts + Sub-Expressions)
    if let Some(detail_ent) = container_of(ComposerDynamicContainer::ExprDetailBody)
        && let Some(sel_name) = composer.selected_expr.as_deref()
        && let Some(expr) = doc.expressions.get(sel_name)
    {
        let in_basis = doc.basis.iter().any(|b| b == sel_name);
        let is_default = doc.default_expression.as_deref() == Some(sel_name);
        let basis_id = sel_name.to_string();
        let default_id = sel_name.to_string();
        let header = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    row_gap: px(4),
                    column_gap: px(4),
                    padding: UiRect::axes(px(8), px(6)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Text({format!("Expression: {sel_name}")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        Node {
                            padding: UiRect::axes(px(6), px(3)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        ToggleExprBasisAction({basis_id})
                        BackgroundColor({if in_basis { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                        BorderColor::all(if in_basis { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_expr_basis_press)
                        Children [
                            Text({if in_basis { "★ In Basis" } else { "Set Basis" }})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            padding: UiRect::axes(px(6), px(3)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        ToggleExprDefaultAction({default_id})
                        BackgroundColor({if is_default { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                        BorderColor::all(if is_default { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Toggle default_expression fallback when basis is empty")
                        on(on_toggle_expr_default_press)
                        Children [
                            Text({if is_default { "◆ Default" } else { "Set Default" }})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                    ]
                ]
            })
            .id();
        commands.entity(detail_ent).add_child(header);

        // Clear Slot row
        let clear_label = commands
            .spawn_scene(bsn! {
                Text("CLEAR SLOT (OPTIONAL)")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(detail_ent).add_child(clear_label);

        let clear_wrap = commands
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
        let none_active = expr.slot.is_none();
        let none_chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                SetExprClearSlotAction { expr: {sel_name.to_string()}, slot: {None} }
                BackgroundColor({if none_active { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                BorderColor::all(if none_active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_set_expr_clear_slot_press)
                Children [
                    Text("None")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(clear_wrap).add_child(none_chip);
        for slot in &doc.slots {
            let active = expr.slot.as_deref() == Some(slot.as_str());
            let slot_lbl = format!("Clear {slot}");
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    SetExprClearSlotAction { expr: {sel_name.to_string()}, slot: {Some(slot.clone())} }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_set_expr_clear_slot_press)
                    Children [
                        Text({slot_lbl})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(clear_wrap).add_child(chip);
        }
        commands.entity(detail_ent).add_child(clear_wrap);

        // Parts checklist with slot filter pills + search + 48 chip cap (checked prioritized first)
        let parts_hdr = commands
            .spawn_scene(bsn! {
                Text({format!("PARTS IN EXPRESSION ({} active)", expr.parts.len())})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(detail_ent).add_child(parts_hdr);

        if !doc.slots.is_empty() {
            let slot_bar = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(3),
                    row_gap: px(3),
                    ..default()
                })
                .id();
            let all_active = composer.expr_parts_slot_filter.is_none();
            let all_pill = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    FilterExprPartsSlotAction({None})
                    BackgroundColor({if all_active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if all_active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_filter_expr_parts_slot_press)
                    Children [
                        Text("All")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.0),
                        }
                        TextColor({if all_active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(slot_bar).add_child(all_pill);

            for slot in &doc.slots {
                let active = composer.expr_parts_slot_filter.as_deref() == Some(slot.as_str());
                let lbl = slot.clone();
                let pill = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(5), px(1)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        FilterExprPartsSlotAction({Some(slot.clone())})
                        BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                        BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_filter_expr_parts_slot_press)
                        Children [
                            Text({lbl})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.0),
                            }
                            TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(slot_bar).add_child(pill);
            }
            commands.entity(detail_ent).add_child(slot_bar);
        }

        let member_needle = composer.expr_members_search.trim().to_ascii_lowercase();
        let mut filtered_parts: Vec<(&String, &CharacterPartDoc, bool)> = doc
            .parts
            .iter()
            .filter_map(|(pid, part)| {
                let checked = expr.parts.iter().any(|p| p == pid);
                if let Some(ref slot_filter) = composer.expr_parts_slot_filter
                    && part.slot.as_deref() != Some(slot_filter.as_str())
                {
                    return None;
                }
                if !member_needle.is_empty()
                    && !pid.to_ascii_lowercase().contains(&member_needle)
                    && !part
                        .slot
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(&member_needle))
                {
                    return None;
                }
                Some((pid, part, checked))
            })
            .collect();
        // Keep parts in strictly stable alphabetical order so toggling checkboxes never reorders buttons.
        filtered_parts.sort_by(|a, b| a.0.cmp(b.0));

        let total_part_chips = filtered_parts.len();
        let parts_wrap = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                justify_content: JustifyContent::SpaceBetween,
                row_gap: px(4),
                ..default()
            })
            .id();
        for (pid, part, checked) in filtered_parts.into_iter().take(MAX_VISIBLE_COMPOSER_CHIPS) {
            let lbl = format!("{} [{}]", pid, part.slot.as_deref().unwrap_or("-"));
            let mark = if checked { "✓" } else { "+" };
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(48.8),
                        height: px(24),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        padding: UiRect::horizontal(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    ToggleExprPartAction { expr: {sel_name.to_string()}, part: {pid.clone()} }
                    BackgroundColor({if checked { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.4) }})
                    BorderColor::all(if checked { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_toggle_expr_part_press)
                    Children [
                        Node {
                            width: px(10),
                            flex_shrink: 0.0,
                            justify_content: JustifyContent::Center,
                        }
                        Pickable::IGNORE
                        Children [
                            Text({mark})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            overflow: Overflow::clip(),
                        }
                        Pickable::IGNORE
                        Children [
                            Text({lbl})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    ]
                })
                .id();
            commands.entity(parts_wrap).add_child(chip);
        }
        commands.entity(detail_ent).add_child(parts_wrap);

        if total_part_chips > MAX_VISIBLE_COMPOSER_CHIPS {
            let extra = total_part_chips - MAX_VISIBLE_COMPOSER_CHIPS;
            let hint = commands
                .spawn_scene(bsn! {
                    Text({format!("+{extra} more parts — filter above to narrow")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(detail_ent).add_child(hint);
        }

        // Nested sub-expressions checklist (filtered + 48 chip cap, checked prioritized first)
        if doc.expressions.len() > 1 {
            let nested_hdr = commands
                .spawn_scene(bsn! {
                    Text({format!("SUB-EXPRESSIONS ({} active)", expr.expressions.len())})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(detail_ent).add_child(nested_hdr);

            let mut filtered_nested: Vec<(&String, bool)> = doc
                .expressions
                .keys()
                .filter(|other| {
                    other.as_str() != sel_name
                        && (member_needle.is_empty()
                            || other.to_ascii_lowercase().contains(&member_needle))
                })
                .map(|other| {
                    let checked = expr.expressions.iter().any(|e| e == other);
                    (other, checked)
                })
                .collect();
            // Keep sub-expressions in strictly stable order so toggling never reorders chips.
            filtered_nested.sort_by(|a, b| a.0.cmp(b.0));

            let total_nested = filtered_nested.len();
            let nested_wrap = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    justify_content: JustifyContent::SpaceBetween,
                    row_gap: px(4),
                    ..default()
                })
                .id();
            for (other, checked) in filtered_nested.into_iter().take(MAX_VISIBLE_COMPOSER_CHIPS) {
                let mark = if checked { "✓" } else { "+" };
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(48.8),
                            height: px(24),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                            padding: UiRect::horizontal(px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                            overflow: Overflow::clip(),
                        }
                        ToggleExprNestedAction { expr: {sel_name.to_string()}, nested: {other.clone()} }
                        BackgroundColor({if checked { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                        BorderColor::all(if checked { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_expr_nested_press)
                        Children [
                            Node {
                                width: px(10),
                                flex_shrink: 0.0,
                                justify_content: JustifyContent::Center,
                            }
                            Pickable::IGNORE
                            Children [
                                Text({mark})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                                Pickable::IGNORE
                            ]
                            --
                            Node {
                                flex_grow: 1.0,
                                min_width: px(0),
                                overflow: Overflow::clip(),
                            }
                            Pickable::IGNORE
                            Children [
                                Text({other.clone()})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                                Pickable::IGNORE
                            ]
                        ]
                    })
                    .id();
                commands.entity(nested_wrap).add_child(chip);
            }
            commands.entity(detail_ent).add_child(nested_wrap);

            if total_nested > MAX_VISIBLE_COMPOSER_CHIPS {
                let extra = total_nested - MAX_VISIBLE_COMPOSER_CHIPS;
                let hint = commands
                    .spawn_scene(bsn! {
                        Text({format!("+{extra} more sub-expressions — filter above to narrow")})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                    })
                    .id();
                commands.entity(detail_ent).add_child(hint);
            }
        }
    }

    // 7. 3D glTF Model Quick-Picks & Morph/Node Poses UI
    if doc.kind == ActorKind::Gltf {
        rebuild_gltf_composer_ui(
            &mut commands,
            &project,
            &composer,
            doc,
            container_of(ComposerDynamicContainer::GltfModelQuickList),
            container_of(ComposerDynamicContainer::GltfPosesList),
            container_of(ComposerDynamicContainer::GltfPoseDetailBody),
        );
    }

    // 8. Video Poses UI
    if doc.kind == ActorKind::Video {
        rebuild_video_poses_composer_ui(
            &mut commands,
            &project,
            &composer,
            doc,
            container_of(ComposerDynamicContainer::VideoPoseClipQuickList),
            container_of(ComposerDynamicContainer::VideoPosesList),
        );
    }

    // 9. Motions & Transitions UI (shared across Layered2d, Video, and 3D glTF)
    rebuild_motions_composer_ui(
        &mut commands,
        &project,
        &composer,
        doc,
        container_of(ComposerDynamicContainer::MotionsClipQuickList),
        container_of(ComposerDynamicContainer::MotionsList),
        container_of(ComposerDynamicContainer::TransFromQuickList),
        container_of(ComposerDynamicContainer::TransToQuickList),
        container_of(ComposerDynamicContainer::TransClipQuickList),
        container_of(ComposerDynamicContainer::TransitionsList),
    );
}
