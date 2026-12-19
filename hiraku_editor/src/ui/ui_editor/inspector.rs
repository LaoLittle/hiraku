use super::actions::{
    on_quick_enabled_chip_press, on_quick_visible_chip_press, on_ui_field_changed,
    spawn_button_action_section,
};
use super::canvas_gestures::on_ui_draft_input_changed;
use super::components::{
    QuickEnabledExprChip, QuickTextureChip, QuickVisibleExprChip, UiDraftField, UiDraftInput,
    UiFieldInput, UiFieldKind, UiFieldSeed, UiInspectorBody,
};
use super::modifiers::spawn_modifiers_section;
use super::rebuild::widget_icon_and_color;
use super::screen_drawer::spawn_screen_outline_drawer;
use super::state::{UiEditorState, apply_ui_source_edit};
use crate::icons;
use crate::model::EditorProject;
use crate::model::ui_document::{UiWidgetKind, update_widget_button_image, update_widget_content};
use crate::theme::colors;
use bevy::feathers::constants::fonts;
use bevy::feathers::controls::{FeathersTextInput, FeathersTextInputContainer};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;

pub(super) fn on_quick_texture_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickTextureChip>,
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
    let updated = match node.kind {
        UiWidgetKind::Button => {
            update_widget_button_image(&source, &node, &format!("\"{}\"", chip.0))
        }
        _ => update_widget_content(&source, &node, &format!("\"{}\"", chip.0)),
    };
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn rebuild_right_inspector(
    commands: &mut Commands,
    project: &EditorProject,
    state: &UiEditorState,
    q_insp_body: &Query<Entity, With<UiInspectorBody>>,
) {
    let Ok(insp_ent) = q_insp_body.single() else {
        return;
    };
    commands.entity(insp_ent).despawn_children();

    // Collapsible Screen Header, State & Helpers Drawer (always accessible when a UI doc is open)
    if state.active_doc.is_some() {
        spawn_screen_outline_drawer(commands, insp_ent, state);
    }

    if let Some(sel_id) = state.selected_widget
        && let Some(node) = state.model.node(sel_id).cloned()
    {
        let (glyph, accent) = widget_icon_and_color(node.kind);
        let badge_hdr = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::axes(px(8), px(6)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        @{icons::icon(glyph, 13.0, accent)}
                        --
                        Text({node.kind.display_name().to_string()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(12.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    Text({format!("{}×{}", node.resolved_rect[2].round() as i32, node.resolved_rect[3].round() as i32)})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(insp_ent).add_child(badge_hdr);

        if !node.kind.is_control_flow() {
            // Geometry fields (X, Y, W, H)
            let geom_title = spawn_section_title(commands, "TRANSFORM");
            commands.entity(insp_ent).add_child(geom_title);

            let row_xy = spawn_two_field_row(
                commands,
                "X",
                UiFieldKind::PosX,
                format!("{}", node.resolved_rect[0].round() as i32),
                "Y",
                UiFieldKind::PosY,
                format!("{}", node.resolved_rect[1].round() as i32),
            );
            let row_wh = spawn_two_field_row(
                commands,
                "W",
                UiFieldKind::Width,
                format!("{}", node.resolved_rect[2].round() as i32),
                "H",
                UiFieldKind::Height,
                format!("{}", node.resolved_rect[3].round() as i32),
            );
            commands.entity(insp_ent).add_children(&[row_xy, row_wh]);
        }

        // Content / Asset / Condition field
        if let Some(content) = &node.content_raw {
            let lbl = match node.kind {
                UiWidgetKind::Image => "Asset Texture",
                UiWidgetKind::Text => "Text Expression",
                UiWidgetKind::IfBranch => "If Condition",
                UiWidgetKind::LoopBlock => "While Condition",
                UiWidgetKind::Slider
                | UiWidgetKind::Toggle
                | UiWidgetKind::Checkbox
                | UiWidgetKind::Progress
                | UiWidgetKind::TextInput => "Bound Value",
                _ => "Argument",
            };
            let f = spawn_single_field_row(commands, lbl, UiFieldKind::Content, content.clone());
            commands.entity(insp_ent).add_child(f);
        }

        if !node.kind.is_control_flow() {
            // Style fields
            if matches!(node.kind, UiWidgetKind::Text | UiWidgetKind::Button)
                || node.font_size.is_some()
            {
                let fs_val = node
                    .font_size
                    .as_ref()
                    .map_or("36".to_string(), |f| format!("{}", f.value));
                let fs_row =
                    spawn_single_field_row(commands, "Font Size", UiFieldKind::FontSize, fs_val);
                commands.entity(insp_ent).add_child(fs_row);
            }

            if matches!(node.kind, UiWidgetKind::Text) || node.color.is_some() {
                let col_val = node.color.as_ref().map_or(
                    "1.0, 1.0, 1.0, 1.0".to_string(),
                    |c| format!("{:.2}, {:.2}, {:.2}, {:.2}", c.r, c.g, c.b, c.a),
                );
                let col_row = spawn_single_field_row(
                    commands,
                    "Color RGBA",
                    UiFieldKind::ColorRgba,
                    col_val,
                );
                commands.entity(insp_ent).add_child(col_row);
            }

            let vis_val = node
                .visible
                .as_ref()
                .map(|v| v.raw.clone())
                .unwrap_or_default();
            let vis_row = spawn_single_field_row(
                commands,
                "Visible",
                UiFieldKind::Visible,
                vis_val.clone(),
            );
            commands.entity(insp_ent).add_child(vis_row);
            let vis_chips = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        row_gap: px(3),
                    }
                })
                .id();
            let state_vis_expr = state
                .model
                .outline
                .state_vars
                .first()
                .map(|sv| format!("{} != \"\"", sv.name))
                .unwrap_or_else(|| "ui.state(\"preview\", \"\") != \"\"".to_string());
            let vis_presets: [(&str, &str); 5] = [
                ("", "Always"),
                ("true", "True"),
                ("false", "Hidden"),
                ("profile.read<Bool>(\"cleared\") ?: false", "Profile Flag"),
                (state_vis_expr.as_str(), "When State Set"),
            ];
            for (expr, lbl) in vis_presets {
                let active = vis_val.trim() == expr;
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(6), px(2)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                        BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        QuickVisibleExprChip({expr.to_string()})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_quick_visible_chip_press)
                        Children [
                            Text({lbl})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.0) }
                            TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(vis_chips).add_child(chip);
            }
            commands.entity(insp_ent).add_child(vis_chips);

            let en_val = node
                .enabled
                .as_ref()
                .map(|v| v.raw.clone())
                .unwrap_or_default();
            let en_row = spawn_single_field_row(
                commands,
                "Enabled",
                UiFieldKind::Enabled,
                en_val.clone(),
            );
            commands.entity(insp_ent).add_child(en_row);
            let en_chips = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        row_gap: px(3),
                    }
                })
                .id();
            for (expr, lbl) in [
                ("", "Always"),
                ("true", "True"),
                ("false", "Disabled"),
                ("profile.read<Bool>(\"cleared\") ?: false", "Profile Flag"),
            ] {
                let active = en_val.trim() == expr;
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(6), px(2)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                        BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        QuickEnabledExprChip({expr.to_string()})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_quick_enabled_chip_press)
                        Children [
                            Text({lbl})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.0) }
                            TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(en_chips).add_child(chip);
            }
            commands.entity(insp_ent).add_child(en_chips);

            if node.kind == UiWidgetKind::Button
                || node.button_image.is_some()
                || node.hovered_button_image.is_some()
                || node.on_click_raw.is_some()
            {
                spawn_button_action_section(commands, insp_ent, project, state, &node);
            }

            // Applied Modifiers list & Categorized `+ Add Modifier` section
            spawn_modifiers_section(commands, insp_ent, state, &node);

            // Fast O(K) Quick Texture Picker chips via `project.assets.matching_texture_ids`
            if matches!(node.kind, UiWidgetKind::Image | UiWidgetKind::Button) {
                spawn_quick_texture_picker(commands, insp_ent, project, state, &node);
            }
        }

        // Diagnostics box if any
        if !state.diagnostics.is_empty() {
            let d_hdr = spawn_section_title(commands, "UI DIAGNOSTICS");
            commands.entity(insp_ent).add_child(d_hdr);
            for diag in state.diagnostics.iter().take(6) {
                let d_msg = diag.clone();
                let box_ent = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            padding: UiRect::all(px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({Color::srgba(0.45, 0.12, 0.12, 0.25)})
                        BorderColor::all(colors::ERROR_RED.with_alpha(0.55))
                        Children [
                            Text({d_msg})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::ERROR_RED})
                            TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
                        ]
                    })
                    .id();
                commands.entity(insp_ent).add_child(box_ent);
            }
        }
    } else {
        let empty = commands
            .spawn_scene(bsn! {
                Text("Select a UI screen or widget to inspect and edit its layout.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(insp_ent).add_child(empty);
    }
}

pub(super) fn spawn_quick_texture_picker(
    commands: &mut Commands,
    insp_ent: Entity,
    project: &EditorProject,
    state: &UiEditorState,
    node: &crate::model::ui_document::UiWidgetNode,
) {
    let tex_candidates = project
        .assets
        .matching_texture_ids(state.texture_filter.trim(), 16);
    let t_hdr = spawn_section_title(commands, "QUICK TEXTURE PICKER");
    commands.entity(insp_ent).add_child(t_hdr);

    let filter_seed = state.texture_filter.clone();
    let filter_box = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                width: percent(100),
                height: px(22),
                align_items: AlignItems::Center,
            }
            Children [
                @FeathersTextInput
                UiDraftInput(UiDraftField::TextureFilter)
                UiFieldSeed({filter_seed})
                on(on_ui_draft_input_changed)
            ]
        })
        .id();
    commands.entity(insp_ent).add_child(filter_box);

    if tex_candidates.is_empty() {
        return;
    }

    let wrap = commands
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
    for tid in tex_candidates {
        let active = match node.kind {
            UiWidgetKind::Button => {
                node.button_image
                    .as_ref()
                    .and_then(|p| p.literal.as_deref())
                    == Some(tid)
            }
            _ => node.content_literal.as_deref() == Some(tid),
        };
        let tid_owned = tid.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                QuickTextureChip({tid_owned.clone()})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_texture_chip_press)
                Children [
                    Text({tid_owned})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(insp_ent).add_child(wrap);
}

pub(super) fn spawn_section_title(commands: &mut Commands, title: &str) -> Entity {
    let text = title.to_string();
    commands
        .spawn_scene(bsn! {
            Text({text})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(9.5),
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id()
}

pub(super) fn spawn_single_field_row(
    commands: &mut Commands,
    label: &str,
    kind: UiFieldKind,
    seed: String,
) -> Entity {
    let lbl = label.to_string();
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(3),
            }
            Children [
                Text({lbl})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
                --
                @FeathersTextInputContainer
                Node {
                    width: percent(100),
                    height: px(25),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiFieldInput({kind})
                    UiFieldSeed({seed})
                    on(on_ui_field_changed)
                ]
            ]
        })
        .id()
}

pub(super) fn spawn_two_field_row(
    commands: &mut Commands,
    l1: &str,
    k1: UiFieldKind,
    s1: String,
    l2: &str,
    k2: UiFieldKind,
    s2: String,
) -> Entity {
    let a = spawn_single_field_row(commands, l1, k1, s1);
    let b = spawn_single_field_row(commands, l2, k2, s2);
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                column_gap: px(6),
            }
        })
        .id();
    let wrap_a = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
            }
        })
        .add_child(a)
        .id();
    let wrap_b = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
            }
        })
        .add_child(b)
        .id();
    commands.entity(row).add_children(&[wrap_a, wrap_b]);
    row
}
