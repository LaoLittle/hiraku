use super::apply::{
    on_audio_looped_chip_press, on_audio_stop_action_chip_press, on_audio_volume_target_chip_press,
    on_dialogue_mode_chip_press, on_field_bool_changed, on_field_text_changed,
    on_quick_pick_chip_press, on_rgba_preset_chip_press, on_toggle_dialogue_speaker_mode,
};
use super::pickers::on_dropdown_trigger_press;
use super::state::{
    AudioLoopedChip, AudioStopActionChip, AudioVolumeTargetChip, DialogueModeChip, DropdownTarget,
    DropdownTrigger, FieldBinding, InitialFieldValue, QuickPickChip, RgbaPresetChip,
    ToggleDialogueSpeakerModeBtn,
};
use crate::icons;
use crate::icons::Icon;
use crate::model::{
    AudioStopAction, AudioVolumeTarget, DialogueMode, EditorProject, format_audio_volume_target,
    parse_audio_volume_target,
};
use crate::theme::colors;
use crate::ui::autocomplete::AutocompleteContext;
use bevy::feathers::constants::{fonts, size};
use bevy::feathers::controls::{FeathersCheckbox, FeathersTextInput, FeathersTextInputContainer};
use bevy::feathers::display::caption;
use bevy::feathers::font_styles::InheritableFont;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::ui::Checked;
use bevy::window::SystemCursorIcon;

fn infer_autocomplete_context(label: &str) -> Option<AutocompleteContext> {
    match label {
        "Text" | "Prompt" | "Summary" => Some(AutocompleteContext::RichText),
        "Speaker" => Some(AutocompleteContext::Speaker),
        "Asset ID" => Some(AutocompleteContext::Background),
        "Character" => Some(AutocompleteContext::Character),
        "Track ID" => Some(AutocompleteContext::Audio),
        "Target Path" => Some(AutocompleteContext::ScriptTarget),
        "Condition" | "Expression" | "Value" | "Target" | "HKS Source" | "Enable When" => {
            Some(AutocompleteContext::HksCode)
        }
        _ => None,
    }
}

pub(super) fn spawn_text_field(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    binding: FieldBinding,
    initial: &str,
) {
    let label_str = label.to_string();
    let init_val = initial.to_string();
    let ac_ctx = infer_autocomplete_context(label);
    let assigned = !initial.trim().is_empty();
    let label_color = if assigned {
        colors::TEXT_PRIMARY
    } else {
        colors::FIELD_UNASSIGNED_TEXT
    };
    let box_border = if assigned {
        colors::FIELD_ASSIGNED_BORDER
    } else {
        colors::FIELD_UNASSIGNED_BORDER
    };
    let input_entity = commands
        .spawn_scene(bsn! {
            @FeathersTextInput
            binding
            InitialFieldValue({init_val})
            InheritableFont {
                font: fonts::MONO,
                font_size: size::COMPACT_FONT,
            }
            on(on_field_text_changed)
        })
        .id();
    if let Some(ctx) = ac_ctx {
        commands.entity(input_entity).insert(ctx);
    }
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
            BorderColor::all(box_border)
        })
        .id();
    commands.entity(container_entity).add_child(input_entity);

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label_str})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({label_color})
                ]
            ]
        })
        .id();
    commands.entity(row).add_child(container_entity);
    commands.entity(parent).add_child(row);
}

pub(super) fn spawn_quick_pick_chips(
    commands: &mut Commands,
    parent: Entity,
    binding: FieldBinding,
    candidates: &[String],
    current: &str,
) {
    if candidates.is_empty() {
        return;
    }
    let container = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(4),
                padding: UiRect::left(px(100)),
            }
        })
        .id();
    for item in candidates.iter().take(6) {
        let active = item == current;
        let label = item.rsplit('/').next().unwrap_or(item).to_string();
        let val = item.clone();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                QuickPickChip {
                    binding: {binding},
                    value: {val},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_pick_chip_press)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                ]
            })
            .id();
        commands.entity(container).add_child(chip);
    }
    commands.entity(parent).add_child(container);
}

pub(super) fn spawn_multiline_readonly_notice(commands: &mut Commands, parent: Entity, msg: &str) {
    let note = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                padding: UiRect::all(px(8)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({msg.to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(parent).add_child(note);
}

pub(super) fn spawn_mode_chips(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    options: &[(&str, &str)],
    current: &str,
) {
    let label_str = label.to_string();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label_str})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                ]
            ]
        })
        .id();
    let chips = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(4),
            }
        })
        .id();
    for &(val, display_lbl) in options {
        let active = val == current;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(8), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                QuickPickChip {
                    binding: FieldBinding::ModeSelect,
                    value: {val.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_pick_chip_press)
                Children [
                    Text({display_lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(chips).add_child(chip);
    }
    commands.entity(row).add_child(chips);
    commands.entity(parent).add_child(row);
}

pub(super) fn spawn_bound_chips(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    binding: FieldBinding,
    options: &[(&str, &str)],
    current: &str,
) {
    let label_str = label.to_string();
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
                }
                Children [
                    Text({label_str})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let chips = commands
        .spawn(Node {
            flex_grow: 1.0,
            min_width: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(4),
            ..default()
        })
        .id();
    for &(val, display_lbl) in options {
        let active = current == val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                QuickPickChip {
                    binding: {binding},
                    value: {val.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_pick_chip_press)
                Children [
                    Text({display_lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(chips).add_child(chip);
    }
    commands.entity(row).add_child(chips);
    commands.entity(parent).add_child(row);
}

pub(super) fn spawn_inline_warning(commands: &mut Commands, parent: Entity, message: &str) {
    let text = message.to_string();
    let banner = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                padding: UiRect::axes(px(8), px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::srgba(0.45, 0.24, 0.08, 0.35)})
            BorderColor::all(colors::PAUSE_AMBER.with_alpha(0.65))
            Children [
                Text({text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::PAUSE_AMBER})
            ]
        })
        .id();
    commands.entity(parent).add_child(banner);
}

pub(super) fn spawn_inline_note(commands: &mut Commands, parent: Entity, message: &str) {
    let text = message.to_string();
    let note = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                padding: UiRect::axes(px(8), px(4)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            Children [
                Text({text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(parent).add_child(note);
}

pub(super) fn spawn_bool_field(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    binding: FieldBinding,
    checked: bool,
) {
    let label_str = label.to_string();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::vertical(px(2)),
            }
            Children [
                @FeathersCheckbox {
                    @caption: bsn! { @caption({label_str}) },
                }
                binding
                on(on_field_bool_changed)
            ]
        })
        .id();
    // Apply initial `Checked` state on the checkbox child, and immediately hide the
    // checkmark child when unchecked so it never flashes visible for 1 frame before
    // `bevy_feathers`'s `PreUpdate` checkbox style system runs.
    commands.queue(move |world: &mut World| {
        let checkbox_ent = world
            .get::<Children>(row)
            .and_then(|children| children.first().copied());
        if let Some(ent) = checkbox_ent {
            if checked {
                world.entity_mut(ent).insert(Checked);
            } else {
                let mark_ent = world
                    .get::<Children>(ent)
                    .and_then(|children| children.first().copied())
                    .and_then(|outline| {
                        world
                            .get::<Children>(outline)
                            .and_then(|children| children.first().copied())
                    });
                if let Some(mark) = mark_ent {
                    world.entity_mut(mark).insert(Visibility::Hidden);
                }
            }
        }
    });
    commands.entity(parent).add_child(row);
}

pub(super) fn spawn_dialogue_speaker_controls(
    commands: &mut Commands,
    parent: Entity,
    speaker: &str,
    speaker_is_ident: bool,
    project: &EditorProject,
) {
    let mode_lbl = if speaker_is_ident {
        "Mode: Identifier (actor: ...)"
    } else {
        "Mode: String (\"Speaker\": ...)"
    };
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                padding: UiRect::left(px(100)),
            }
        })
        .id();
    let mode_btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(8), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({if speaker_is_ident { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
            BorderColor::all(if speaker_is_ident { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
            ToggleDialogueSpeakerModeBtn
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_toggle_dialogue_speaker_mode)
            Children [
                Text({mode_lbl.to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(row).add_child(mode_btn);

    if !project.assets.engine_catalog.characters.is_empty() {
        let pick_lbl = if speaker.trim().is_empty() {
            "Characters...".to_string()
        } else {
            format!("Pick ({})", speaker.trim())
        };
        let char_btn = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                DropdownTrigger {
                    target: DropdownTarget::DialogueSpeaker,
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_dropdown_trigger_press)
                Children [
                    Text({pick_lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                    --
                    @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(char_btn);
    }
    commands.entity(parent).add_child(row);
}

pub(super) fn spawn_dropdown_trigger_row(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    current_value: &str,
    placeholder: &str,
    target: DropdownTarget,
) {
    let display = if current_value.trim().is_empty() {
        placeholder.to_string()
    } else {
        current_value.trim().to_string()
    };
    let label_str = label.to_string();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label_str})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let btn = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(8), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            DropdownTrigger { target: {target} }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_dropdown_trigger_press)
            Children [
                Text({display})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({if current_value.trim().is_empty() { colors::TEXT_MUTED } else { colors::TEXT_PRIMARY }})
                Pickable::IGNORE
                --
                @{icons::icon(Icon::ChevronDown, 12.0, colors::TEXT_MUTED)}
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(row).add_child(btn);
    commands.entity(parent).add_child(row);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RgbaChannelSpec {
    pub(super) start_arg: usize,
    pub(super) has_alpha: bool,
    pub(super) is_byte_range: bool,
}

pub(super) fn rgba_channel_spec(
    callee_or_method: &str,
    args: &[String],
) -> Option<RgbaChannelSpec> {
    match callee_or_method {
        "tint" if args.len() >= 3 => Some(RgbaChannelSpec {
            start_arg: 0,
            has_alpha: args.len() >= 4,
            is_byte_range: true,
        }),
        "colorGrade" if args.len() >= 4 => Some(RgbaChannelSpec {
            start_arg: 0,
            has_alpha: true,
            is_byte_range: true,
        }),
        "color" if args.len() == 3 || args.len() == 4 => Some(RgbaChannelSpec {
            start_arg: 0,
            has_alpha: args.len() == 4,
            is_byte_range: true,
        }),
        "scene.tintPicture" if args.len() >= 4 => Some(RgbaChannelSpec {
            start_arg: 1,
            has_alpha: args.len() >= 5,
            is_byte_range: true,
        }),
        "setLightColor" if args.len() >= 4 => Some(RgbaChannelSpec {
            start_arg: 1,
            has_alpha: false,
            is_byte_range: false,
        }),
        _ => None,
    }
}

pub(super) fn parse_rgba_preview(spec: RgbaChannelSpec, args: &[String]) -> ([f32; 4], String) {
    let parse_ch = |idx: usize, default_val: f32| -> f32 {
        let Some(raw) = args.get(idx).map(|s| s.trim()) else {
            return default_val;
        };
        let Ok(v) = raw.parse::<f32>() else {
            return default_val;
        };
        if spec.is_byte_range {
            (v / 255.0).clamp(0.0, 1.0)
        } else {
            v.clamp(0.0, 1.0)
        }
    };
    let r = parse_ch(spec.start_arg, 1.0);
    let g = parse_ch(spec.start_arg + 1, 1.0);
    let b = parse_ch(spec.start_arg + 2, 1.0);
    let a = if spec.has_alpha {
        parse_ch(spec.start_arg + 3, 1.0)
    } else {
        1.0
    };
    let rb = (r * 255.0).round() as u8;
    let gb = (g * 255.0).round() as u8;
    let bb = (b * 255.0).round() as u8;
    let hex = if spec.has_alpha {
        let ab = (a * 255.0).round() as u8;
        format!("#{rb:02X}{gb:02X}{bb:02X}{ab:02X}")
    } else {
        format!("#{rb:02X}{gb:02X}{bb:02X}")
    };
    ([r, g, b, a], hex)
}

pub(super) fn format_rgba_channel(val: f32, is_byte_range: bool) -> String {
    if is_byte_range {
        ((val * 255.0).round() as i32).clamp(0, 255).to_string()
    } else {
        let clamped = val.clamp(0.0, 1.0);
        let s = format!("{clamped:.2}");
        let trimmed = s.trim_end_matches('0');
        if trimmed.ends_with('.') {
            format!("{trimmed}0")
        } else {
            trimmed.to_string()
        }
    }
}

pub(super) fn spawn_rgba_swatch_editor(
    commands: &mut Commands,
    parent: Entity,
    mod_index: Option<usize>,
    spec: RgbaChannelSpec,
    args: &[String],
) {
    let ([r, g, b, a], hex) = parse_rgba_preview(spec, args);
    let swatch_color = Color::srgba(r, g, b, a);
    let card = commands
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
            BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.6)})
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.8))
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(6),
                }
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        Node {
                            width: px(28),
                            height: px(16),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({swatch_color})
                        BorderColor::all(colors::PANEL_BORDER)
                        --
                        Text({hex})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    Text({if spec.is_byte_range { "0..255" } else { "0.0..1.0" }})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();

    let presets: &[(&str, [f32; 4])] = &[
        ("White", [1.0, 1.0, 1.0, 1.0]),
        ("Warm", [1.0, 0.86, 0.71, 1.0]),
        ("Sunset", [1.0, 0.65, 0.45, 1.0]),
        ("Cool", [0.71, 0.84, 1.0, 1.0]),
        ("Night", [0.35, 0.42, 0.62, 1.0]),
        ("Sepia", [0.86, 0.75, 0.58, 1.0]),
        ("Black", [0.0, 0.0, 0.0, 1.0]),
    ];
    let preset_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for &(lbl, rgba) in presets {
        let dot_col = Color::srgba(rgba[0], rgba[1], rgba[2], 1.0);
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                RgbaPresetChip {
                    mod_index: {mod_index},
                    start_arg: {spec.start_arg},
                    has_alpha: {spec.has_alpha},
                    is_byte_range: {spec.is_byte_range},
                    rgba: {rgba},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_rgba_preset_chip_press)
                Children [
                    Node {
                        width: px(8),
                        height: px(8),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(2)),
                    }
                    BackgroundColor({dot_col})
                    BorderColor::all(colors::PANEL_BORDER)
                    Pickable::IGNORE
                    --
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(preset_row).add_child(chip);
    }
    if spec.has_alpha {
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                RgbaPresetChip {
                    mod_index: {mod_index},
                    start_arg: {spec.start_arg},
                    has_alpha: true,
                    is_byte_range: {spec.is_byte_range},
                    rgba: {[r, g, b, 0.5]},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_rgba_preset_chip_press)
                Children [
                    Text("50% Alpha")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(preset_row).add_child(chip);
    }
    commands.entity(card).add_child(preset_row);
    commands.entity(parent).add_child(card);
}

pub(super) fn spawn_dialogue_mode_chips(
    commands: &mut Commands,
    parent: Entity,
    active_mode: DialogueMode,
) {
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::FlexStart,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    padding: UiRect::top(px(3)),
                }
                Children [
                    Text("Mode")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let wrap = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for mode in DialogueMode::ALL {
        let active = mode == active_mode;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                DialogueModeChip({mode})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_dialogue_mode_chip_press)
                Children [
                    Text({mode.label()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(row).add_child(wrap);
    commands.entity(parent).add_child(row);
}

pub(super) fn spawn_audio_looped_chips(
    commands: &mut Commands,
    parent: Entity,
    current: Option<bool>,
) {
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
                }
                Children [
                    Text("Looped")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let wrap = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for (val, lbl) in [
        (None, "Default"),
        (Some(true), "Loop On"),
        (Some(false), "Loop Off"),
    ] {
        let active = current == val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                AudioLoopedChip({val})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_audio_looped_chip_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(row).add_child(wrap);
    commands.entity(parent).add_child(row);
}

pub(super) fn spawn_audio_stop_action_chips(
    commands: &mut Commands,
    parent: Entity,
    active_action: AudioStopAction,
) {
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::FlexStart,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    padding: UiRect::top(px(3)),
                }
                Children [
                    Text("Action")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let wrap = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for action in AudioStopAction::ALL {
        let active = action == active_action;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                AudioStopActionChip({action})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_audio_stop_action_chip_press)
                Children [
                    Text({action.label()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(row).add_child(wrap);
    commands.entity(parent).add_child(row);
}

pub(super) fn spawn_audio_volume_target_chips(
    commands: &mut Commands,
    parent: Entity,
    current: &str,
) {
    let parsed = parse_audio_volume_target(current);
    let named_ch = match &parsed {
        Some(AudioVolumeTarget::Named(ch)) | Some(AudioVolumeTarget::ChannelString(ch))
            if !ch.trim().is_empty() =>
        {
            ch.clone()
        }
        _ => "se1".to_string(),
    };
    let options = [
        (
            format_audio_volume_target(&AudioVolumeTarget::Bgm),
            "BGM (.bgm)",
            matches!(parsed, Some(AudioVolumeTarget::Bgm)),
        ),
        (
            format_audio_volume_target(&AudioVolumeTarget::Named(named_ch.clone())),
            "Named (.named)",
            matches!(parsed, Some(AudioVolumeTarget::Named(_))),
        ),
        (
            format_audio_volume_target(&AudioVolumeTarget::ChannelString(named_ch)),
            "Channel String",
            matches!(parsed, Some(AudioVolumeTarget::ChannelString(_))),
        ),
    ];
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
                padding: UiRect::left(px(98)),
            }
        })
        .id();
    for (val, lbl, active) in options {
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                AudioVolumeTargetChip { value: {val} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_audio_volume_target_chip_press)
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
        commands.entity(row).add_child(chip);
    }
    commands.entity(parent).add_child(row);
}
