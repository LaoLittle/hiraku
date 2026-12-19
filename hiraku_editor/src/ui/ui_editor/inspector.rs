use super::actions::{on_ui_field_changed, spawn_button_action_section};
use super::canvas_gestures::on_ui_draft_input_changed;
use super::components::{
    UiDraftField, UiDraftInput, UiFieldInput, UiFieldKind, UiInspectorBody,
};
use super::modifiers::spawn_modifiers_section;
use super::rebuild::widget_icon_and_color;
use super::screen_drawer::spawn_screen_outline_drawer;
use super::state::{UiEditorState, apply_ui_source_edit};
use crate::icons;
use crate::model::EditorProject;
use crate::model::authoring::{ProfileValueKind, TypeResolution};
use crate::model::command_list::escape_hks_string;
use crate::model::ui_document::{
    UiWidgetKind, update_widget_button_image, update_widget_content, update_widget_enabled,
    update_widget_visible,
};
use crate::theme::colors;
use crate::ui::autocomplete::AutocompleteContext;
use crate::ui::widgets::{
    FieldSync, FormRowLayout, InlineNoticeSpec, NoticeSeverity, QuickPickActivated, QuickPickItem,
    ValidationState, spawn_form_row, spawn_inline_notice, spawn_quick_pick_chips,
};
use bevy::feathers::constants::fonts;
use bevy::feathers::controls::{FeathersTextInput, FeathersTextInputContainer};
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate};

const CLEAR_EXPR_SENTINEL: &str = "__clear_expr__";

pub(super) fn on_quick_visible_activated(
    ev: On<QuickPickActivated>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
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
    let expr = if ev.value == CLEAR_EXPR_SENTINEL {
        ""
    } else {
        ev.value.as_str()
    };
    let updated = update_widget_visible(&source, &node, expr);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_quick_enabled_activated(
    ev: On<QuickPickActivated>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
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
    let expr = if ev.value == CLEAR_EXPR_SENTINEL {
        ""
    } else {
        ev.value.as_str()
    };
    let updated = update_widget_enabled(&source, &node, expr);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_quick_texture_activated(
    ev: On<QuickPickActivated>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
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
    let quoted = format!("\"{}\"", escape_hks_string(&ev.value));
    let updated = match node.kind {
        UiWidgetKind::Button => update_widget_button_image(&source, &node, &quoted),
        _ => update_widget_content(&source, &node, &quoted),
    };
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn bool_profile_flag_picks(project: &EditorProject, state: &UiEditorState) -> Vec<QuickPickItem> {
    let index = state.effective_index(project);
    let mut items: Vec<QuickPickItem> = index
        .profile_keys
        .values()
        .filter(|facts| {
            matches!(
                facts.inferred_type,
                TypeResolution::Known(ProfileValueKind::Bool) | TypeResolution::Unknown
            )
        })
        .take(3)
        .map(|facts| QuickPickItem {
            value: format!(
                "profile.read<Bool>(\"{}\") ?: false",
                escape_hks_string(&facts.key)
            ),
            label: format!("Profile: {}", facts.key),
            badge: Some("Bool".into()),
        })
        .collect();
    if items.is_empty() {
        items.push(QuickPickItem {
            value: "profile.read<Bool>(\"cleared\") ?: false".into(),
            label: "Profile Flag".into(),
            badge: Some("Bool".into()),
        });
    }
    items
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

            let profile_flag_picks = bool_profile_flag_picks(project, state);

            let vis_val = node
                .visible
                .as_ref()
                .map(|v| v.raw.clone())
                .unwrap_or_default();
            let vis_row =
                spawn_single_field_row(commands, "Visible", UiFieldKind::Visible, vis_val);
            commands.entity(insp_ent).add_child(vis_row);
            let vis_host = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    ..default()
                })
                .id();
            commands.entity(insp_ent).add_child(vis_host);
            let state_vis_expr = state
                .model
                .outline
                .state_vars
                .first()
                .map(|sv| format!("{} != \"\"", sv.name))
                .unwrap_or_else(|| "ui.state(\"preview\", \"\") != \"\"".to_string());
            let mut vis_items = vec![
                QuickPickItem {
                    value: CLEAR_EXPR_SENTINEL.into(),
                    label: "Always".into(),
                    badge: None,
                },
                QuickPickItem {
                    value: "true".into(),
                    label: "True".into(),
                    badge: None,
                },
                QuickPickItem {
                    value: "false".into(),
                    label: "Hidden".into(),
                    badge: None,
                },
                QuickPickItem {
                    value: state_vis_expr,
                    label: "When State Set".into(),
                    badge: None,
                },
            ];
            vis_items.extend(profile_flag_picks.clone());
            commands.queue(move |world: &mut World| {
                if world.get_entity(vis_host).is_ok() {
                    let group = spawn_quick_pick_chips(world, vis_host, &vis_items);
                    world.entity_mut(group).observe(on_quick_visible_activated);
                }
            });

            let en_val = node
                .enabled
                .as_ref()
                .map(|v| v.raw.clone())
                .unwrap_or_default();
            let en_row = spawn_single_field_row(commands, "Enabled", UiFieldKind::Enabled, en_val);
            commands.entity(insp_ent).add_child(en_row);
            let en_host = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    ..default()
                })
                .id();
            commands.entity(insp_ent).add_child(en_host);
            let mut en_items = vec![
                QuickPickItem {
                    value: CLEAR_EXPR_SENTINEL.into(),
                    label: "Always".into(),
                    badge: None,
                },
                QuickPickItem {
                    value: "true".into(),
                    label: "True".into(),
                    badge: None,
                },
                QuickPickItem {
                    value: "false".into(),
                    label: "Disabled".into(),
                    badge: None,
                },
            ];
            en_items.extend(profile_flag_picks);
            commands.queue(move |world: &mut World| {
                if world.get_entity(en_host).is_ok() {
                    let group = spawn_quick_pick_chips(world, en_host, &en_items);
                    world.entity_mut(group).observe(on_quick_enabled_activated);
                }
            });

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
            let diag_host = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    ..default()
                })
                .id();
            commands.entity(insp_ent).add_child(diag_host);
            let notices: Vec<String> = state.diagnostics.iter().take(6).cloned().collect();
            commands.queue(move |world: &mut World| {
                if world.get_entity(diag_host).is_ok() {
                    for message in notices {
                        spawn_inline_notice(
                            world,
                            diag_host,
                            InlineNoticeSpec {
                                severity: NoticeSeverity::Error,
                                title: None,
                                message,
                            },
                        );
                    }
                }
            });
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
                on(on_ui_draft_input_changed)
            ]
        })
        .id();
    init_seeded_input(commands, filter_box, filter_seed);
    commands.entity(insp_ent).add_child(filter_box);

    if tex_candidates.is_empty() {
        return;
    }

    let current_tex = match node.kind {
        UiWidgetKind::Button => node
            .button_image
            .as_ref()
            .and_then(|p| p.literal.as_deref()),
        _ => node.content_literal.as_deref(),
    };
    let items: Vec<QuickPickItem> = tex_candidates
        .into_iter()
        .map(|tid| QuickPickItem {
            value: tid.to_string(),
            label: tid.to_string(),
            badge: (current_tex == Some(tid)).then(|| "active".into()),
        })
        .collect();
    let pick_host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            ..default()
        })
        .id();
    commands.entity(insp_ent).add_child(pick_host);
    commands.queue(move |world: &mut World| {
        if world.get_entity(pick_host).is_ok() {
            let group = spawn_quick_pick_chips(world, pick_host, &items);
            world.entity_mut(group).observe(on_quick_texture_activated);
        }
    });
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

fn autocomplete_for_ui_field(kind: UiFieldKind) -> Option<AutocompleteContext> {
    match kind {
        UiFieldKind::ButtonImage | UiFieldKind::HoveredButtonImage => {
            Some(AutocompleteContext::Background)
        }
        UiFieldKind::OnClickSfxTrack | UiFieldKind::OnClickBgmTrack => {
            Some(AutocompleteContext::Audio)
        }
        UiFieldKind::Content
        | UiFieldKind::Visible
        | UiFieldKind::Enabled
        | UiFieldKind::OnClick
        | UiFieldKind::OnClickProfileVal
        | UiFieldKind::OnClickOpenProps
        | UiFieldKind::OnClickCloseVal
        | UiFieldKind::OnClickStateVal => Some(AutocompleteContext::HksCode),
        _ => None,
    }
}

/// Synchronously initializes the `EditableText` buffer and attaches `FieldSync` on a newly
/// spawned `@FeathersTextInputContainer`'s inner input child, avoiding next-frame `SelectAll+Insert`
/// flashes and zeroing out spurious seed/caret `TextEditChange` notifications.
pub(super) fn init_seeded_input(commands: &mut Commands, container: Entity, seed: String) {
    commands.queue(move |world: &mut World| {
        let Some(children) = world.get::<Children>(container).map(|c| c.to_vec()) else {
            return;
        };
        for child in children {
            if let Some(mut editable) = world.get_mut::<EditableText>(child) {
                editable.pending_edits.clear();
                editable.pending_paste = None;
                editable.editor_mut().set_text(&seed);
                world.entity_mut(child).insert(FieldSync {
                    last_committed: seed.clone(),
                    pending_seed: None,
                });
            }
        }
    });
}

pub(super) fn spawn_single_field_row(
    commands: &mut Commands,
    label: &str,
    kind: UiFieldKind,
    seed: String,
) -> Entity {
    spawn_validated_field_row(commands, label, kind, seed, ValidationState::Valid)
}

pub(super) fn spawn_validated_field_row(
    commands: &mut Commands,
    label: &str,
    kind: UiFieldKind,
    seed: String,
    validation: ValidationState,
) -> Entity {
    let lbl = label.to_string();
    let host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            ..default()
        })
        .id();
    let input_container = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                width: percent(100),
                height: px(25),
                align_items: AlignItems::Center,
            }
            Children [
                @FeathersTextInput
                UiFieldInput({kind})
                on(on_ui_field_changed)
            ]
        })
        .id();
    init_seeded_input(commands, input_container, seed);
    let auto_ctx = autocomplete_for_ui_field(kind);
    commands.queue(move |world: &mut World| {
        if world.get_entity(host).is_ok() && world.get_entity(input_container).is_ok() {
            if let Some(ctx) = auto_ctx
                && let Some(children) = world.get::<Children>(input_container).map(|c| c.to_vec())
            {
                for child in children {
                    if world.get::<UiFieldInput>(child).is_some() {
                        world.entity_mut(child).insert(ctx);
                    }
                }
            }
            let row = spawn_form_row(
                world,
                host,
                &lbl,
                FormRowLayout::Vertical,
                None,
                false,
                &validation,
            );
            world.entity_mut(row.control).add_child(input_container);
        }
    });
    host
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
