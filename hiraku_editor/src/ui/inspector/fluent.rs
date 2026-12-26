use std::collections::BTreeMap;

use bevy::feathers::constants::fonts;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;
use hiraku_engine::authoring::{
    AssetHint, FluentCardinality, FluentMethodSchema, FluentParamKind, FluentParamSchema,
};

use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::authoring::engine_catalog;
use crate::model::command_list::expand_compact_fluent_view;
use crate::model::{
    AudioVolumeTarget, CommandFields, CommandItem, CommandKind, EditorProject,
    FluentModifierCall, default_fluent_method_args_with, fluent_family_alternatives,
    format_audio_volume_target, parse_audio_volume_target, parse_duration_expr, parse_point_expr,
    script_handles_for_type, story_fluent_schema,
};
use crate::theme::{colors, command_accent};
use crate::ui::widgets::{
    BoolToggleStyle, FieldSync, PickerKind, PropertyControl, PropertyRow, PropertySection,
    PropertyState, QuickPickItem, SegmentOption, TextFieldCommitted,
};

use super::operations::{spawn_split_deferred_button, spawn_task_jump_button};
use super::panel::truncate_multiline;
use super::pickers::{default_expr_for_kind, infer_actor_character_id, on_dropdown_trigger_press};
use super::schema::{parse_rgba_preview_with_mask, rgba_channel_spec_with_context};
use super::state::{
    ActivateFluentPropertyBtn, DropdownTarget, DropdownTrigger, InspectorField,
    InspectorHeaderMeta, InspectorSourcePreview, InspectorState, OrderedListItemInput,
    RemoveFluentModifierBtn, SwapFluentModifiersBtn,
};

/// Resolves the active fluent builder type at the insertion point (stopping before any trailing
/// `.await()` / `.commit()` terminal call so `+ Add Property` works on awaited commands too).
pub(super) fn fluent_insertion_builder(fields: &CommandFields) -> Option<String> {
    let fluent = expand_compact_fluent_view(fields)?;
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

pub(super) fn fluent_param_label(
    idx: usize,
    param: &FluentParamSchema,
    single_param: bool,
) -> String {
    if !param.name.trim().is_empty() {
        let mut chars = param.name.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => String::new(),
        }
    } else if single_param {
        "Value".to_string()
    } else {
        format!("Param {}", idx + 1)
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

pub(super) fn swap_fluent_modifiers(
    modifiers: &mut [FluentModifierCall],
    a: usize,
    b: usize,
) -> bool {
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
        (
            "ID",
            FluentParamKind::String {
                asset_hint: AssetHint::None,
            },
        ) => "\"pic1\"".to_string(),
        (
            "Name" | "Region",
            FluentParamKind::String {
                asset_hint: AssetHint::None,
            },
        ) if callee.contains("Clip") || callee.contains("clip") => "\"clip1\"".to_string(),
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

    if let Some(new_builder) = schema.builder(builder_type) {
        modifiers.retain(|m| new_builder.methods.iter().any(|bm| bm.name == m.method));
    } else {
        modifiers.clear();
    }
    true
}

fn seg(id: &str, label: &str) -> SegmentOption {
    SegmentOption {
        id: id.to_string(),
        label: label.to_string(),
        ..Default::default()
    }
}

fn row(
    key: InspectorField,
    label: impl Into<String>,
    control: PropertyControl,
) -> PropertyRow<InspectorField> {
    PropertyRow {
        key,
        label: label.into(),
        control,
        state: PropertyState::default(),
        quick_picks: Vec::new(),
        notice: None,
    }
}

fn picker_kind_for_fluent_param(param: &FluentParamSchema, root_callee: &str, arg_index: usize) -> Option<PickerKind> {
    if root_callee == "ui.mount" && arg_index == 0 {
        return Some(PickerKind::UiScreen { allow_roles: true });
    }
    match &param.kind {
        FluentParamKind::Enum { enum_names } if !enum_names.is_empty() => {
            Some(PickerKind::EnumVariants {
                enum_names: enum_names
                    .iter()
                    .map(std::string::ToString::to_string)
                    .collect(),
            })
        }
        FluentParamKind::Handle { type_name } => Some(PickerKind::TrackedHandle {
            builder_type: (*type_name).to_string(),
        }),
        FluentParamKind::String { asset_hint } if !matches!(asset_hint, AssetHint::None) => {
            Some(PickerKind::Asset(*asset_hint))
        }
        _ => None,
    }
}

fn build_fluent_param_rows(
    project: Option<&EditorProject>,
    receiver_type: Option<&str>,
    rows: &mut Vec<PropertyRow<InspectorField>>,
    callee_or_method: &str,
    params: &[FluentParamSchema],
    args: &[String],
    field_for: impl Fn(usize) -> InspectorField,
    picker_for: impl Fn(usize) -> InspectorField,
    label_prefix: Option<&str>,
) {
    let rgba_spec = rgba_channel_spec_with_context(project, receiver_type, callee_or_method, args);
    let single = params.len() <= 1 && args.len() <= 1;
    let count = params.len().max(args.len());
    let mut idx = 0usize;
    while idx < count {
        if let Some(spec) = rgba_spec
            && idx == spec.start_arg
        {
            let (preview, hex, channel_mask) = parse_rgba_preview_with_mask(spec, args);
            let ch_count = if spec.has_alpha { 4 } else { 3 };
            let channels = [
                args.get(spec.start_arg).cloned().unwrap_or_else(|| "255".into()),
                args.get(spec.start_arg + 1).cloned().unwrap_or_else(|| "255".into()),
                args.get(spec.start_arg + 2).cloned().unwrap_or_else(|| "255".into()),
                args.get(spec.start_arg + 3).cloned().unwrap_or_else(|| "255".into()),
            ];
            let lbl = match label_prefix {
                Some(p) => format!("{p} ({hex})"),
                None => format!("Color ({hex})"),
            };
            let mut color_row = row(
                field_for(spec.start_arg),
                lbl,
                PropertyControl::RgbaColorField {
                    channels,
                    has_alpha: spec.has_alpha,
                    is_byte_range: spec.is_byte_range,
                    preview,
                    channel_mask,
                },
            );
            color_row.quick_picks = [
                ("White", "#FFFFFFFF"),
                ("Warm", "#FFDCB5FF"),
                ("Sunset", "#FFA673FF"),
                ("Cool", "#B5D6FFFF"),
                ("Night", "#596B9EFF"),
                ("Black", "#000000FF"),
            ]
            .into_iter()
            .map(|(l, v)| QuickPickItem {
                label: l.into(),
                value: v.into(),
                badge: None,
            })
            .collect();
            rows.push(color_row);
            idx += ch_count;
            continue;
        }

        let param_opt = params.get(idx);
        if let Some(p) = param_opt
            && p.optional
            && idx >= args.len()
        {
            idx += 1;
            continue;
        }
        let val = args.get(idx).map(String::as_str).unwrap_or("");
        let base_lbl = param_opt
            .map(|p| fluent_param_label(idx, p, single))
            .unwrap_or_else(|| {
                if single {
                    "Value".into()
                } else {
                    format!("Param {}", idx + 1)
                }
            });
        let label = match label_prefix {
            Some(prefix) if single => prefix.to_string(),
            Some(prefix) => format!("{prefix} · {base_lbl}"),
            None => base_lbl,
        };

        let key = field_for(idx);
        let control = if let Some((kind, x, y)) = parse_point_expr(val) {
            PropertyControl::Point2DField { kind, x, y }
        } else {
            match param_opt.map(|p| &p.kind) {
                Some(FluentParamKind::Duration) => {
                    if let Some((mag, unit)) = parse_duration_expr(val) {
                        PropertyControl::DurationField {
                            magnitude: mag,
                            unit,
                        }
                    } else {
                        PropertyControl::Text {
                            value: val.to_string(),
                            mono: true,
                            placeholder: "0.5s".into(),
                            autocomplete: None,
                        }
                    }
                }
                Some(FluentParamKind::Bool) if matches!(val.trim(), "true" | "false") => {
                    PropertyControl::BoolToggle {
                        checked: val.trim() == "true",
                        style: BoolToggleStyle::PillSwitch,
                    }
                }
                Some(FluentParamKind::Int) => PropertyControl::Number {
                    raw_text: val.to_string(),
                    allow_float: false,
                    min: None,
                    max: None,
                    step: Some(1.0),
                },
                Some(FluentParamKind::Float) => PropertyControl::Number {
                    raw_text: val.to_string(),
                    allow_float: true,
                    min: None,
                    max: None,
                    step: Some(0.1),
                },
                _ => PropertyControl::Text {
                    value: val.to_string(),
                    mono: true,
                    placeholder: "Value...".into(),
                    autocomplete: None,
                },
            }
        };

        let mut param_row = row(key, label.clone(), control);
        if callee_or_method == "audio.volume" && idx == 0 {
            let parsed = parse_audio_volume_target(val);
            let named_ch = match &parsed {
                Some(AudioVolumeTarget::Named(ch)) | Some(AudioVolumeTarget::ChannelString(ch))
                    if !ch.trim().is_empty() =>
                {
                    ch.clone()
                }
                _ => "se1".to_string(),
            };
            param_row.quick_picks = vec![
                QuickPickItem {
                    label: "BGM (.bgm)".into(),
                    value: format_audio_volume_target(&AudioVolumeTarget::Bgm),
                    badge: None,
                },
                QuickPickItem {
                    label: "Named (.named)".into(),
                    value: format_audio_volume_target(&AudioVolumeTarget::Named(named_ch.clone())),
                    badge: None,
                },
                QuickPickItem {
                    label: "Channel String".into(),
                    value: format_audio_volume_target(&AudioVolumeTarget::ChannelString(named_ch)),
                    badge: None,
                },
            ];
        }
        rows.push(param_row);

        if let Some(p) = param_opt
            && let Some(pk) = picker_kind_for_fluent_param(p, callee_or_method, idx)
        {
            rows.push(row(
                picker_for(idx),
                format!("Pick {label}"),
                PropertyControl::Picker {
                    current: val.to_string(),
                    placeholder: "Browse...".into(),
                    kind: pk,
                },
            ));
        }

        idx += 1;
    }
}

fn fluent_chain_supports_await(builder_type: &str, modifiers: &[FluentModifierCall]) -> bool {
    if builder_type == "Unit" {
        return false;
    }
    let schema = story_fluent_schema();
    let mut cur = builder_type;
    for m in modifiers {
        if m.method == "await" {
            return true;
        }
        if let Some(ms) = schema
            .builder(cur)
            .and_then(|b| b.methods.iter().find(|entry| entry.name == m.method))
        {
            cur = ms.return_type.as_str();
        }
    }
    schema
        .builder(cur)
        .is_some_and(|b| b.methods.iter().any(|m| m.name == "await"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_fluent_call_sections(
    kind: CommandKind,
    line: usize,
    root_callee: &str,
    receiver_is_var: bool,
    builder_type: &str,
    root_args: &[String],
    modifiers: &[FluentModifierCall],
    handle_name: &str,
    project: &EditorProject,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let catalog = engine_catalog();
    let ctor_meta = (!receiver_is_var)
        .then(|| catalog.constructor_by_callee(root_callee))
        .flatten();
    let op_meta = ctor_meta.and_then(|c| catalog.operation(c.operation));
    let title = if receiver_is_var {
        format!("{builder_type} Action")
    } else if let Some(op) = op_meta {
        op.presentation.title.clone()
    } else {
        kind.label().to_string()
    };
    let badge = if receiver_is_var {
        Some(builder_type.to_string())
    } else {
        op_meta.map(|op| format!("{:?}", op.presentation.category))
    };
    let icon = op_meta
        .map(|op| op.presentation.icon)
        .unwrap_or_else(|| icons::command_icon(kind));

    let header = InspectorHeaderMeta {
        title,
        subtitle: (!handle_name.trim().is_empty()).then(|| format!("-> {}", handle_name.trim())),
        badge,
        icon,
        accent: command_accent(kind),
    };

    let schema = story_fluent_schema();
    let mut root_rows = Vec::new();

    // Unified Printer Action switcher for `printer.hide` & `printer.waitForReveal`
    if !receiver_is_var && matches!(root_callee, "printer.hide" | "printer.waitForReveal") {
        let sel = if root_callee == "printer.hide" {
            "hide"
        } else {
            "waitForReveal"
        };
        root_rows.push(row(
            InspectorField::PrinterAction,
            "Action",
            PropertyControl::SegmentedEnum {
                selected: sel.into(),
                options: vec![
                    seg("show", "Show"),
                    seg("hide", "Hide"),
                    seg("clear", "Clear"),
                    seg("keep", "Keep"),
                    seg("speed", "Speed"),
                    seg("waitForReveal", "Wait Reveal"),
                ],
            },
        ));
    } else {
        let first_method = modifiers.first().map(|m| m.method.as_str());
        let alts = fluent_family_alternatives(root_callee, receiver_is_var, builder_type);
        if !alts.is_empty() {
            let active_key = if receiver_is_var {
                first_method.unwrap_or("")
            } else {
                root_callee
            };
            root_rows.push(row(
                InspectorField::FluentFamily,
                "Mode",
                PropertyControl::SegmentedEnum {
                    selected: active_key.into(),
                    options: alts.iter().map(|&(id, lbl)| seg(id, lbl)).collect(),
                },
            ));
        }
    }

    if receiver_is_var {
        let mut recv_row = row(
            InspectorField::FluentReceiverHandle,
            format!("Target {builder_type}"),
            PropertyControl::Picker {
                current: root_callee.to_string(),
                placeholder: format!("Select {builder_type} handle..."),
                kind: PickerKind::TrackedHandle {
                    builder_type: builder_type.to_string(),
                },
            },
        );
        if let Some(doc) = project.active_doc() {
            let handles = script_handles_for_type(&doc.source, builder_type, Some(line));
            recv_row.quick_picks = handles
                .into_iter()
                .take(6)
                .map(|h| QuickPickItem {
                    label: h.clone(),
                    value: h,
                    badge: None,
                })
                .collect();
        }
        root_rows.push(recv_row);
    } else {
        let ctor_params = schema
            .constructor(root_callee)
            .map(|c| c.params.as_slice())
            .unwrap_or(&[]);
        build_fluent_param_rows(
            Some(project),
            None,
            &mut root_rows,
            root_callee,
            ctor_params,
            root_args,
            InspectorField::FluentRootArg,
            InspectorField::FluentRootArgPicker,
            None,
        );
    }

    let mut sections = Vec::new();
    if !root_rows.is_empty() {
        sections.push(PropertySection {
            id: "fluent_target",
            title: None,
            collapsible: None,
            rows: root_rows,
        });
    }

    // Modifier rows (ExclusiveGroup segmented rows + active Singleton/Repeatable rows)
    let mut mod_rows = Vec::new();
    if let Some(root_builder) = schema.builder(builder_type) {
        // 1. Exclusive groups (e.g. Visibility: Default | Show | Hide)
        let mut seen_groups = std::collections::BTreeSet::new();
        for ms in &root_builder.methods {
            let FluentCardinality::ExclusiveGroup(group_key) = ms.property.cardinality else {
                continue;
            };
            if !seen_groups.insert(group_key) {
                continue;
            }
            let group_methods: Vec<&FluentMethodSchema> = root_builder
                .methods
                .iter()
                .filter(|m| {
                    m.property.cardinality == FluentCardinality::ExclusiveGroup(group_key)
                        && m.params.is_empty()
                })
                .collect();
            if group_methods.len() < 2 {
                continue;
            }
            let active_method = modifiers
                .iter()
                .find(|m| group_methods.iter().any(|gm| gm.name == m.method))
                .map(|m| m.method.as_str())
                .unwrap_or("__default__");
            let mut opts = vec![seg("__default__", "Default")];
            for gm in &group_methods {
                opts.push(seg(&gm.name, &fluent_property_display_label(gm)));
            }
            mod_rows.push(row(
                InspectorField::FluentExclusiveGroup(group_key.to_string()),
                fluent_exclusive_group_label(group_key),
                PropertyControl::SegmentedEnum {
                    selected: active_method.into(),
                    options: opts,
                },
            ));
        }
    }

    let mut cur_builder = builder_type;
    for (mod_idx, m) in modifiers.iter().enumerate() {
        if m.method == "await" {
            continue;
        }
        let ms_opt = schema
            .builder(cur_builder)
            .and_then(|b| b.methods.iter().find(|entry| entry.name == m.method));
        if let Some(ms) = ms_opt {
            cur_builder = ms.return_type.as_str();
            if ms.property.cardinality == FluentCardinality::OrderedList {
                // OrderedList modifiers (such as stacked `.pose(...)`) render in the reorderable card below.
                continue;
            }
            if matches!(ms.property.cardinality, FluentCardinality::ExclusiveGroup(_))
                && ms.params.is_empty()
            {
                continue;
            }
            let disp = fluent_property_display_label(ms);
            if ms.params.is_empty() {
                let mut flag_row = row(
                    InspectorField::FluentModifierArg {
                        mod_index: mod_idx,
                        arg_index: 0,
                    },
                    disp,
                    PropertyControl::BoolToggle {
                        checked: true,
                        style: BoolToggleStyle::PillSwitch,
                    },
                );
                flag_row.state.help_text = Some(format!(".{}()", m.method));
                mod_rows.push(flag_row);
            } else {
                build_fluent_param_rows(
                    Some(project),
                    Some(cur_builder),
                    &mut mod_rows,
                    &m.method,
                    &ms.params,
                    &m.args,
                    |arg_idx| InspectorField::FluentModifierArg {
                        mod_index: mod_idx,
                        arg_index: arg_idx,
                    },
                    |arg_idx| InspectorField::FluentModifierArgPicker {
                        mod_index: mod_idx,
                        arg_index: arg_idx,
                    },
                    Some(&disp),
                );
            }
        } else {
            build_fluent_param_rows(
                Some(project),
                Some(cur_builder),
                &mut mod_rows,
                &m.method,
                &[],
                &m.args,
                |arg_idx| InspectorField::FluentModifierArg {
                    mod_index: mod_idx,
                    arg_index: arg_idx,
                },
                |arg_idx| InspectorField::FluentModifierArgPicker {
                    mod_index: mod_idx,
                    arg_index: arg_idx,
                },
                Some(&m.method),
            );
        }
    }

    if !mod_rows.is_empty() {
        sections.push(PropertySection {
            id: "fluent_properties",
            title: Some("Properties".into()),
            collapsible: None,
            rows: mod_rows,
        });
    }

    let can_await = fluent_chain_supports_await(builder_type, modifiers);
    let has_await = modifiers.iter().any(|m| m.method == "await");
    let mut exec_rows = Vec::new();
    if handle_name.trim().is_empty() && (can_await || has_await) {
        exec_rows.push(row(
            InspectorField::CompletionAwait,
            "Await (.await())",
            PropertyControl::BoolToggle {
                checked: has_await,
                style: BoolToggleStyle::PillSwitch,
            },
        ));
    }
    if !handle_name.trim().is_empty() {
        exec_rows.push(row(
            InspectorField::FluentHandleName,
            "Handle Variable",
            PropertyControl::Text {
                value: handle_name.to_string(),
                mono: true,
                placeholder: "handle_name".into(),
                autocomplete: None,
            },
        ));
    }
    if !exec_rows.is_empty() {
        sections.push(PropertySection {
            id: "fluent_execution",
            title: Some("Execution".into()),
            collapsible: None,
            rows: exec_rows,
        });
    }

    (header, sections)
}

pub(super) fn spawn_add_fluent_property_button(
    commands: &mut Commands,
    parent: Entity,
    current_builder: String,
) {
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
                margin: UiRect::top(px(2)),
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

fn on_ordered_list_item_committed(
    ev: On<TextFieldCommitted>,
    q_bind: Query<&OrderedListItemInput>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    let Ok(bind) = q_bind.get(ev.entity) else {
        return;
    };
    let Some(CommandFields::FluentCall { modifiers, .. }) = state.draft.as_mut() else {
        return;
    };
    let Some(entry) = modifiers.get_mut(bind.mod_index) else {
        return;
    };
    if entry.args.is_empty() {
        entry.args.push(ev.value.clone());
    } else if entry.args[0] != ev.value {
        entry.args[0] = ev.value.clone();
    } else {
        return;
    }
    if let Some(updated) = state.draft.clone()
        && project.apply_inspector_edit_and_save(updated)
    {
        state.last_revision = project.revision;
        if let Ok(mut preview) = q_preview.single_mut()
            && let Some(item) = project.selected_command_item()
        {
            preview.0 = truncate_multiline(&item.raw_source, 8, 480);
        }
    }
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
    if let Some(draft) = state.draft.as_mut() {
        if !matches!(draft, CommandFields::FluentCall { .. })
            && let Some(expanded) = expand_compact_fluent_view(draft)
        {
            *draft = expanded;
        }
        if let CommandFields::FluentCall { modifiers, .. } = draft
            && btn.0 < modifiers.len()
        {
            modifiers.remove(btn.0);
            if let Some(updated) = state.draft.clone() {
                project.apply_inspector_edit_and_save(updated);
            }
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
    let Some(draft) = state.draft.as_mut() else {
        return;
    };
    if !matches!(draft, CommandFields::FluentCall { .. })
        && let Some(expanded) = expand_compact_fluent_view(draft)
    {
        *draft = expanded;
    }
    let CommandFields::FluentCall {
        root_callee,
        receiver_is_var,
        root_args,
        modifiers,
        ..
    } = draft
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

pub(super) fn spawn_fluent_extras(
    commands: &mut Commands,
    parent: Entity,
    item: &CommandItem,
    builder_type: &str,
    modifiers: &[FluentModifierCall],
    handle_name: &str,
    project: &EditorProject,
    universal_mounted: bool,
) {
    if universal_mounted {
        if crate::model::can_split_deferred(item) {
            spawn_split_deferred_button(commands, parent);
        } else if !handle_name.trim().is_empty()
            && let Some(doc) = project.active_doc()
            && let Some(info) = doc.task_analysis.info_for_cmd(item.id)
            && let Some(&consumer_cmd) = info.consumer_cmd_indices.first()
        {
            let consumer_line = info.consumer_lines.first().copied().unwrap_or(0);
            spawn_task_jump_button(
                commands,
                parent,
                consumer_cmd,
                Icon::CornerDownRight,
                format!("Jump to Await ({} · L{consumer_line})", info.tag),
            );
        }
        return;
    }
    let schema = story_fluent_schema();
    if let Some(root_builder) = schema.builder(builder_type) {
        // 1. OrderedList cards (such as stacked `.pose(...)` layers)
        let mut ordered_lists: BTreeMap<&str, (&FluentMethodSchema, Vec<(usize, FluentModifierCall)>)> =
            BTreeMap::new();
        for ms in &root_builder.methods {
            if ms.property.cardinality == FluentCardinality::OrderedList {
                ordered_lists.insert(ms.name.as_str(), (ms, Vec::new()));
            }
        }
        for (idx, m) in modifiers.iter().enumerate() {
            if let Some((_, list)) = ordered_lists.get_mut(m.method.as_str()) {
                list.push((idx, m.clone()));
            }
        }
        for (_, (ms, entries)) in ordered_lists {
            if !ms.property.pinned && entries.is_empty() {
                continue;
            }
            spawn_ordered_list_card(commands, parent, builder_type, ms, &entries);
        }

        // 2. Active modifier reset chips + Pinned unset ghost chips
        let mut chips: Vec<Entity> = Vec::new();
        for (idx, m) in modifiers.iter().enumerate() {
            if m.method == "await" {
                continue;
            }
            let is_ordered = root_builder
                .methods
                .iter()
                .any(|ms| ms.name == m.method && ms.property.cardinality == FluentCardinality::OrderedList);
            if is_ordered {
                continue;
            }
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
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    RemoveFluentModifierBtn({idx})
                    Tooltip("Reset modifier to default")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_remove_fluent_modifier)
                    Children [
                        @{icons::icon(Icon::RotateCcw, 10.0, colors::TEXT_MUTED)}
                        Pickable::IGNORE
                        --
                        Text({format!("Reset .{}", m.method)})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                })
                .id();
            chips.push(chip);
        }

        for ms in &root_builder.methods {
            if !ms.property.pinned
                || ms.property.cardinality == FluentCardinality::OrderedList
                || matches!(ms.property.cardinality, FluentCardinality::ExclusiveGroup(_))
                || modifiers.iter().any(|m| m.method == ms.name)
            {
                continue;
            }
            let lbl = format!("+ {}", fluent_property_display_label(ms));
            let b_ty = builder_type.to_string();
            let m_name = ms.name.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::WORKSPACE_BG.with_alpha(0.55)})
                    BorderColor::all(colors::FIELD_UNASSIGNED_BORDER)
                    ActivateFluentPropertyBtn {
                        builder_type: {b_ty},
                        method: {m_name},
                    }
                    Tooltip("Set property override")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_activate_fluent_property)
                    Children [
                        Text({lbl})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::FIELD_UNASSIGNED_TEXT})
                        Pickable::IGNORE
                    ]
                })
                .id();
            chips.push(chip);
        }

        if !chips.is_empty() {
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
            for c in chips {
                commands.entity(wrap).add_child(c);
            }
            commands.entity(parent).add_child(wrap);
        }
    }

    if let Some(insertion_builder) = fluent_insertion_builder(&item.fields) {
        spawn_add_fluent_property_button(commands, parent, insertion_builder);
    }

    if crate::model::can_split_deferred(item) {
        spawn_split_deferred_button(commands, parent);
    } else if !handle_name.trim().is_empty()
        && let Some(doc) = project.active_doc()
        && let Some(info) = doc.task_analysis.info_for_cmd(item.id)
        && let Some(&consumer_cmd) = info.consumer_cmd_indices.first()
    {
        let consumer_line = info.consumer_lines.first().copied().unwrap_or(0);
        spawn_task_jump_button(
            commands,
            parent,
            consumer_cmd,
            Icon::CornerDownRight,
            format!("Jump to Await ({} · L{consumer_line})", info.tag),
        );
    }
}

fn spawn_ordered_list_card(
    commands: &mut Commands,
    parent: Entity,
    builder_type: &str,
    ms: &FluentMethodSchema,
    entries: &[(usize, FluentModifierCall)],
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
    let title_col = if is_empty {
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
                    TextColor({title_col})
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
                Text("Default basis — click + Add to stack items")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(card).add_child(hint);
    } else {
        for (list_idx, (mod_idx, m)) in entries.iter().enumerate() {
            let val = m.args.first().cloned().unwrap_or_default();
            let row_ent = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    ..default()
                })
                .id();

            let mod_i = *mod_idx;
            let val_for_spawn = val.clone();
            commands.queue(move |world: &mut World| {
                if world.get_entity(row_ent).is_err() {
                    return;
                }
                let input = crate::ui::widgets::spawn_text_field(
                    world,
                    row_ent,
                    &val_for_spawn,
                    "Item...",
                    true,
                );
                world
                    .entity_mut(input)
                    .insert((
                        OrderedListItemInput { mod_index: mod_i },
                        FieldSync {
                            last_committed: val_for_spawn,
                            pending_seed: None,
                        },
                    ))
                    .observe(on_ordered_list_item_committed);
            });

            let drop_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        height: px(25),
                        padding: UiRect::horizontal(px(5)),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    DropdownTrigger {
                        target: {DropdownTarget::FluentModifierArg { mod_index: *mod_idx, arg_index: 0 }},
                    }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_dropdown_trigger_press)
                    Children [
                        @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_PRIMARY)}
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(row_ent).add_child(drop_btn);

            if list_idx > 0 {
                let prev_mod = entries[list_idx - 1].0;
                let up_btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            height: px(25),
                            width: px(22),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(px(4)),
                        }
                        SwapFluentModifiersBtn { a: {prev_mod}, b: {*mod_idx} }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_swap_fluent_modifiers)
                        Children [
                            @{icons::icon(Icon::ArrowUp, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(row_ent).add_child(up_btn);
            }
            if list_idx + 1 < entries.len() {
                let next_mod = entries[list_idx + 1].0;
                let down_btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            height: px(25),
                            width: px(22),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(px(4)),
                        }
                        SwapFluentModifiersBtn { a: {*mod_idx}, b: {next_mod} }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_swap_fluent_modifiers)
                        Children [
                            @{icons::icon(Icon::ArrowDown, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(row_ent).add_child(down_btn);
            }

            let reset_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        height: px(25),
                        width: px(22),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border_radius: BorderRadius::all(px(4)),
                    }
                    RemoveFluentModifierBtn({*mod_idx})
                    Tooltip("Remove item")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_remove_fluent_modifier)
                    Children [
                        @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(row_ent).add_child(reset_btn);
            commands.entity(card).add_child(row_ent);
        }
    }

    commands.entity(parent).add_child(card);
}
