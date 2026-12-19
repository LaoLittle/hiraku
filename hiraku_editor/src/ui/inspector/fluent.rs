use super::apply::{
    on_field_text_changed, on_fluent_duration_unit_toggle, on_fluent_point_kind_toggle,
};
use super::operations::on_split_deferred_await_press;
use super::pickers::{default_expr_for_kind, infer_actor_character_id, on_dropdown_trigger_press};
use super::schema::{
    rgba_channel_spec, spawn_audio_volume_target_chips, spawn_dropdown_trigger_row,
    spawn_rgba_swatch_editor, spawn_text_field,
};
use super::state::{
    ActivateFluentPropertyBtn, DropdownTarget, DropdownTrigger, FieldBinding,
    FluentDurationBinding, FluentDurationUnitToggleBtn, FluentFamilySwitchChip, FluentFieldBinding,
    FluentPointAxisBinding, FluentPointKindToggleBtn, InitialFieldValue, InspectorState,
    RemoveFluentModifierBtn, SetFluentExclusiveGroupBtn, SplitDeferredAwaitBtn,
    SwapFluentModifiersBtn,
};
use crate::icons;
use crate::icons::Icon;
use crate::layout::Tooltip;
use crate::model::command_list::promote_to_fluent_call;
use crate::model::{
    CommandFields, EditorProject, FluentModifierCall, default_fluent_method_args_with,
    fluent_family_alternatives, parse_duration_expr, parse_point_expr, script_handles_for_type,
    story_fluent_schema,
};
use crate::theme::colors;
use crate::ui::autocomplete::AutocompleteContext;
use bevy::feathers::constants::{fonts, size};
use bevy::feathers::controls::{FeathersTextInput, FeathersTextInputContainer};
use bevy::feathers::font_styles::InheritableFont;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;
use hiraku_engine::authoring::{
    AssetHint, FluentCardinality, FluentMethodSchema, FluentParamKind, FluentParamSchema,
};

/// Resolves the active fluent builder type at the insertion point (stopping before any trailing
/// `.await()` / `.commit()` terminal call so `+ Add Property` works on awaited commands too).
pub(super) fn fluent_insertion_builder(fields: &CommandFields) -> Option<String> {
    let fluent = promote_to_fluent_call(fields)?;
    let CommandFields::FluentCall {
        builder_type,
        modifiers,
        ..
    } = fluent
    else {
        return None;
    };
    let schema = story_fluent_schema();
    let mut cur = builder_type.as_str();
    let mut pre_terminal = cur;
    for (idx, m) in modifiers.iter().enumerate() {
        let is_trailing_terminal =
            idx + 1 == modifiers.len() && matches!(m.method.as_str(), "await" | "commit");
        if is_trailing_terminal {
            pre_terminal = cur;
            break;
        }
        if let Some(ms) = schema
            .builder(cur)
            .and_then(|b| b.methods.iter().find(|entry| entry.name == m.method))
        {
            cur = ms.return_type.as_str();
            pre_terminal = cur;
        } else {
            break;
        }
    }
    schema.builder(pre_terminal).map(|b| b.type_name.clone())
}

pub(super) fn spawn_add_fluent_property_button(commands: &mut Commands, parent: Entity, current_builder: String) {
    let add_target = DropdownTarget::AddFluentModifier { current_builder };
    let add_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                column_gap: px(6),
                padding: UiRect::axes(px(8), px(5)),
                margin: UiRect::top(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            DropdownTrigger {
                target: {add_target},
            }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_dropdown_trigger_press)
            Children [
                @{icons::icon(Icon::Plus, 12.0, colors::TEXT_PRIMARY)}
                Pickable::IGNORE
                --
                Text("Add Property")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
                --
                @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_MUTED)}
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(add_btn);
}

pub(super) fn fluent_group_rank(group: &str) -> u16 {
    match group {
        "Character" => 10,
        "Transform" => 20,
        "Appearance" => 30,
        "Audio" => 40,
        "Playback" => 45,
        "Timing" => 50,
        "Motion" => 60,
        "Options" => 70,
        "Properties" => 80,
        "Actions" => 90,
        _ => 100,
    }
}

pub(super) fn fluent_property_display_label(ms: &FluentMethodSchema) -> String {
    if !ms.property.label.is_empty() {
        ms.property.label.to_string()
    } else {
        let mut chars = ms.name.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => String::new(),
        }
    }
}

fn fluent_exclusive_group_label(group_key: &str) -> String {
    match group_key {
        "visibility" => "Visibility".to_string(),
        "transition" => "Transition".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => "Mode".to_string(),
            }
        }
    }
}

pub(super) fn default_fluent_method_args(
    ms: &FluentMethodSchema,
    project: &EditorProject,
    actor_hint: Option<&str>,
) -> Vec<String> {
    default_fluent_method_args_with(ms, |kind| default_expr_for_kind(kind, project, actor_hint))
}

/// Inserts a new fluent modifier cleanly:
/// - `OrderedList` methods (e.g. `.pose(...)`) are grouped right after the last existing call
///   of the same method so consecutive poses stay contiguous in `.hks`.
/// - Other non-terminal modifiers are inserted right before any trailing `.await()` / `.commit()`.
pub(super) fn insert_fluent_modifier_smart(
    modifiers: &mut Vec<FluentModifierCall>,
    new_mod: FluentModifierCall,
    is_ordered_list: bool,
) {
    if is_ordered_list
        && let Some(last_same) = modifiers.iter().rposition(|m| m.method == new_mod.method)
    {
        modifiers.insert(last_same + 1, new_mod);
        return;
    }
    let insert_before_terminal = !matches!(new_mod.method.as_str(), "await" | "commit")
        && modifiers
            .last()
            .is_some_and(|m| matches!(m.method.as_str(), "await" | "commit"));
    if insert_before_terminal {
        let pos = modifiers.len() - 1;
        modifiers.insert(pos, new_mod);
    } else {
        modifiers.push(new_mod);
    }
}

pub(super) fn swap_fluent_modifiers(modifiers: &mut [FluentModifierCall], a: usize, b: usize) -> bool {
    if a < modifiers.len() && b < modifiers.len() && a != b {
        modifiers.swap(a, b);
        true
    } else {
        false
    }
}

pub(super) fn set_fluent_exclusive_group_modifier(
    modifiers: &mut Vec<FluentModifierCall>,
    group_methods: &[String],
    replacement: Option<FluentModifierCall>,
) {
    let first_pos = modifiers
        .iter()
        .position(|m| group_methods.iter().any(|g| g == &m.method));
    modifiers.retain(|m| !group_methods.iter().any(|g| g == &m.method));
    if let Some(new_mod) = replacement {
        if let Some(pos) = first_pos {
            let clamped = pos.min(modifiers.len());
            modifiers.insert(clamped, new_mod);
        } else {
            insert_fluent_modifier_smart(modifiers, new_mod, false);
        }
    }
}

fn spawn_fluent_group_header(commands: &mut Commands, parent: Entity, title: &str) {
    let hdr = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                margin: UiRect::top(px(6)),
                padding: UiRect::bottom(px(2)),
                border: UiRect::bottom(px(1)),
            }
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.55))
            Children [
                Text({title.to_ascii_uppercase()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(parent).add_child(hdr);
}

fn spawn_fluent_reset_button(commands: &mut Commands, mod_idx: usize) -> Entity {
    commands
        .spawn_scene(bsn! {
            Node {
                height: px(25),
                width: px(22),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::NONE})
            RemoveFluentModifierBtn(mod_idx)
            Tooltip("Reset to default")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_remove_fluent_modifier)
            Children [
                @{icons::icon(Icon::RotateCcw, 11.0, colors::TEXT_MUTED)}
                Pickable::IGNORE
            ]
        })
        .id()
}

fn spawn_ghost_fluent_property_row(
    commands: &mut Commands,
    parent: Entity,
    builder_type: &str,
    ms: &FluentMethodSchema,
) {
    let label = fluent_property_display_label(ms);
    let placeholder = if ms.params.is_empty() {
        "off".to_string()
    } else if ms.params.len() == 1 {
        match &ms.params[0].kind {
            FluentParamKind::Duration => "default (0s)".to_string(),
            FluentParamKind::Bool => "default (false)".to_string(),
            FluentParamKind::Float => "default".to_string(),
            FluentParamKind::Int => "default (0)".to_string(),
            _ => "default".to_string(),
        }
    } else {
        "default".to_string()
    };
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::FIELD_UNASSIGNED_TEXT})
                ]
                --
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    height: px(25),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(8)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::WORKSPACE_BG.with_alpha(0.55)})
                BorderColor::all(colors::FIELD_UNASSIGNED_BORDER)
                ActivateFluentPropertyBtn {
                    builder_type: {builder_type.to_string()},
                    method: {ms.name.clone()},
                }
                Tooltip("Set property override")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_activate_fluent_property)
                Children [
                    Text({placeholder})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::FIELD_UNASSIGNED_TEXT})
                    Pickable::IGNORE
                    --
                    @{icons::icon(Icon::Plus, 11.0, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            ]
        })
        .id();
    commands.entity(parent).add_child(row);
}

#[allow(clippy::too_many_arguments)]
fn spawn_fluent_ordered_list_widget(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    builder_type: &str,
    ms: &FluentMethodSchema,
    entries: &[(usize, &FluentModifierCall)],
) {
    let label = fluent_property_display_label(ms);
    let is_empty = entries.is_empty();
    let header_title = format!("{label} ({})", entries.len());
    let add_target = DropdownTarget::AddFluentListItem {
        builder_type: builder_type.to_string(),
        method: ms.name.clone(),
    };
    let card_border = if is_empty {
        colors::PANEL_BORDER.with_alpha(0.7)
    } else {
        colors::FIELD_ASSIGNED_BORDER
    };
    let title_color = if is_empty {
        colors::TEXT_MUTED
    } else {
        colors::TEXT_PRIMARY
    };

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(6)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::WORKSPACE_BG.with_alpha(0.6)})
            BorderColor::all(card_border)
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Text({header_title})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({title_color})
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(3),
                        padding: UiRect::axes(px(7), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    DropdownTrigger { target: {add_target} }
                    Tooltip("Add item to list")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_dropdown_trigger_press)
                    Children [
                        @{icons::icon(Icon::Plus, 10.5, colors::TEXT_PRIMARY)}
                        Pickable::IGNORE
                        --
                        Text("Add")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                ]
            ]
        })
        .id();

    if entries.is_empty() {
        let hint = commands
            .spawn_scene(bsn! {
                Text("Default basis — click + Add to stack poses")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(card).add_child(hint);
    } else {
        let param0 = ms.params.first().cloned().unwrap_or(FluentParamSchema {
            name: String::new(),
            kind: FluentParamKind::Any,
            optional: false,
            nullable: false,
        });
        let has_dropdown = match &param0.kind {
            FluentParamKind::Enum { .. }
            | FluentParamKind::Bool
            | FluentParamKind::Handle { .. } => true,
            FluentParamKind::String { asset_hint } => !matches!(asset_hint, AssetHint::None),
            _ => false,
        };
        for (list_idx, &(mod_idx, m)) in entries.iter().enumerate() {
            let val = m.args.first().map(String::as_str).unwrap_or("");
            let input_entity = commands
                .spawn_scene(bsn! {
                    @FeathersTextInput
                    FluentFieldBinding { mod_index: {Some(mod_idx)}, arg_index: 0 }
                    InitialFieldValue({val.to_string()})
                    InheritableFont {
                        font: fonts::MONO,
                        font_size: size::COMPACT_FONT,
                    }
                    AutocompleteContext::HksCode
                    on(on_field_text_changed)
                })
                .id();
            let input_box = commands
                .spawn_scene(bsn! {
                    @FeathersTextInputContainer
                    Node {
                        flex_grow: 1.0,
                        min_width: px(0),
                        min_height: px(24),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
                })
                .id();
            commands.entity(input_box).add_child(input_entity);

            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        Node {
                            width: px(18),
                            flex_shrink: 0.0,
                            justify_content: JustifyContent::Center,
                        }
                        Children [
                            Text({format!("{}.", list_idx + 1)})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                        ]
                    ]
                })
                .id();
            commands.entity(row).add_child(input_box);

            if has_dropdown {
                let drop_btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            height: px(24),
                            padding: UiRect::horizontal(px(5)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        DropdownTrigger {
                            target: {DropdownTarget::FluentModifierArg { mod_index: mod_idx, arg_index: 0 }},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_dropdown_trigger_press)
                        Children [
                            @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_PRIMARY)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(row).add_child(drop_btn);
            }

            if entries.len() > 1 {
                if list_idx > 0 {
                    let prev_mod_idx = entries[list_idx - 1].0;
                    let up_btn = commands
                        .spawn_scene(bsn! {
                            Node {
                                height: px(24),
                                width: px(20),
                                flex_shrink: 0.0,
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({Color::NONE})
                            SwapFluentModifiersBtn { a: {mod_idx}, b: {prev_mod_idx} }
                            Tooltip("Move up")
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_swap_fluent_modifiers)
                            Children [
                                @{icons::icon(Icon::ChevronUp, 11.0, colors::TEXT_MUTED)}
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(row).add_child(up_btn);
                }
                if list_idx + 1 < entries.len() {
                    let next_mod_idx = entries[list_idx + 1].0;
                    let down_btn = commands
                        .spawn_scene(bsn! {
                            Node {
                                height: px(24),
                                width: px(20),
                                flex_shrink: 0.0,
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({Color::NONE})
                            SwapFluentModifiersBtn { a: {mod_idx}, b: {next_mod_idx} }
                            Tooltip("Move down")
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_swap_fluent_modifiers)
                            Children [
                                @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_MUTED)}
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(row).add_child(down_btn);
                }
            }

            let del_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        height: px(24),
                        width: px(20),
                        flex_shrink: 0.0,
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({Color::NONE})
                    RemoveFluentModifierBtn(mod_idx)
                    Tooltip("Remove")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_remove_fluent_modifier)
                    Children [
                        @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(row).add_child(del_btn);
            commands.entity(card).add_child(row);

            // If this list item ever has extra trailing arguments, still render them losslessly.
            for (arg_idx, extra_val) in m.args.iter().enumerate().skip(1) {
                let p_schema = ms.params.get(arg_idx).cloned().unwrap_or(FluentParamSchema {
                    name: String::new(),
                    kind: FluentParamKind::Any,
                    optional: false,
                    nullable: false,
                });
                let arg_lbl = fluent_param_label(arg_idx, &p_schema, false);
                spawn_fluent_param_control(
                    commands,
                    card,
                    project,
                    &arg_lbl,
                    &p_schema,
                    extra_val,
                    FluentFieldBinding {
                        mod_index: Some(mod_idx),
                        arg_index: arg_idx,
                    },
                    DropdownTarget::FluentModifierArg {
                        mod_index: mod_idx,
                        arg_index: arg_idx,
                    },
                );
            }
        }
    }

    commands.entity(parent).add_child(card);
}

#[allow(clippy::too_many_arguments)]
fn spawn_fluent_exclusive_group_widget(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    builder_type: &str,
    group_key: &str,
    group_methods: &[&FluentMethodSchema],
    active: Option<(usize, &FluentModifierCall, &FluentMethodSchema)>,
) {
    let all_names: Vec<String> = group_methods.iter().map(|m| m.name.clone()).collect();
    let label = fluent_exclusive_group_label(group_key);

    let pills_row = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: px(4),
                row_gap: px(4),
            }
        })
        .id();

    let is_none = active.is_none();
    let none_pill = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(8), px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({if is_none { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
            BorderColor::all(if is_none { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
            SetFluentExclusiveGroupBtn {
                builder_type: {builder_type.to_string()},
                group_methods: {all_names.clone()},
                selected_method: None,
            }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_set_fluent_exclusive_group)
            Children [
                Text("Default")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({if is_none { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(pills_row).add_child(none_pill);

    for ms in group_methods {
        let is_selected = active.is_some_and(|(_, m, _)| m.method == ms.name);
        let pill_label = fluent_property_display_label(ms);
        let pill = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(8), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if is_selected { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if is_selected { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                SetFluentExclusiveGroupBtn {
                    builder_type: {builder_type.to_string()},
                    group_methods: {all_names.clone()},
                    selected_method: {Some(ms.name.clone())},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_set_fluent_exclusive_group)
                Children [
                    Text({pill_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({if is_selected { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(pills_row).add_child(pill);
    }

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if is_none { colors::FIELD_UNASSIGNED_TEXT } else { colors::TEXT_PRIMARY }})
                ]
            ]
        })
        .id();
    commands.entity(row).add_child(pills_row);
    commands.entity(parent).add_child(row);

    if let Some((mod_idx, m, ms)) = active {
        for (arg_idx, val) in m.args.iter().enumerate() {
            let p_schema = ms.params.get(arg_idx).cloned().unwrap_or(FluentParamSchema {
                name: String::new(),
                kind: FluentParamKind::Any,
                optional: false,
                nullable: false,
            });
            let arg_lbl = fluent_param_label(arg_idx, &p_schema, m.args.len() == 1);
            spawn_fluent_param_control(
                commands,
                parent,
                project,
                &arg_lbl,
                &p_schema,
                val,
                FluentFieldBinding {
                    mod_index: Some(mod_idx),
                    arg_index: arg_idx,
                },
                DropdownTarget::FluentModifierArg {
                    mod_index: mod_idx,
                    arg_index: arg_idx,
                },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_active_fluent_modifier(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    mod_idx: usize,
    m: &FluentModifierCall,
    method_schema: Option<&FluentMethodSchema>,
) {
    let display_label = method_schema
        .map(fluent_property_display_label)
        .unwrap_or_else(|| format!(".{}", m.method));

    // Compact single-row property for 1-arg methods: `Label [control] [↺]`
    if m.args.len() == 1 {
        let param_schema = method_schema
            .and_then(|ms| ms.params.first())
            .cloned()
            .unwrap_or(FluentParamSchema {
                name: String::new(),
                kind: FluentParamKind::Any,
                optional: false,
                nullable: false,
            });
        let row = spawn_fluent_param_control(
            commands,
            parent,
            project,
            &display_label,
            &param_schema,
            &m.args[0],
            FluentFieldBinding {
                mod_index: Some(mod_idx),
                arg_index: 0,
            },
            DropdownTarget::FluentModifierArg {
                mod_index: mod_idx,
                arg_index: 0,
            },
        );
        let reset_btn = spawn_fluent_reset_button(commands, mod_idx);
        commands.entity(row).add_child(reset_btn);
        return;
    }

    // Zero-arg flag or multi-arg property: clean header + indented argument controls.
    let mod_header = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(6), px(3)),
                margin: UiRect::top(px(2)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            Children [
                Text({if m.args.is_empty() { format!("{display_label} (active)") } else { display_label }})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
            ]
        })
        .id();
    let reset_btn = spawn_fluent_reset_button(commands, mod_idx);
    commands.entity(mod_header).add_child(reset_btn);
    commands.entity(parent).add_child(mod_header);

    if let Some(spec) = rgba_channel_spec(&m.method, &m.args) {
        spawn_rgba_swatch_editor(commands, parent, Some(mod_idx), spec, &m.args);
    }

    for (arg_idx, val) in m.args.iter().enumerate() {
        let param_schema = method_schema
            .and_then(|ms| ms.params.get(arg_idx))
            .cloned()
            .unwrap_or(FluentParamSchema {
                name: String::new(),
                kind: FluentParamKind::Any,
                optional: false,
                nullable: false,
            });
        let lbl = fluent_param_label(arg_idx, &param_schema, m.args.len() == 1);
        spawn_fluent_param_control(
            commands,
            parent,
            project,
            &lbl,
            &param_schema,
            val,
            FluentFieldBinding {
                mod_index: Some(mod_idx),
                arg_index: arg_idx,
            },
            DropdownTarget::FluentModifierArg {
                mod_index: mod_idx,
                arg_index: arg_idx,
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_fluent_call_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    _cmd_id: usize,
    root_callee: &str,
    receiver_is_var: bool,
    builder_type: &str,
    root_args: &[String],
    modifiers: &[FluentModifierCall],
    handle_name: &str,
) {
    let schema = story_fluent_schema();
    let root_kind = if receiver_is_var {
        format!("{builder_type} Handle")
    } else {
        format!("Fluent Call · {builder_type}")
    };
    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(8), px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({root_callee.to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(12.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                --
                Text({root_kind})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(parent).add_child(card);

    if receiver_is_var
        && let Some(doc) = project.active_doc()
    {
        let cur_line = project
            .selected_command
            .and_then(|id| doc.commands.iter().find(|c| c.id == id))
            .map(|c| c.line);
        let handles = script_handles_for_type(&doc.source, builder_type, cur_line);
        if handles.len() > 1 || (!handles.is_empty() && !handles.iter().any(|h| h == root_callee)) {
            spawn_dropdown_trigger_row(
                commands,
                parent,
                "Target Handle",
                root_callee,
                &format!("Pick {builder_type} handle..."),
                DropdownTarget::FluentReceiverHandle {
                    builder_type: builder_type.to_string(),
                },
            );
        }
    }

    let family_alts = fluent_family_alternatives(root_callee, receiver_is_var, builder_type);
    if !family_alts.is_empty() {
        let active_key = if receiver_is_var {
            modifiers.first().map(|m| m.method.as_str()).unwrap_or("")
        } else {
            root_callee
        };
        spawn_fluent_family_switcher(commands, parent, family_alts, active_key, receiver_is_var);
    }

    if !receiver_is_var
        && let Some(ctor) = schema.constructor(root_callee)
    {
        if let Some(spec) = rgba_channel_spec(root_callee, root_args) {
            spawn_rgba_swatch_editor(commands, parent, None, spec, root_args);
        }
        for (idx, param) in ctor.params.iter().enumerate() {
            let Some(val) = root_args.get(idx) else {
                continue;
            };
            let lbl = fluent_param_label(idx, param, ctor.params.len() == 1);
            spawn_fluent_param_control(
                commands,
                parent,
                project,
                &lbl,
                param,
                val,
                FluentFieldBinding {
                    mod_index: None,
                    arg_index: idx,
                },
                DropdownTarget::FluentRootArg { arg_index: idx },
            );
            if root_callee == "ui.mount" && idx == 0 {
                spawn_dropdown_trigger_row(
                    commands,
                    parent,
                    "UI Target",
                    val,
                    "Pick @ui screen or role...",
                    DropdownTarget::FluentRootArg { arg_index: 0 },
                );
            } else if root_callee == "audio.volume" && idx == 0 {
                spawn_audio_volume_target_chips(commands, parent, val);
            }
        }
    }

    // Partition modifiers into builder stages (most commands have 1 stage; e.g. `SfxBuilder -> NamedSfxBuilder`
    // cleanly gets 2 stages so properties stay scoped to their owning builder).
    struct BuilderStage<'a> {
        builder_name: &'a str,
        items: Vec<(usize, &'a FluentModifierCall, Option<&'a FluentMethodSchema>)>,
    }
    let mut stages: Vec<BuilderStage<'_>> = vec![BuilderStage {
        builder_name: builder_type,
        items: Vec::new(),
    }];
    let mut cur_builder = builder_type;
    let mut pre_terminal_builder = builder_type;

    for (mod_idx, m) in modifiers.iter().enumerate() {
        let is_trailing_terminal =
            mod_idx + 1 == modifiers.len() && matches!(m.method.as_str(), "await" | "commit");
        let method_schema = schema
            .builder(cur_builder)
            .and_then(|b| b.methods.iter().find(|entry| entry.name == m.method));
        if is_trailing_terminal {
            pre_terminal_builder = cur_builder;
            if let Some(ms) = method_schema {
                cur_builder = ms.return_type.as_str();
            }
            // Trailing `.await()` / `.commit()` is already represented by execution mode controls.
            continue;
        }
        stages
            .last_mut()
            .expect("stages is non-empty")
            .items
            .push((mod_idx, m, method_schema));

        if let Some(ms) = method_schema {
            let next_builder = ms.return_type.as_str();
            if next_builder != cur_builder && schema.builder(next_builder).is_some() {
                cur_builder = next_builder;
                pre_terminal_builder = cur_builder;
                stages.push(BuilderStage {
                    builder_name: cur_builder,
                    items: Vec::new(),
                });
            } else {
                cur_builder = next_builder;
                pre_terminal_builder = cur_builder;
            }
        }
    }

    // Render each builder stage in clean grouped property-centric form.
    for stage in &stages {
        let Some(builder_schema) = schema.builder(stage.builder_name) else {
            for &(mod_idx, m, ms) in &stage.items {
                spawn_active_fluent_modifier(commands, parent, project, mod_idx, m, ms);
            }
            continue;
        };

        let mut singletons: std::collections::HashMap<&str, (usize, &FluentModifierCall, &FluentMethodSchema)> =
            std::collections::HashMap::new();
        let mut ordered_lists: std::collections::HashMap<&str, Vec<(usize, &FluentModifierCall)>> =
            std::collections::HashMap::new();
        let mut exclusive_active: std::collections::HashMap<&str, (usize, &FluentModifierCall, &FluentMethodSchema)> =
            std::collections::HashMap::new();
        let mut extra_sequential: Vec<(usize, &FluentModifierCall, Option<&FluentMethodSchema>)> =
            Vec::new();

        for &(mod_idx, m, ms_opt) in &stage.items {
            let Some(ms) = ms_opt else {
                extra_sequential.push((mod_idx, m, None));
                continue;
            };
            match ms.property.cardinality {
                FluentCardinality::Singleton => {
                    if !singletons.contains_key(ms.name.as_str()) {
                        singletons.insert(ms.name.as_str(), (mod_idx, m, ms));
                    } else {
                        // Preserve hand-written duplicate calls losslessly.
                        extra_sequential.push((mod_idx, m, Some(ms)));
                    }
                }
                FluentCardinality::OrderedList => {
                    ordered_lists
                        .entry(ms.name.as_str())
                        .or_default()
                        .push((mod_idx, m));
                }
                FluentCardinality::ExclusiveGroup(gk) => {
                    if !exclusive_active.contains_key(gk) {
                        exclusive_active.insert(gk, (mod_idx, m, ms));
                    } else {
                        extra_sequential.push((mod_idx, m, Some(ms)));
                    }
                }
                FluentCardinality::Sequential => {
                    extra_sequential.push((mod_idx, m, Some(ms)));
                }
            }
        }

        // Collect all renderable property slots for this stage (pinned + active).
        enum StageEntry<'a> {
            ActiveSingleton {
                mod_idx: usize,
                m: &'a FluentModifierCall,
                ms: &'a FluentMethodSchema,
            },
            GhostSingleton {
                ms: &'a FluentMethodSchema,
            },
            OrderedList {
                ms: &'a FluentMethodSchema,
                entries: Vec<(usize, &'a FluentModifierCall)>,
            },
            ExclusiveGroup {
                group_key: &'static str,
                methods: Vec<&'a FluentMethodSchema>,
                active: Option<(usize, &'a FluentModifierCall, &'a FluentMethodSchema)>,
            },
            Sequential {
                mod_idx: usize,
                m: &'a FluentModifierCall,
                ms: Option<&'a FluentMethodSchema>,
            },
        }

        let mut planned: Vec<(&'static str, u16, String, StageEntry<'_>)> = Vec::new();
        let mut seen_exclusive: std::collections::HashSet<&'static str> =
            std::collections::HashSet::new();

        for ms in &builder_schema.methods {
            if matches!(ms.name.as_str(), "await" | "commit") {
                continue;
            }
            match ms.property.cardinality {
                FluentCardinality::Singleton => {
                    if let Some(&(mod_idx, m, m_schema)) = singletons.get(ms.name.as_str()) {
                        planned.push((
                            ms.property.group,
                            ms.property.order,
                            ms.name.clone(),
                            StageEntry::ActiveSingleton {
                                mod_idx,
                                m,
                                ms: m_schema,
                            },
                        ));
                    } else if ms.property.pinned {
                        planned.push((
                            ms.property.group,
                            ms.property.order,
                            ms.name.clone(),
                            StageEntry::GhostSingleton { ms },
                        ));
                    }
                }
                FluentCardinality::OrderedList => {
                    let entries = ordered_lists.remove(ms.name.as_str()).unwrap_or_default();
                    if ms.property.pinned || !entries.is_empty() {
                        planned.push((
                            ms.property.group,
                            ms.property.order,
                            ms.name.clone(),
                            StageEntry::OrderedList { ms, entries },
                        ));
                    }
                }
                FluentCardinality::ExclusiveGroup(gk) => {
                    if !seen_exclusive.insert(gk) {
                        continue;
                    }
                    let mut group_methods: Vec<&FluentMethodSchema> = builder_schema
                        .methods
                        .iter()
                        .filter(|entry| {
                            entry.property.cardinality == FluentCardinality::ExclusiveGroup(gk)
                        })
                        .collect();
                    group_methods.sort_by_key(|m| (m.property.order, m.name.as_str()));
                    let active = exclusive_active.get(gk).copied();
                    let any_pinned = group_methods.iter().any(|m| m.property.pinned);
                    if active.is_some() || any_pinned || gk == "visibility" {
                        let first_order = group_methods
                            .first()
                            .map(|m| m.property.order)
                            .unwrap_or(50);
                        let first_group = group_methods
                            .first()
                            .map(|m| m.property.group)
                            .unwrap_or("Properties");
                        planned.push((
                            first_group,
                            first_order,
                            gk.to_string(),
                            StageEntry::ExclusiveGroup {
                                group_key: gk,
                                methods: group_methods,
                                active,
                            },
                        ));
                    }
                }
                FluentCardinality::Sequential => {}
            }
        }

        for (mod_idx, m, ms) in extra_sequential {
            let grp = ms.map(|s| s.property.group).unwrap_or("Properties");
            let ord = ms.map(|s| s.property.order).unwrap_or(600);
            planned.push((
                grp,
                ord,
                format!("{:04}_{}", mod_idx, m.method),
                StageEntry::Sequential { mod_idx, m, ms },
            ));
        }

        planned.sort_by(|a, b| {
            (fluent_group_rank(a.0), a.1, a.2.as_str())
                .cmp(&(fluent_group_rank(b.0), b.1, b.2.as_str()))
        });

        let mut current_group: Option<&str> = None;
        for (group, _, _, entry) in planned {
            if current_group != Some(group) {
                spawn_fluent_group_header(commands, parent, group);
                current_group = Some(group);
            }
            match entry {
                StageEntry::ActiveSingleton { mod_idx, m, ms } => {
                    spawn_active_fluent_modifier(commands, parent, project, mod_idx, m, Some(ms));
                }
                StageEntry::GhostSingleton { ms } => {
                    spawn_ghost_fluent_property_row(commands, parent, stage.builder_name, ms);
                }
                StageEntry::OrderedList { ms, entries } => {
                    spawn_fluent_ordered_list_widget(
                        commands,
                        parent,
                        project,
                        stage.builder_name,
                        ms,
                        &entries,
                    );
                }
                StageEntry::ExclusiveGroup {
                    group_key,
                    methods,
                    active,
                } => {
                    spawn_fluent_exclusive_group_widget(
                        commands,
                        parent,
                        project,
                        stage.builder_name,
                        group_key,
                        &methods,
                        active,
                    );
                }
                StageEntry::Sequential { mod_idx, m, ms } => {
                    spawn_active_fluent_modifier(commands, parent, project, mod_idx, m, ms);
                }
            }
        }
    }

    let add_builder = if schema.builder(cur_builder).is_some() {
        Some(cur_builder)
    } else if schema.builder(pre_terminal_builder).is_some() {
        Some(pre_terminal_builder)
    } else {
        None
    };
    if let Some(b_name) = add_builder {
        spawn_add_fluent_property_button(commands, parent, b_name.to_string());
    }

    // Optional Task Handle / Split Deferred Await controls for async-capable fluent operations
    if !handle_name.trim().is_empty() {
        spawn_text_field(commands, parent, "Task Handle", FieldBinding::TextA, handle_name);
    } else if cur_builder != "Unit" {
        let split_btn = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                SplitDeferredAwaitBtn
                Tooltip("Split to Deferred Await")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_split_deferred_await_press)
                Children [
                    @{icons::icon(Icon::Hourglass, 11.5, colors::CMD_AWAIT)}
                    --
                    Text("Wait Later (Split Await)")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(parent).add_child(split_btn);
    }
}

pub(super) fn fluent_param_label(index: usize, param: &FluentParamSchema, single: bool) -> String {
    if !param.name.trim().is_empty() {
        return param.name.clone();
    }
    match &param.kind {
        FluentParamKind::Enum { enum_names } if single => {
            enum_names.first().cloned().unwrap_or_else(|| "Enum".into())
        }
        FluentParamKind::Duration if single => "Duration".into(),
        FluentParamKind::Bool if single => "Enabled".into(),
        FluentParamKind::String { asset_hint } if single => match asset_hint {
            AssetHint::Texture => "Texture".into(),
            AssetHint::Character => "Character".into(),
            AssetHint::CharacterPose => "Pose".into(),
            AssetHint::CharacterMotion => "Motion".into(),
            AssetHint::Music => "Music".into(),
            AssetHint::Sfx => "SFX".into(),
            AssetHint::Voice => "Voice".into(),
            AssetHint::Script => "Script".into(),
            AssetHint::Stage => "Stage".into(),
            AssetHint::Movie => "Movie".into(),
            AssetHint::Effect => "Effect".into(),
            AssetHint::None => "Value".into(),
        },
        _ if single => "Value".into(),
        _ => format!("Arg {}", index + 1),
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_fluent_param_control(
    commands: &mut Commands,
    parent: Entity,
    _project: &EditorProject,
    label: &str,
    param: &FluentParamSchema,
    value: &str,
    binding: FluentFieldBinding,
    dropdown_target: DropdownTarget,
) -> Entity {
    // Typed `.pos(x, y)` / `.rel(x, y)` dual-axis numeric editor
    if let Some((pt_kind, x_str, y_str)) = parse_point_expr(value) {
        let kind_label = pt_kind.prefix().to_string();
        let x_input = commands
            .spawn_scene(bsn! {
                @FeathersTextInput
                FluentPointAxisBinding { mod_index: {binding.mod_index}, arg_index: {binding.arg_index}, is_y: false }
                InitialFieldValue({x_str})
                InheritableFont { font: fonts::MONO, font_size: size::COMPACT_FONT }
                on(on_field_text_changed)
            })
            .id();
        let x_box = commands
            .spawn_scene(bsn! {
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    min_height: px(25),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
            })
            .id();
        commands.entity(x_box).add_child(x_input);

        let y_input = commands
            .spawn_scene(bsn! {
                @FeathersTextInput
                FluentPointAxisBinding { mod_index: {binding.mod_index}, arg_index: {binding.arg_index}, is_y: true }
                InitialFieldValue({y_str})
                InheritableFont { font: fonts::MONO, font_size: size::COMPACT_FONT }
                on(on_field_text_changed)
            })
            .id();
        let y_box = commands
            .spawn_scene(bsn! {
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    min_height: px(25),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
            })
            .id();
        commands.entity(y_box).add_child(y_input);

        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    Node {
                        width: px(92),
                        flex_shrink: 0.0,
                        overflow: Overflow::clip(),
                    }
                    Children [
                        Text({label.to_string()})
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(11.0) }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    Node {
                        height: px(25),
                        padding: UiRect::horizontal(px(6)),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::TAB_ACTIVE_BG})
                    BorderColor::all(colors::TAB_ACTIVE_BORDER)
                    FluentPointKindToggleBtn { mod_index: {binding.mod_index}, arg_index: {binding.arg_index} }
                    Tooltip("Toggle .pos / .rel")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_fluent_point_kind_toggle)
                    Children [
                        Text({kind_label})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.5) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Text("X")
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(row).add_child(x_box);
        let y_lbl = commands
            .spawn_scene(bsn! {
                Text("Y")
                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(row).add_child(y_lbl);
        commands.entity(row).add_child(y_box);
        commands.entity(parent).add_child(row);
        return row;
    }

    // Typed Duration (`0.5s` / `500ms`) numeric + unit toggle editor
    if matches!(param.kind, FluentParamKind::Duration)
        && let Some((num_str, unit)) = parse_duration_expr(value)
    {
        let unit_label = unit.suffix().to_string();
        let dur_input = commands
            .spawn_scene(bsn! {
                @FeathersTextInput
                FluentDurationBinding { mod_index: {binding.mod_index}, arg_index: {binding.arg_index} }
                InitialFieldValue({num_str})
                InheritableFont { font: fonts::MONO, font_size: size::COMPACT_FONT }
                on(on_field_text_changed)
            })
            .id();
        let dur_box = commands
            .spawn_scene(bsn! {
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    min_height: px(25),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
            })
            .id();
        commands.entity(dur_box).add_child(dur_input);

        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Children [
                    Node {
                        width: px(92),
                        flex_shrink: 0.0,
                        overflow: Overflow::clip(),
                    }
                    Children [
                        Text({label.to_string()})
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(11.0) }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                ]
            })
            .id();
        commands.entity(row).add_child(dur_box);
        let unit_btn = commands
            .spawn_scene(bsn! {
                Node {
                    height: px(25),
                    min_width: px(34),
                    padding: UiRect::horizontal(px(6)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::TAB_ACTIVE_BG})
                BorderColor::all(colors::TAB_ACTIVE_BORDER)
                FluentDurationUnitToggleBtn { mod_index: {binding.mod_index}, arg_index: {binding.arg_index} }
                Tooltip("Toggle s / ms")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_fluent_duration_unit_toggle)
                Children [
                    Text({unit_label})
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.5) }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(unit_btn);
        commands.entity(parent).add_child(row);
        return row;
    }

    let input_entity = commands
        .spawn_scene(bsn! {
            @FeathersTextInput
            binding
            InitialFieldValue({value.to_string()})
            InheritableFont {
                font: fonts::MONO,
                font_size: size::COMPACT_FONT,
            }
            AutocompleteContext::HksCode
            on(on_field_text_changed)
        })
        .id();
    let assigned = !value.trim().is_empty();
    let container_entity = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                min_height: px(25),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BorderColor::all(if assigned { colors::FIELD_ASSIGNED_BORDER } else { colors::FIELD_UNASSIGNED_BORDER })
        })
        .id();
    commands.entity(container_entity).add_child(input_entity);

    let has_dropdown = match &param.kind {
        FluentParamKind::Enum { .. }
        | FluentParamKind::Bool
        | FluentParamKind::Handle { .. } => true,
        FluentParamKind::String { asset_hint } => !matches!(asset_hint, AssetHint::None),
        _ => false,
    };

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if assigned { colors::TEXT_PRIMARY } else { colors::FIELD_UNASSIGNED_TEXT }})
                ]
            ]
        })
        .id();
    commands.entity(row).add_child(container_entity);

    if has_dropdown {
        let drop_btn = commands
            .spawn_scene(bsn! {
                Node {
                    height: px(25),
                    padding: UiRect::horizontal(px(6)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                DropdownTrigger { target: {dropdown_target} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_dropdown_trigger_press)
                Children [
                    @{icons::icon(Icon::ChevronDown, 12.0, colors::TEXT_PRIMARY)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(drop_btn);
    }
    commands.entity(parent).add_child(row);
    row
}

fn on_remove_fluent_modifier(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveFluentModifierBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall { modifiers, .. }) = state.draft.as_mut() else {
        return;
    };
    if btn.0 < modifiers.len() {
        modifiers.remove(btn.0);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn on_activate_fluent_property(
    mut press: On<PointerPress>,
    q_btns: Query<&ActivateFluentPropertyBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let schema = story_fluent_schema();
    let Some(builder) = schema.builder(&btn.builder_type) else {
        return;
    };
    let Some(ms) = builder.methods.iter().find(|entry| entry.name == btn.method) else {
        return;
    };
    let Some(CommandFields::FluentCall {
        root_callee,
        receiver_is_var,
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let actor_hint = infer_actor_character_id(&project, root_callee, *receiver_is_var, root_args);
    let default_args = default_fluent_method_args(ms, &project, actor_hint.as_deref());
    let new_mod = FluentModifierCall {
        method: ms.name.clone(),
        args: default_args,
    };
    insert_fluent_modifier_smart(
        modifiers,
        new_mod,
        ms.property.cardinality == FluentCardinality::OrderedList,
    );
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

fn on_swap_fluent_modifiers(
    mut press: On<PointerPress>,
    q_btns: Query<&SwapFluentModifiersBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall { modifiers, .. }) = state.draft.as_mut() else {
        return;
    };
    if swap_fluent_modifiers(modifiers, btn.a, btn.b)
        && let Some(updated) = state.draft.clone()
    {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

fn on_set_fluent_exclusive_group(
    mut press: On<PointerPress>,
    q_btns: Query<&SetFluentExclusiveGroupBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let schema = story_fluent_schema();
    let Some(CommandFields::FluentCall {
        root_callee,
        receiver_is_var,
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let replacement = btn.selected_method.as_deref().and_then(|sel| {
        let builder = schema.builder(&btn.builder_type)?;
        let ms = builder.methods.iter().find(|entry| entry.name == sel)?;
        let actor_hint =
            infer_actor_character_id(&project, root_callee, *receiver_is_var, root_args);
        Some(FluentModifierCall {
            method: ms.name.clone(),
            args: default_fluent_method_args(ms, &project, actor_hint.as_deref()),
        })
    });
    set_fluent_exclusive_group_modifier(modifiers, &btn.group_methods, replacement);
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

fn spawn_fluent_family_switcher(
    commands: &mut Commands,
    parent: Entity,
    alternatives: &[(&str, &str)],
    active_key: &str,
    is_var_method: bool,
) {
    let bar = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
                padding: UiRect::vertical(px(2)),
            }
        })
        .id();
    for &(target, lbl) in alternatives {
        let active = active_key == target;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                FluentFamilySwitchChip {
                    target: {target.to_string()},
                    is_var_method: {is_var_method},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_fluent_family_switch_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(bar).add_child(chip);
    }
    commands.entity(parent).add_child(bar);
}

fn default_expr_for_fluent_param(
    param: &FluentParamSchema,
    callee: &str,
    project: &EditorProject,
) -> String {
    if param.nullable {
        return "null".to_string();
    }
    match (param.name.as_str(), &param.kind) {
        ("Width", FluentParamKind::Int) => "64".to_string(),
        ("Height", FluentParamKind::Int) => "64".to_string(),
        ("Width", FluentParamKind::Float) => "640".to_string(),
        ("Height", FluentParamKind::Float) => "360".to_string(),
        ("Red" | "Green" | "Blue" | "Alpha", FluentParamKind::Int) => "255".to_string(),
        ("Red" | "Green" | "Blue" | "Alpha", FluentParamKind::Float) => "1.0".to_string(),
        ("Interval", FluentParamKind::Duration) => "50ms".to_string(),
        ("ID", FluentParamKind::String { asset_hint: AssetHint::None }) => "\"pic1\"".to_string(),
        ("Name" | "Region", FluentParamKind::String { asset_hint: AssetHint::None })
            if callee.contains("Clip") || callee.contains("clip") =>
        {
            "\"clip1\"".to_string()
        }
        _ => default_expr_for_kind(&param.kind, project, None),
    }
}

pub(super) fn switch_fluent_family_call(
    draft: &mut CommandFields,
    target: &str,
    is_var_method: bool,
    project: &EditorProject,
) -> bool {
    let CommandFields::FluentCall {
        root_callee,
        receiver_is_var,
        builder_type,
        root_args,
        modifiers,
        ..
    } = draft
    else {
        return false;
    };
    let schema = story_fluent_schema();
    if is_var_method && *receiver_is_var {
        let Some(builder) = schema.builder(builder_type) else {
            return false;
        };
        let Some(ms) = builder.methods.iter().find(|m| m.name == target) else {
            return false;
        };
        let had_await = modifiers.last().is_some_and(|m| m.method == "await");
        let default_args = default_fluent_method_args(ms, project, None);
        modifiers.clear();
        modifiers.push(FluentModifierCall {
            method: ms.name.clone(),
            args: default_args,
        });
        if had_await
            && schema
                .builder(&ms.return_type)
                .is_some_and(|b| b.methods.iter().any(|m| m.name == "await"))
        {
            modifiers.push(FluentModifierCall {
                method: "await".to_string(),
                args: Vec::new(),
            });
        }
        return true;
    }

    let Some(new_ctor) = schema.constructor(target) else {
        return false;
    };
    let old_first = root_args.first().cloned();
    let old_ctor_first_kind = schema
        .constructor(root_callee)
        .and_then(|c| c.params.first())
        .map(|p| p.kind.clone());
    let mut next_args = Vec::new();
    for (idx, param) in new_ctor.params.iter().enumerate() {
        if param.optional {
            continue;
        }
        if idx == 0
            && let (Some(prev), Some(old_kind)) = (&old_first, &old_ctor_first_kind)
            && *old_kind == param.kind
        {
            next_args.push(prev.clone());
            continue;
        }
        next_args.push(default_expr_for_fluent_param(
            param,
            &new_ctor.callee,
            project,
        ));
    }
    *root_callee = new_ctor.callee.clone();
    *builder_type = new_ctor.builder_type.clone();
    *root_args = next_args;

    // Preserve modifiers that remain valid on the new builder (e.g. `.time`, `.easing`, `.await`).
    if let Some(new_builder) = schema.builder(builder_type) {
        modifiers.retain(|m| new_builder.methods.iter().any(|bm| bm.name == m.method));
    } else {
        modifiers.clear();
    }
    true
}

fn on_fluent_family_switch_press(
    mut press: On<PointerPress>,
    q_chips: Query<&FluentFamilySwitchChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(draft) = state.draft.as_mut()
        && switch_fluent_family_call(draft, &chip.target, chip.is_var_method, &project)
        && let Some(updated) = state.draft.clone()
    {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}
