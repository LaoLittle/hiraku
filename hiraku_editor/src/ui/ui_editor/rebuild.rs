use super::{MAX_UI_PREVIEW_SLICE_BYTES, MAX_UI_PREVIEW_TEXTURE_DIM};
use super::components::{
    PreviewStateChip, UiCanvasCompositedLayer, UiCanvasResizeHandle, UiCanvasStageRoot,
    UiCanvasVisualNode, UiCanvasWidgetBox, UiCenterHeaderLabel, UiCodeEditorInput, UiCodePane,
    UiFieldSeed, UiInspectorBody, UiLeftBody, UiModeToggleLabel, UiVisualViewport, UiZoomLabel,
};
use super::inspector::rebuild_right_inspector;
use super::outline::{on_canvas_resize_press, on_canvas_widget_press, rebuild_left_pane};
use super::state::{
    ActiveUiDrag, UiCanvasCompositor, UiCanvasSliceImage, UiDepthFlush, UiDragKind, UiEditorState,
    UiPreviewState,
};
use crate::icons::Icon;
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::model::ui_document::{UiWidgetKind, UiWidgetNode};
use crate::theme::colors;
use crate::ui::multi_window::{DetachablePanel, MultiWindowManager};
use crate::ui::start_screen::AppViewMode;
use crate::ui::widgets::{FieldSync, seed_text_field};
use bevy::ecs::system::SystemParam;
use bevy::feathers::constants::fonts;
use bevy::image::Image as BevyImage;
use bevy::input_focus::InputFocus;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate};
use bevy::window::{RequestRedraw, SystemCursorIcon};

// ---------------------------------------------------------------------------
// Visual Canvas + Hierarchy + Inspector Rebuild
// ---------------------------------------------------------------------------

#[derive(SystemParam)]
pub(super) struct UiEditorHeaderLabels<'w, 's> {
    pub(super) header: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<UiCenterHeaderLabel>,
            Without<UiZoomLabel>,
            Without<UiModeToggleLabel>,
        ),
    >,
    pub(super) zoom: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<UiZoomLabel>,
            Without<UiCenterHeaderLabel>,
            Without<UiModeToggleLabel>,
        ),
    >,
    pub(super) mode: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<UiModeToggleLabel>,
            Without<UiCenterHeaderLabel>,
            Without<UiZoomLabel>,
        ),
    >,
    pub(super) preview_pills: Query<
        'w,
        's,
        (
            &'static PreviewStateChip,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
    >,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn rebuild_ui_editor_views(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut images: ResMut<Assets<BevyImage>>,
    q_left_body: Query<Entity, With<UiLeftBody>>,
    q_insp_body: Query<Entity, With<UiInspectorBody>>,
    q_stage: Query<
        (Entity, &mut Node),
        (
            With<UiCanvasStageRoot>,
            Without<UiVisualViewport>,
            Without<UiCodePane>,
        ),
    >,
    q_visual_vp: Query<
        (&ComputedNode, &mut Node),
        (
            With<UiVisualViewport>,
            Without<UiCanvasStageRoot>,
            Without<UiCodePane>,
        ),
    >,
    mut q_code_pane: Query<
        &mut Node,
        (
            With<UiCodePane>,
            Without<UiVisualViewport>,
            Without<UiCanvasStageRoot>,
        ),
    >,
    mut labels: UiEditorHeaderLabels,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    let ui_active = *workspace_tab == WorkbenchWorkspaceTab::Ui
        || multi_window.is_detached(DetachablePanel::UiEditor);
    if *view_mode != AppViewMode::Workbench || !ui_active {
        return;
    }
    if multi_window.is_changed() {
        state.left_dirty = true;
        state.canvas_dirty = true;
    }
    if !state.left_dirty && !state.canvas_dirty && !state.inspector_dirty {
        return;
    }
    let rebuild_left = state.left_dirty;
    let rebuild_canvas = state.canvas_dirty;
    let rebuild_insp = state.inspector_dirty;
    state.left_dirty = false;
    state.canvas_dirty = false;
    state.inspector_dirty = false;
    redraw.write(RequestRedraw);

    // Header labels
    if let Ok(mut hdr) = labels.header.single_mut() {
        let doc_label = state.active_doc.as_deref().unwrap_or("No UI screen");
        let entry_suffix = state
            .active_entry
            .as_deref()
            .filter(|_| state.model.outline.entries.len() > 1)
            .map(|e| format!(" :: {e}()"))
            .unwrap_or_default();
        hdr.0 = format!(
            "{doc_label}{entry_suffix}  ·  {}×{}",
            project.canvas_size.0, project.canvas_size.1
        );
    }
    if let Ok(mut zoom_txt) = labels.zoom.single_mut() {
        zoom_txt.0 = if (state.zoom - 1.0).abs() < 0.02 {
            "Fit".to_string()
        } else {
            format!("{}%", (state.zoom * 100.0).round() as i32)
        };
    }
    if let Ok(mut mode_txt) = labels.mode.single_mut() {
        mode_txt.0 = if state.code_mode {
            "Visual".to_string()
        } else {
            "Code".to_string()
        };
    }
    for (chip, mut bg, mut border) in &mut labels.preview_pills {
        let active = chip.0 == state.preview_state;
        bg.0 = if active {
            colors::TAB_ACTIVE_BG
        } else {
            colors::GRAPH_PORT_BG
        };
        *border = BorderColor::all(if active {
            colors::TAB_ACTIVE_BORDER
        } else {
            colors::PANEL_BORDER
        });
    }

    // Visual vs Code pane visibility + compute canvas scale
    let mut vp_size = Vec2::new(820.0, 740.0);
    let mut vp_query = q_visual_vp;
    if let Ok((vp_comp, mut vp_node)) = vp_query.single_mut() {
        vp_node.display = if state.code_mode {
            Display::None
        } else {
            Display::Flex
        };
        let sz = vp_comp.size() * vp_comp.inverse_scale_factor();
        if sz.x > 64.0 && sz.y > 64.0 {
            vp_size = sz - Vec2::splat(32.0);
        }
    }
    if let Ok(mut code_node) = q_code_pane.single_mut() {
        code_node.display = if state.code_mode {
            Display::Flex
        } else {
            Display::None
        };
    }

    let cw = project.canvas_size.0.max(1) as f32;
    let ch = project.canvas_size.1.max(1) as f32;
    let fit_scale = (vp_size.x / cw).min(vp_size.y / ch).clamp(0.12, 1.0);
    let scale = (fit_scale * state.zoom).clamp(0.1, 2.0);
    state.canvas_scale = scale;

    if rebuild_left {
        rebuild_left_pane(&mut commands, &project, &state, &q_left_body);
    }

    if rebuild_canvas {
        rebuild_center_canvas(
            &mut commands,
            &project,
            &mut state,
            &mut images,
            q_stage,
            cw,
            ch,
            scale,
        );
    }

    if rebuild_insp {
        rebuild_right_inspector(&mut commands, &project, &state, &q_insp_body);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn rebuild_center_canvas(
    commands: &mut Commands,
    project: &EditorProject,
    state: &mut UiEditorState,
    images: &mut Assets<BevyImage>,
    mut q_stage: Query<
        (Entity, &mut Node),
        (
            With<UiCanvasStageRoot>,
            Without<UiVisualViewport>,
            Without<UiCodePane>,
        ),
    >,
    cw: f32,
    ch: f32,
    scale: f32,
) {
    let Ok((stage_ent, mut stage_node)) = q_stage.single_mut() else {
        return;
    };
    let stage_w_px = (cw * scale).round().max(1.0);
    let stage_h_px = (ch * scale).round().max(1.0);
    stage_node.width = px(stage_w_px);
    stage_node.height = px(stage_h_px);
    commands.entity(stage_ent).despawn_children();

    // Reuse previous slice image handles in paint order (R4b-P1): live-drag rebuilds overwrite
    // existing assets in place instead of churning new handles every frame.
    let mut reusable_handles = std::mem::take(&mut state.composited_canvas_handles).into_iter();

    if state.code_mode {
        for old in reusable_handles {
            images.remove(&old);
        }
        state.compositor_scratch = None;
        return;
    }

    let nodes_snapshot = state.model.nodes.clone();
    let paint_order = compute_ui_widget_paint_order(&nodes_snapshot);
    let active_doc = state.active_doc.clone();
    let active_drag = state.drag.clone();
    let selected_id = state.selected_widget;
    let preview_state = state.preview_state;

    // Destination-aware working-space compositor for widget surfaces and textures (T10),
    // matching runtime `crates/hiraku_engine/src/render/color_ui.rs` in BOTH Linear and Srgb modes,
    // flushed in ordered depth slices around interleaved non-composited widgets (`Text`, etc.: P1-8).
    // Each slice is cropped to its dirty bounds and positioned at its canvas rect; the aggregate
    // slice bytes are capped by `MAX_UI_PREVIEW_SLICE_BYTES` (R4b-P1).
    let comp_scale = (f64::from(MAX_UI_PREVIEW_TEXTURE_DIM)
        / f64::from(stage_w_px.max(stage_h_px)))
    .min(1.0) as f32;
    let comp_w = ((stage_w_px * comp_scale).round() as u32).clamp(1, MAX_UI_PREVIEW_TEXTURE_DIM);
    let comp_h = ((stage_h_px * comp_scale).round() as u32).clamp(1, MAX_UI_PREVIEW_TEXTURE_DIM);
    let clear_srgb = [0.05, 0.055, 0.07];
    let mut compositor = match state.compositor_scratch.take() {
        Some(mut scratch) => {
            scratch.reset(comp_w, comp_h, clear_srgb, project.blend_space);
            scratch
        }
        None => UiCanvasCompositor::new(comp_w, comp_h, clear_srgb, project.blend_space),
    };
    compositor.set_slice_byte_budget(MAX_UI_PREVIEW_SLICE_BYTES);
    let mut slice_handles: Vec<Handle<BevyImage>> = Vec::new();
    // Uncomposited visuals deferred above the coarse trailing slice once the budget is exhausted.
    let mut deferred_visuals: Vec<Entity> = Vec::new();
    // One cache sync + one `settings.hson` probe shared by every texture of this rebuild (R4b-P2).
    let mut texture_pass = state.begin_texture_pass(project);

    let spawn_compositor_slice = |slice: UiCanvasSliceImage,
                                  images: &mut Assets<BevyImage>,
                                  reusable: &mut std::vec::IntoIter<Handle<BevyImage>>,
                                  handles: &mut Vec<Handle<BevyImage>>,
                                  commands: &mut Commands| {
        let rect = slice.rect;
        let bevy_img = slice.into_bevy_image();
        let comp_handle = match reusable.next() {
            Some(old) if images.contains(&old) => {
                if let Some(mut existing) = images.get_mut(&old) {
                    *existing = bevy_img;
                }
                old
            }
            _ => images.add(bevy_img),
        };
        let idx = handles.len();
        handles.push(comp_handle.clone());
        let pct = |v: u32, total: u32| percent(v as f32 / total as f32 * 100.0);
        let surface_ent = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: pct(rect[0], comp_w),
                    top: pct(rect[1], comp_h),
                    width: pct(rect[2], comp_w),
                    height: pct(rect[3], comp_h),
                    ..default()
                },
                ImageNode::new(comp_handle),
                UiCanvasCompositedLayer(idx, rect),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(stage_ent).add_child(surface_ent);
    };

    struct WidgetPaintSpec {
        widget_id: usize,
        sx: f32,
        sy: f32,
        sw: f32,
        sh: f32,
        is_sel: bool,
    }
    let mut paint_specs: Vec<WidgetPaintSpec> = Vec::with_capacity(paint_order.len());

    // 1. Authored visual paint stack: interleave working-space composited artwork/surface slices
    //    with non-composited Bevy UI visual previews (`Text`, placeholders, slider/checkbox glyphs)
    //    in exact runtime tree + `.zIndex(...)` order.
    for &wid in &paint_order {
        let w = &nodes_snapshot[wid];
        let [x, y, rw, rh] = effective_preview_rect_for_widget(
            &nodes_snapshot,
            wid,
            active_doc.as_deref(),
            active_drag.as_ref(),
        );
        let sx = (x * scale).round();
        let sy = (y * scale).round();
        let sw = (rw * scale).round().max(12.0);
        let sh = (rh * scale).round().max(12.0);
        let is_sel = selected_id == Some(w.id);

        let is_interactive = matches!(
            w.kind,
            UiWidgetKind::Button
                | UiWidgetKind::Slider
                | UiWidgetKind::Toggle
                | UiWidgetKind::Checkbox
                | UiWidgetKind::TextInput
        );
        let disabled_dim = preview_state == UiPreviewState::Disabled && is_interactive;
        let alpha_mult = if disabled_dim { 0.42 } else { 1.0 };

        let tex_id = match w.kind {
            UiWidgetKind::Image => w.content_literal.as_deref(),
            UiWidgetKind::Button => match preview_state {
                UiPreviewState::Hovered => w
                    .hovered_image_literal
                    .as_deref()
                    .or_else(|| {
                        w.hovered_button_image
                            .as_ref()
                            .and_then(|b| b.literal.as_deref())
                    })
                    .or_else(|| {
                        w.button_image
                            .as_ref()
                            .and_then(|b| b.literal.as_deref())
                    }),
                UiPreviewState::Pressed => w
                    .pressed_image_literal
                    .as_deref()
                    .or_else(|| {
                        w.button_image
                            .as_ref()
                            .and_then(|b| b.literal.as_deref())
                    }),
                UiPreviewState::Normal | UiPreviewState::Disabled => w
                    .button_image
                    .as_ref()
                    .and_then(|b| b.literal.as_deref()),
            },
            UiWidgetKind::Box | UiWidgetKind::Column | UiWidgetKind::Row | UiWidgetKind::Grid => w
                .background_image
                .as_ref()
                .and_then(|b| b.literal.as_deref()),
            _ => None,
        };
        let decoded_tex =
            tex_id.and_then(|id| {
                state.resolve_decoded_texture_with(id, project, images, &mut texture_pass)
            });

        let bg_color = if w.kind.is_control_flow() {
            // Structural `if`/`else`/`while` guides render in the editor overlay layer above.
            Color::NONE
        } else if w.kind == UiWidgetKind::Button
            && preview_state == UiPreviewState::Hovered
            && let Some(hs) = &w.hovered_surface_color
        {
            Color::srgba(hs.r, hs.g, hs.b, hs.a * alpha_mult)
        } else if let Some(sf) = &w.surface_color {
            Color::srgba(sf.r, sf.g, sf.b, sf.a * alpha_mult)
        } else if let Some(ov) = &w.overlay_color {
            Color::srgba(ov.r, ov.g, ov.b, ov.a * alpha_mult)
        } else if decoded_tex.is_some() {
            Color::NONE
        } else {
            match w.kind {
                UiWidgetKind::Box if w.is_root_widget() => Color::NONE,
                UiWidgetKind::Button => match preview_state {
                    UiPreviewState::Hovered => Color::srgba(0.24, 0.34, 0.48, 0.85),
                    UiPreviewState::Pressed => Color::srgba(0.12, 0.17, 0.26, 0.90),
                    UiPreviewState::Disabled => Color::srgba(0.16, 0.18, 0.22, 0.36),
                    UiPreviewState::Normal => Color::srgba(0.18, 0.24, 0.34, 0.72),
                },
                UiWidgetKind::Image => Color::srgba(0.24, 0.19, 0.30, 0.38),
                UiWidgetKind::Box
                | UiWidgetKind::Column
                | UiWidgetKind::Row
                | UiWidgetKind::Grid
                | UiWidgetKind::ChoiceOptions
                | UiWidgetKind::Scroll => Color::srgba(0.14, 0.17, 0.22, 0.22),
                UiWidgetKind::TextInput => Color::srgba(0.09, 0.11, 0.15, 0.88 * alpha_mult),
                UiWidgetKind::Slider | UiWidgetKind::Progress => {
                    Color::srgba(0.12, 0.15, 0.22, 0.65 * alpha_mult)
                }
                UiWidgetKind::Toggle | UiWidgetKind::Checkbox => {
                    Color::srgba(0.16, 0.22, 0.30, 0.75 * alpha_mult)
                }
                UiWidgetKind::Spacer => Color::srgba(0.45, 0.55, 0.65, 0.08),
                UiWidgetKind::Text => Color::NONE,
                _ => Color::srgba(0.18, 0.20, 0.24, 0.45),
            }
        };

        let comp_rect = [
            sx * comp_scale,
            sy * comp_scale,
            sw * comp_scale,
            sh * comp_scale,
        ];
        let bg_srgba = bg_color.to_srgba();
        if bg_srgba.alpha > 0.0 {
            compositor.fill_rect(
                comp_rect,
                [bg_srgba.red, bg_srgba.green, bg_srgba.blue, bg_srgba.alpha],
            );
        }
        if let Some(ref decoded) = decoded_tex {
            let tint = w
                .tint_color
                .as_ref()
                .map(|c| [c.r, c.g, c.b, c.a * alpha_mult])
                .unwrap_or([1.0, 1.0, 1.0, alpha_mult]);
            compositor.draw_image(comp_rect, decoded, tint);
        }

        let has_texture = decoded_tex.is_some();
        let needs_uncomposited_visual = !has_texture
            && matches!(
                w.kind,
                UiWidgetKind::Text
                    | UiWidgetKind::Image
                    | UiWidgetKind::Slider
                    | UiWidgetKind::Progress
                    | UiWidgetKind::TextInput
                    | UiWidgetKind::Toggle
                    | UiWidgetKind::Checkbox
            );
        if needs_uncomposited_visual {
            let deferred = match compositor.request_depth_flush() {
                UiDepthFlush::Slice(slice) => {
                    spawn_compositor_slice(
                        slice,
                        images,
                        &mut reusable_handles,
                        &mut slice_handles,
                        commands,
                    );
                    false
                }
                UiDepthFlush::Empty => false,
                UiDepthFlush::Coarse => true,
            };
            let visual_ent = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(sx),
                        top: px(sy),
                        width: px(sw),
                        height: px(sh),
                        overflow: Overflow::clip(),
                        display: Display::Flex,
                        align_items: if matches!(
                            w.kind,
                            UiWidgetKind::Button
                                | UiWidgetKind::TextInput
                                | UiWidgetKind::Checkbox
                        ) {
                            AlignItems::Center
                        } else {
                            AlignItems::FlexStart
                        },
                        justify_content: if matches!(
                            w.kind,
                            UiWidgetKind::Button | UiWidgetKind::Checkbox
                        ) {
                            JustifyContent::Center
                        } else {
                            JustifyContent::FlexStart
                        },
                        ..default()
                    },
                    BackgroundColor(Color::NONE),
                    UiCanvasVisualNode(w.id),
                    Pickable::IGNORE,
                ))
                .id();

            if w.kind == UiWidgetKind::Text {
                let preview_txt =
                    mock_preview_text(w.content_literal.as_deref(), w.content_raw.as_deref());
                let fs = (w.font_size.as_ref().map_or(36.0, |f| f.value) * scale).clamp(8.0, 72.0);
                let col = w
                    .color
                    .as_ref()
                    .map_or(Color::WHITE, |c| Color::srgba(c.r, c.g, c.b, c.a));
                let txt_ent = commands
                    .spawn_scene(bsn! {
                        Text({preview_txt})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(fs),
                        }
                        TextColor({col})
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(visual_ent).add_child(txt_ent);
            } else if w.kind == UiWidgetKind::Image {
                let ph = w
                    .content_literal
                    .clone()
                    .or_else(|| w.content_raw.clone())
                    .unwrap_or_else(|| "Image".into());
                let lbl_ent = commands
                    .spawn_scene(bsn! {
                        Text({ph})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(visual_ent).add_child(lbl_ent);
            } else if matches!(w.kind, UiWidgetKind::Slider | UiWidgetKind::Progress) {
                let is_vertical = w.modifiers.iter().any(|m| m.method == "vertical");
                let fill_ent = commands
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            bottom: px(0),
                            width: if is_vertical { percent(100) } else { percent(55) },
                            height: if is_vertical { percent(55) } else { percent(100) },
                            ..default()
                        },
                        BackgroundColor(colors::CALL_CYAN.with_alpha(0.55 * alpha_mult)),
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(visual_ent).add_child(fill_ent);
                if w.kind == UiWidgetKind::Slider {
                    let thumb = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: if is_vertical { percent(25) } else { percent(52) },
                                top: if is_vertical { percent(42) } else { px(1) },
                                width: px(10),
                                height: px(10),
                                border_radius: BorderRadius::all(px(5)),
                                ..default()
                            },
                            BackgroundColor(Color::srgba(0.95, 0.98, 1.0, alpha_mult)),
                            Pickable::IGNORE,
                        ))
                        .id();
                    commands.entity(visual_ent).add_child(thumb);
                }
            } else if w.kind == UiWidgetKind::TextInput {
                let placeholder = w
                    .modifiers
                    .iter()
                    .find(|m| m.method == "placeholder")
                    .map(|m| m.args_raw.trim_matches('"').to_string())
                    .or_else(|| w.content_literal.clone())
                    .unwrap_or_else(|| "TextInput...".to_string());
                let ph_ent = commands
                    .spawn_scene(bsn! {
                        Text({placeholder})
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.5) }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(visual_ent).add_child(ph_ent);
            } else if matches!(w.kind, UiWidgetKind::Toggle | UiWidgetKind::Checkbox) {
                let mark = if w.kind == UiWidgetKind::Checkbox {
                    "✓"
                } else {
                    "ON"
                };
                let lbl_ent = commands
                    .spawn_scene(bsn! {
                        Text(mark)
                        TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.0) }
                        TextColor({colors::CALL_CYAN.with_alpha(alpha_mult)})
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(visual_ent).add_child(lbl_ent);
            }

            if deferred {
                // Coarse fallback: paint above the merged trailing slice (keeps text legible).
                deferred_visuals.push(visual_ent);
            } else {
                commands.entity(stage_ent).add_child(visual_ent);
                compositor.mark_uncomposited_rect(comp_rect);
            }
        }

        paint_specs.push(WidgetPaintSpec {
            widget_id: wid,
            sx,
            sy,
            sw,
            sh,
            is_sel,
        });
    }

    // Flush any remaining pending artwork slice (either Slice 0 when no uncomposited widgets were
    // emitted, or the trailing artwork slice painted above the last `Text` / uncomposited widget,
    // or the coarse merged slice once the byte budget was exhausted).
    if let Some(slice) = compositor.flush_slice() {
        spawn_compositor_slice(
            slice,
            images,
            &mut reusable_handles,
            &mut slice_handles,
            commands,
        );
    }
    if !deferred_visuals.is_empty() {
        commands.entity(stage_ent).add_children(&deferred_visuals);
    }
    for stale in reusable_handles {
        images.remove(&stale);
    }
    state.composited_canvas_handles = slice_handles;
    // Retain compositor scratch allocations only across live-drag frames.
    state.compositor_scratch = active_drag.is_some().then_some(compositor);

    // 2. Optional subtle 3x3 editor guide grid above visual paint layers.
    if state.show_grid {
        let grid_color = Color::srgba(1.0, 1.0, 1.0, 0.06);
        for frac in [0.25f32, 0.5, 0.75] {
            let vline = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(frac * 100.0),
                        top: px(0),
                        width: px(1),
                        height: percent(100),
                        ..default()
                    },
                    BackgroundColor(grid_color),
                    Pickable::IGNORE,
                ))
                .id();
            let hline = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        top: percent(frac * 100.0),
                        width: percent(100),
                        height: px(1),
                        ..default()
                    },
                    BackgroundColor(grid_color),
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(stage_ent).add_children(&[vline, hline]);
        }
    }

    // 3. Separate top editor overlay layer: selection outlines, wireframe borders, control-flow
    //    badges, resize handles, and interactive widget hit-test boxes in paint order.
    for spec in &paint_specs {
        let WidgetPaintSpec {
            widget_id,
            sx,
            sy,
            sw,
            sh,
            is_sel,
        } = *spec;
        let w = &nodes_snapshot[widget_id];

        let border_col = if is_sel {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else if w.is_root_widget() {
            Color::NONE
        } else if w.kind == UiWidgetKind::Button && preview_state == UiPreviewState::Hovered {
            colors::CALL_CYAN.with_alpha(0.75)
        } else if w.kind == UiWidgetKind::Button && preview_state == UiPreviewState::Pressed {
            colors::PLAY_GREEN.with_alpha(0.75)
        } else if matches!(w.kind, UiWidgetKind::IfBranch | UiWidgetKind::ElseBranch) {
            Color::srgba(0.75, 0.50, 0.96, 0.42)
        } else if w.kind == UiWidgetKind::LoopBlock {
            Color::srgba(0.32, 0.84, 0.84, 0.42)
        } else {
            Color::srgba(0.55, 0.65, 0.80, 0.28)
        };
        let overlay_bg = match w.kind {
            UiWidgetKind::IfBranch | UiWidgetKind::ElseBranch => {
                Color::srgba(0.60, 0.38, 0.88, 0.08)
            }
            UiWidgetKind::LoopBlock => Color::srgba(0.22, 0.72, 0.72, 0.08),
            _ => Color::NONE,
        };
        let border_w = if is_sel { 2.0 } else { 1.0 };

        let mut ent_cmd = commands.spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(sx),
                top: px(sy),
                width: px(sw),
                height: px(sh),
                border: UiRect::all(px(border_w)),
                overflow: Overflow::clip(),
                display: Display::Flex,
                align_items: AlignItems::FlexStart,
                justify_content: JustifyContent::FlexStart,
                ..default()
            },
            BackgroundColor(overlay_bg),
            BorderColor::all(border_col),
            UiCanvasWidgetBox(w.id),
            EntityCursor::System(
                if w.is_root_widget() || w.kind.is_control_flow() {
                    SystemCursorIcon::Default
                } else {
                    SystemCursorIcon::Grab
                },
            ),
        ));
        ent_cmd.observe(on_canvas_widget_press);
        let w_ent = ent_cmd.id();

        if w.kind.is_control_flow() {
            let tag_text = match w.kind {
                UiWidgetKind::LoopBlock => format!("{} (1×)", w.label),
                _ => w.label.clone(),
            };
            let tag_bg = if w.kind == UiWidgetKind::LoopBlock {
                Color::srgba(0.14, 0.44, 0.46, 0.85)
            } else {
                Color::srgba(0.36, 0.22, 0.55, 0.85)
            };
            let tag = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(4), px(1)),
                        border_radius: BorderRadius::all(px(2)),
                    }
                    BackgroundColor({tag_bg})
                    Pickable::IGNORE
                    Children [
                        Text({tag_text})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(8.5) }
                        TextColor({Color::WHITE})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(w_ent).add_child(tag);
        }

        // Bottom-right corner resize handle on the currently selected non-root, non-control-flow widget
        if is_sel && !w.is_root_widget() && !w.kind.is_control_flow() {
            let handle_ent = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        right: px(-1),
                        bottom: px(-1),
                        width: px(10),
                        height: px(10),
                        border: UiRect::all(px(1)),
                        ..default()
                    },
                    BackgroundColor(colors::GRAPH_NODE_SELECTED_BORDER),
                    BorderColor::all(Color::WHITE),
                    UiCanvasResizeHandle(w.id),
                    EntityCursor::System(SystemCursorIcon::NwseResize),
                ))
                .observe(on_canvas_resize_press)
                .id();
            commands.entity(w_ent).add_child(handle_ent);
        }

        commands.entity(stage_ent).add_child(w_ent);
    }
}

/// Computes the deterministic visual paint order of `nodes`, visiting each container before its
/// children, flattening transparent control-flow blocks (`if`/`else`/`while`), and stably sorting
/// visual siblings by `.zIndex(...)` (breaking ties by authored order).
pub(super) fn compute_ui_widget_paint_order(nodes: &[UiWidgetNode]) -> Vec<usize> {
    fn collect_flattened_children(
        nodes: &[UiWidgetNode],
        child_ids: &[usize],
        control_flow_out: &mut Vec<usize>,
        visual_out: &mut Vec<usize>,
    ) {
        for &cid in child_ids {
            let Some(child) = nodes.get(cid) else {
                continue;
            };
            if child.kind.is_control_flow() {
                control_flow_out.push(cid);
                collect_flattened_children(nodes, &child.children, control_flow_out, visual_out);
            } else {
                visual_out.push(cid);
            }
        }
    }

    fn visit_node(
        nodes: &[UiWidgetNode],
        id: usize,
        visited: &mut [bool],
        out: &mut Vec<usize>,
    ) {
        if id >= nodes.len() || visited[id] {
            return;
        }
        visited[id] = true;
        out.push(id);
        let mut cf_ids = Vec::new();
        let mut visual_children = Vec::new();
        collect_flattened_children(
            nodes,
            &nodes[id].children,
            &mut cf_ids,
            &mut visual_children,
        );
        for cf_id in cf_ids {
            if cf_id < nodes.len() && !visited[cf_id] {
                visited[cf_id] = true;
                out.push(cf_id);
            }
        }
        visual_children.sort_by_key(|&cid| nodes[cid].layout.z_index);
        for cid in visual_children {
            visit_node(nodes, cid, visited, out);
        }
    }

    let mut out = Vec::with_capacity(nodes.len());
    let mut visited = vec![false; nodes.len()];
    for id in 0..nodes.len() {
        if nodes[id].parent_id.is_none() {
            visit_node(nodes, id, &mut visited, &mut out);
        }
    }
    for id in 0..nodes.len() {
        if !visited[id] {
            visit_node(nodes, id, &mut visited, &mut out);
        }
    }
    out
}

fn is_widget_descendant_of(nodes: &[UiWidgetNode], widget_id: usize, ancestor_id: usize) -> bool {
    let mut cur = nodes.get(widget_id).and_then(|n| n.parent_id);
    let mut steps = 0usize;
    while let Some(pid) = cur {
        if pid == ancestor_id {
            return true;
        }
        steps += 1;
        if steps > nodes.len() {
            break;
        }
        cur = nodes.get(pid).and_then(|n| n.parent_id);
    }
    false
}

/// Resolves the live preview rectangle `[x, y, width, height]` for `widget_id`, applying an
/// in-flight canvas move/resize gesture (`active_drag.current_rect`, plus subtree translation for
/// descendants of a moved container) so composited artwork and visual content track the cursor live.
pub(super) fn effective_preview_rect_for_widget(
    nodes: &[UiWidgetNode],
    widget_id: usize,
    active_doc: Option<&str>,
    active_drag: Option<&ActiveUiDrag>,
) -> [f32; 4] {
    let base = nodes.get(widget_id).map_or([0.0; 4], |n| n.resolved_rect);
    let Some(drag) = active_drag else {
        return base;
    };
    if active_doc != Some(drag.doc_path.as_str()) || drag.widget_id >= nodes.len() {
        return base;
    }
    if drag.widget_id == widget_id {
        return drag.current_rect;
    }
    if drag.kind == UiDragKind::Move && is_widget_descendant_of(nodes, widget_id, drag.widget_id) {
        let dx = drag.current_rect[0] - drag.start_rect[0];
        let dy = drag.current_rect[1] - drag.start_rect[1];
        return [base[0] + dx, base[1] + dy, base[2], base[3]];
    }
    base
}

pub(super) fn seed_ui_editor_inputs(
    project: Res<EditorProject>,
    focus: Res<InputFocus>,
    mut state: ResMut<UiEditorState>,
    mut q_code: Query<
        (Entity, &mut EditableText, &mut FieldSync),
        (With<UiCodeEditorInput>, Without<UiFieldSeed>),
    >,
    mut q_fields: Query<
        (Entity, &UiFieldSeed, &mut EditableText, &mut FieldSync),
        Without<UiCodeEditorInput>,
    >,
    mut commands: Commands,
) {
    if state.code_mode
        && state.pending_code_seed
        && let Ok((code_ent, mut editable, mut sync)) = q_code.single_mut()
        && focus.get() != Some(code_ent)
    {
        let src = state
            .active_doc
            .as_deref()
            .and_then(|p| project.documents.get(p))
            .map(|d| d.source.clone())
            .unwrap_or_default();
        seed_text_field(&mut editable, &mut sync, src);
        state.pending_code_seed = false;
    }

    let mut any = false;
    for (ent, seed, mut editable, mut sync) in &mut q_fields {
        if focus.get() != Some(ent) {
            seed_text_field(&mut editable, &mut sync, seed.0.clone());
        }
        commands.entity(ent).remove::<UiFieldSeed>();
        any = true;
    }
    if any {
        state.pending_field_seed = false;
    }
}

pub(super) fn widget_icon_and_color(kind: UiWidgetKind) -> (Icon, Color) {
    match kind {
        UiWidgetKind::Box => (Icon::Monitor, colors::GRAPH_NODE_SELECTED_BORDER),
        UiWidgetKind::Column => (Icon::Rows2, colors::TEXT_MUTED),
        UiWidgetKind::Row => (Icon::Columns2, colors::TEXT_MUTED),
        UiWidgetKind::Grid => (Icon::LayoutGrid, colors::TEXT_MUTED),
        UiWidgetKind::Image => (Icon::Image, Color::srgb(0.58, 0.80, 1.0)),
        UiWidgetKind::Text => (Icon::Type, Color::srgb(0.95, 0.80, 0.45)),
        UiWidgetKind::Button => (Icon::MousePointerClick, Color::srgb(0.55, 0.90, 0.65)),
        UiWidgetKind::ChoiceOptions => (Icon::GitBranch, Color::srgb(0.84, 0.56, 0.98)),
        UiWidgetKind::Slider => (Icon::SlidersHorizontal, Color::srgb(0.45, 0.85, 0.95)),
        UiWidgetKind::Toggle | UiWidgetKind::Checkbox => {
            (Icon::CircleCheck, Color::srgb(0.55, 0.90, 0.65))
        }
        UiWidgetKind::Scroll => (Icon::List, Color::srgb(0.72, 0.78, 0.92)),
        UiWidgetKind::Progress => (Icon::Minus, Color::srgb(0.45, 0.85, 0.95)),
        UiWidgetKind::TextInput => (Icon::Pencil, Color::srgb(0.95, 0.80, 0.45)),
        UiWidgetKind::Spacer => (Icon::Square, colors::TEXT_MUTED),
        UiWidgetKind::IfBranch | UiWidgetKind::ElseBranch => {
            (Icon::GitFork, Color::srgb(0.84, 0.56, 0.98))
        }
        UiWidgetKind::LoopBlock => (Icon::Repeat, Color::srgb(0.40, 0.88, 0.88)),
        UiWidgetKind::Custom => (Icon::Square, colors::TEXT_MUTED),
    }
}

pub(super) fn mock_preview_text(literal: Option<&str>, raw: Option<&str>) -> String {
    if let Some(lit) = literal
        && !lit.is_empty()
    {
        return lit.to_string();
    }
    let expr = raw.unwrap_or("");
    if expr.contains("dialogue.speaker")
        || expr.contains("nameFirst")
        || expr.contains("fallbackName")
    {
        "Speaker".to_string()
    } else if expr.contains("dialogue.text") || expr.contains("printerPage") {
        "Lorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod tempor incididunt ut labore et dolore magna aliqua.".to_string()
    } else if expr.contains("dialogue.secondaryText") {
        "Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris.".to_string()
    } else if expr.contains("choice.prompt") {
        "Choice Prompt".to_string()
    } else if expr == "label" {
        "Choice Option".to_string()
    } else if !expr.is_empty() {
        format!("{{{expr}}}")
    } else {
        "Text".to_string()
    }
}
