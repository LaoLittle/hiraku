use super::conditions::{
    active_condition_tree, commit_condition_tree_edit, resolve_condition_tree,
};
use super::fluent::{
    default_fluent_method_args, fluent_group_rank, fluent_property_display_label,
    insert_fluent_modifier_smart, set_fluent_exclusive_group_modifier,
};
use super::operations::default_action_arg_expr;
use super::persistence::{collect_project_profile_keys, collect_script_variables};
use super::state::{
    ConditionDraftCache, DropdownOption, DropdownOptionItem, DropdownTarget, DropdownTrigger,
    InspectorDropdownFilterInput, InspectorDropdownFilterRow, InspectorDropdownListBody,
    InspectorDropdownRoot, InspectorDropdownScrollArea, InspectorDropdownState, InspectorState,
    UI_ROLE_PRESETS,
};
use crate::model::command_list::promote_to_fluent_call;
use crate::model::{
    BUILTIN_CONDITION_QUERIES, CommandFields, ConditionNode, ConditionOp, EditorProject,
    FluentModifierCall, active_task_candidates_before, collect_project_functions,
    script_handles_for_type, story_fluent_schema,
};
use crate::theme::colors;
use bevy::feathers::constants::fonts;
use bevy::feathers::controls::{FeathersTextInput, FeathersTextInputContainer};
use bevy::input_focus::InputFocus;
use bevy::picking::cursor::EntityCursor;
use bevy::picking::hover::HoverMap;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange};
use bevy::window::{PrimaryWindow, RequestRedraw, SystemCursorIcon};
use hiraku_engine::authoring::{
    AssetHint, FluentCardinality, FluentMethodSchema, FluentParamKind, FluentParamSchema,
};

/// Floating schema/enum/asset dropdown mounted directly under `WorkbenchRootNode` so it never clips.
pub fn inspector_dropdown_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            min_width: px(210),
            max_width: px(320),
            max_height: px(300),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(4)),
            row_gap: px(4),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
            overflow: Overflow::clip(),
        }
        ZIndex(135)
        InspectorDropdownRoot
        BackgroundColor({Color::srgb(0.105, 0.118, 0.138)})
        BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.65))
        Pickable::default()
        Children [
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::None,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
            }
            InspectorDropdownFilterRow
            Children [
                @FeathersTextInputContainer
                Node {
                    width: percent(100),
                    min_height: px(24),
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @FeathersTextInput
                    InspectorDropdownFilterInput
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    on(on_dropdown_filter_changed)
                ]
            ]
            --
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_shrink: 1.0,
                min_height: px(0),
                max_height: px(256),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
            }
            InspectorDropdownScrollArea
            ScrollPosition::default()
            Pickable::default()
            Children [
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(2),
                }
                InspectorDropdownListBody
            ]
        ]
    }
}

pub(super) fn on_dropdown_trigger_press(
    mut press: On<PointerPress>,
    q_triggers: Query<(&DropdownTrigger, &UiGlobalTransform, &ComputedNode)>,
    state: Res<InspectorState>,
    project: Res<EditorProject>,
    mut dropdown: ResMut<InspectorDropdownState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok((trigger, tf, computed)) = q_triggers.get(press.event_target()) else {
        return;
    };
    press.propagate(false);

    if dropdown.open && dropdown.target == trigger.target {
        dropdown.open = false;
        dropdown.revision = dropdown.revision.wrapping_add(1);
        return;
    }

    let Some(draft) = state.draft.as_ref() else {
        return;
    };
    let options = build_dropdown_options(
        &trigger.target,
        draft,
        &project,
        state.condition_draft.as_ref(),
    );
    if options.is_empty() {
        dropdown.open = false;
        dropdown.revision = dropdown.revision.wrapping_add(1);
        return;
    }

    let inv = computed.inverse_scale_factor();
    let (_, _, center) = tf.to_scale_angle_translation();
    let half = computed.size() * 0.5;
    dropdown.open = true;
    dropdown.just_opened = true;
    dropdown.target = trigger.target.clone();
    dropdown.items = options;
    dropdown.filter.clear();
    dropdown.anchor_below = Vec2::new((center.x - half.x) * inv, (center.y + half.y) * inv + 4.0);
    dropdown.anchor_above_y = (center.y - half.y) * inv - 4.0;
    dropdown.anchor_width = (computed.size().x * inv).max(210.0);
    dropdown.last_project_revision = project.revision;
    dropdown.last_selected_command = project.selected_command;
    dropdown.last_active_script = project.active_tab.clone();
    dropdown.last_tab = state.tab;
    dropdown.revision = dropdown.revision.wrapping_add(1);
    dropdown.list_revision = dropdown.list_revision.wrapping_add(1);
}

pub(super) fn build_dropdown_options(
    target: &DropdownTarget,
    draft: &CommandFields,
    project: &EditorProject,
    condition_draft: Option<&ConditionDraftCache>,
) -> Vec<DropdownOption> {
    let schema = story_fluent_schema();
    match target {
        DropdownTarget::BackgroundTransition => {
            let current = match draft {
                CommandFields::Background { transition, .. } => transition.trim(),
                _ => "",
            };
            let Some(en) = schema.enum_schema("PictureTransition") else {
                return Vec::new();
            };
            en.variants
                .iter()
                .map(|v| {
                    let val = format!(".{}", v.name);
                    DropdownOption {
                        selected: current == val,
                        label: val.clone(),
                        insert_value: val,
                        detail: "PictureTransition".to_string(),
                    }
                })
                .collect()
        }
        DropdownTarget::DialogueSpeaker => {
            let current = match draft {
                CommandFields::Dialogue { speaker, .. } => speaker.trim(),
                _ => "",
            };
            project
                .assets
                .engine_catalog
                .characters
                .iter()
                .map(|c| DropdownOption {
                    selected: current.eq_ignore_ascii_case(&c.id)
                        || current.eq_ignore_ascii_case(&c.display_name),
                    label: if c.display_name.is_empty() || c.display_name == c.id {
                        c.id.clone()
                    } else {
                        format!("{} ({})", c.id, c.display_name)
                    },
                    insert_value: c.id.clone(),
                    detail: format!("{} poses", c.poses.len()),
                })
                .collect()
        }
        DropdownTarget::CharacterQuickMotion | DropdownTarget::CharacterQuickPlay => {
            let actor_id = match draft {
                CommandFields::Character { name, .. } => {
                    let t = name.trim();
                    (!t.is_empty()).then_some(t)
                }
                _ => None,
            };
            let is_play = matches!(target, DropdownTarget::CharacterQuickPlay);
            let mut opts = collect_character_motion_options(project, actor_id, "");
            if !is_play {
                opts.push(DropdownOption {
                    selected: false,
                    label: ".stopMotion()".to_string(),
                    insert_value: "__stopMotion__".to_string(),
                    detail: "stop active motion".to_string(),
                });
            }
            opts
        }
        DropdownTarget::FluentRootArg { arg_index } => {
            let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                root_args,
                ..
            } = draft
            else {
                return Vec::new();
            };
            if *receiver_is_var {
                return Vec::new();
            }
            let Some(ctor) = schema.constructor(root_callee) else {
                return Vec::new();
            };
            let Some(param) = ctor.params.get(*arg_index) else {
                return Vec::new();
            };
            let current = root_args.get(*arg_index).map(String::as_str).unwrap_or("");
            if root_callee == "ui.mount" && *arg_index == 0 {
                let mut opts = collect_ui_screen_options(project, current.trim());
                for &(val, lbl) in UI_ROLE_PRESETS {
                    opts.push(DropdownOption {
                        selected: current.trim() == val,
                        label: lbl.to_string(),
                        insert_value: val.to_string(),
                        detail: "UiRole".to_string(),
                    });
                }
                return opts;
            }
            if root_callee == "audio.volume" && *arg_index == 0 {
                return vec![
                    DropdownOption {
                        selected: current.trim() == ".bgm",
                        label: ".bgm (BGM)".to_string(),
                        insert_value: ".bgm".to_string(),
                        detail: "AudioStopTarget".to_string(),
                    },
                    DropdownOption {
                        selected: current.trim().starts_with(".named("),
                        label: ".named(\"se1\")".to_string(),
                        insert_value: ".named(\"se1\")".to_string(),
                        detail: "AudioStopTarget".to_string(),
                    },
                    DropdownOption {
                        selected: current.trim().starts_with('"'),
                        label: "\"se1\"".to_string(),
                        insert_value: "\"se1\"".to_string(),
                        detail: "Channel String".to_string(),
                    },
                ];
            }
            options_for_param(param, current, project, None)
        }
        DropdownTarget::FluentModifierArg {
            mod_index,
            arg_index,
        } => {
            let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                builder_type,
                root_args,
                modifiers,
                ..
            } = draft
            else {
                return Vec::new();
            };
            let mut cur_builder = builder_type.as_str();
            let mut found_param = None;
            for (idx, m) in modifiers.iter().enumerate() {
                let Some(b) = schema.builder(cur_builder) else {
                    break;
                };
                let Some(ms) = b.methods.iter().find(|entry| entry.name == m.method) else {
                    break;
                };
                if idx == *mod_index {
                    found_param = ms.params.get(*arg_index).cloned();
                    break;
                }
                cur_builder = ms.return_type.as_str();
            }
            let Some(param) = found_param else {
                return Vec::new();
            };
            let current = modifiers
                .get(*mod_index)
                .and_then(|m| m.args.get(*arg_index))
                .map(String::as_str)
                .unwrap_or("");
            let actor_hint = infer_actor_character_id(project, root_callee, *receiver_is_var, root_args);
            options_for_param(&param, current, project, actor_hint.as_deref())
        }
        DropdownTarget::AddFluentModifier { current_builder } => {
            let Some(builder) = schema.builder(current_builder) else {
                return Vec::new();
            };
            let existing_methods: std::collections::HashSet<&str> = match draft {
                CommandFields::FluentCall { modifiers, .. } => {
                    modifiers.iter().map(|m| m.method.as_str()).collect()
                }
                _ => std::collections::HashSet::new(),
            };
            let mut methods: Vec<&FluentMethodSchema> = builder
                .methods
                .iter()
                .filter(|m| {
                    if matches!(m.name.as_str(), "await" | "commit")
                        && existing_methods.contains(m.name.as_str())
                    {
                        return false;
                    }
                    if m.property.cardinality == FluentCardinality::Singleton
                        && existing_methods.contains(m.name.as_str())
                    {
                        return false;
                    }
                    true
                })
                .collect();
            methods.sort_by(|a, b| {
                (
                    fluent_group_rank(a.property.group),
                    a.property.order,
                    a.name.as_str(),
                )
                    .cmp(&(
                        fluent_group_rank(b.property.group),
                        b.property.order,
                        b.name.as_str(),
                    ))
            });
            methods
                .into_iter()
                .map(|m| {
                    let sig = if m.params.is_empty() {
                        "()".to_string()
                    } else {
                        format!(
                            "({})",
                            m.params
                                .iter()
                                .map(short_param_kind_name)
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    };
                    let nice = fluent_property_display_label(m);
                    DropdownOption {
                        label: if nice.eq_ignore_ascii_case(&m.name) {
                            format!(".{}{sig}", m.name)
                        } else {
                            format!("{nice} · .{}{sig}", m.name)
                        },
                        insert_value: m.name.clone(),
                        detail: m.property.group.to_string(),
                        selected: false,
                    }
                })
                .collect()
        }
        DropdownTarget::AddFluentListItem {
            builder_type,
            method,
        } => {
            let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                root_args,
                ..
            } = draft
            else {
                return Vec::new();
            };
            let Some(ms) = schema
                .builder(builder_type)
                .and_then(|b| b.methods.iter().find(|entry| entry.name == *method))
            else {
                return Vec::new();
            };
            let param0 = ms.params.first().cloned().unwrap_or(FluentParamSchema {
                name: String::new(),
                kind: FluentParamKind::Any,
                optional: false,
                nullable: false,
            });
            let actor_hint =
                infer_actor_character_id(project, root_callee, *receiver_is_var, root_args);
            let mut opts = options_for_param(&param0, "", project, actor_hint.as_deref());
            if opts.is_empty() {
                let def = default_expr_for_kind(&param0.kind, project, actor_hint.as_deref());
                opts.push(DropdownOption {
                    label: def.clone(),
                    insert_value: def,
                    detail: format!(".{method}"),
                    selected: false,
                });
            }
            opts
        }
        DropdownTarget::AwaitTaskTarget => {
            let current = match draft {
                CommandFields::AwaitTask { handle, .. } => handle.trim(),
                _ => "",
            };
            let Some(doc) = project.active_doc() else {
                return Vec::new();
            };
            let cur_cmd = project.selected_command.unwrap_or(doc.commands.len());
            active_task_candidates_before(&doc.commands, cur_cmd)
                .into_iter()
                .map(|cand| DropdownOption {
                    selected: current == cand.handle,
                    label: cand.handle.clone(),
                    insert_value: cand.handle,
                    detail: format!("L{} {}", cand.line, cand.label),
                })
                .collect()
        }
        DropdownTarget::ActionCallee => {
            let current = match draft {
                CommandFields::ActionCall { callee, .. } => callee.trim(),
                _ => "",
            };
            collect_project_functions(project, project.active_tab.as_deref())
                .into_iter()
                .map(|sig| {
                    let params_str = sig
                        .params
                        .iter()
                        .map(|p| p.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let detail = if sig.is_builtin {
                        format!("builtin -> {}", sig.return_type)
                    } else {
                        sig.source_path
                            .as_deref()
                            .unwrap_or("local")
                            .to_string()
                    };
                    DropdownOption {
                        selected: current == sig.call_name,
                        label: format!("{}({params_str})", sig.call_name),
                        insert_value: sig.call_name,
                        detail,
                    }
                })
                .collect()
        }
        DropdownTarget::ActionArgVar { arg_index } => {
            let current = match draft {
                CommandFields::ActionCall { args, .. } => {
                    args.get(*arg_index).map(String::as_str).unwrap_or("").trim()
                }
                _ => "",
            };
            collect_script_variables(project)
                .into_iter()
                .map(|(name, detail)| DropdownOption {
                    selected: current == name,
                    label: name.clone(),
                    insert_value: name,
                    detail,
                })
                .collect()
        }
        DropdownTarget::ActionArgFn { arg_index } => {
            let current = match draft {
                CommandFields::ActionCall { args, .. } => {
                    args.get(*arg_index).map(String::as_str).unwrap_or("").trim()
                }
                _ => "",
            };
            collect_project_functions(project, project.active_tab.as_deref())
                .into_iter()
                .map(|sig| {
                    let default_args: Vec<String> = sig
                        .params
                        .iter()
                        .map(|p| default_action_arg_expr(&p.type_name))
                        .collect();
                    let call_expr = format!("{}({})", sig.call_name, default_args.join(", "));
                    DropdownOption {
                        selected: current.starts_with(&format!("{}(", sig.call_name)),
                        label: format!("{}(...)", sig.call_name),
                        insert_value: call_expr,
                        detail: sig.return_type,
                    }
                })
                .collect()
        }
        DropdownTarget::ActionArgUiScreen { arg_index } => {
            let current = match draft {
                CommandFields::ActionCall { args, .. } => {
                    args.get(*arg_index).map(String::as_str).unwrap_or("").trim()
                }
                _ => "",
            };
            collect_ui_screen_options(project, current)
        }
        DropdownTarget::ScopedArgUiScreen { arg_index } => {
            let current = match draft {
                CommandFields::ScopedBlock { args, .. } => {
                    args.get(*arg_index).map(String::as_str).unwrap_or("").trim()
                }
                _ => "",
            };
            collect_ui_screen_options(project, current)
        }
        DropdownTarget::FluentReceiverHandle { builder_type } => {
            let current = match draft {
                CommandFields::FluentCall { root_callee, .. } => root_callee.trim(),
                _ => "",
            };
            collect_tracked_handle_options(project, builder_type, current)
        }
        DropdownTarget::ConditionLhs { path } => {
            let current = match draft {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    let tree = resolve_condition_tree(condition_draft, project, condition);
                    match tree.node(path) {
                        Some(ConditionNode::Atom(a)) => a.lhs.clone(),
                        _ => String::new(),
                    }
                }
                _ => String::new(),
            };
            let mut opts: Vec<DropdownOption> = collect_script_variables(project)
                .into_iter()
                .map(|(name, detail)| DropdownOption {
                    selected: current.trim() == name,
                    label: name.clone(),
                    insert_value: name,
                    detail,
                })
                .collect();
            for (key, ty) in collect_project_profile_keys(project) {
                let default_val = match ty.as_str() {
                    "Int" => "0",
                    "Float" => "0.0",
                    "String" => "\"\"",
                    _ => "false",
                };
                let expr = format!("profile.read<{ty}>(\"{key}\") ?: {default_val}");
                opts.push(DropdownOption {
                    selected: current.trim() == expr,
                    label: format!("profile[\"{key}\"]"),
                    insert_value: expr,
                    detail: format!("profile {ty}"),
                });
            }
            for q in BUILTIN_CONDITION_QUERIES {
                opts.push(DropdownOption {
                    selected: current.trim() == q.expr,
                    label: q.label.to_string(),
                    insert_value: q.expr.to_string(),
                    detail: q.description.to_string(),
                });
            }
            for sig in collect_project_functions(project, project.active_tab.as_deref()) {
                if matches!(sig.return_type.as_str(), "Bool" | "Int" | "Float" | "String" | "Any") {
                    let default_args: Vec<String> = sig
                        .params
                        .iter()
                        .map(|p| default_action_arg_expr(&p.type_name))
                        .collect();
                    let call_expr = format!("{}({})", sig.call_name, default_args.join(", "));
                    opts.push(DropdownOption {
                        selected: current.trim() == call_expr,
                        label: call_expr.clone(),
                        insert_value: call_expr,
                        detail: format!("fn -> {}", sig.return_type),
                    });
                }
            }
            opts
        }
        DropdownTarget::ConditionOp { path } => {
            let current_op = match draft {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    let tree = resolve_condition_tree(condition_draft, project, condition);
                    match tree.node(path) {
                        Some(ConditionNode::Atom(a)) => Some(a.op),
                        _ => None,
                    }
                }
                _ => None,
            };
            ConditionOp::ALL
                .into_iter()
                .map(|op| DropdownOption {
                    selected: current_op == Some(op),
                    label: op.label().to_string(),
                    insert_value: op.label().to_string(),
                    detail: match op {
                        ConditionOp::Truthy => "Bool".to_string(),
                        ConditionOp::IsNull | ConditionOp::IsNotNull => "Null".to_string(),
                        _ => "Compare".to_string(),
                    },
                })
                .collect()
        }
        DropdownTarget::ConditionRhs { path } => {
            let current = match draft {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    let tree = resolve_condition_tree(condition_draft, project, condition);
                    match tree.node(path) {
                        Some(ConditionNode::Atom(a)) => a.rhs.clone(),
                        _ => String::new(),
                    }
                }
                _ => String::new(),
            };
            let mut opts: Vec<DropdownOption> = [
                ("true", "Bool literal"),
                ("false", "Bool literal"),
                ("null", "Null literal"),
                ("0", "Int literal"),
                ("1", "Int literal"),
                ("\"\"", "String literal"),
            ]
            .into_iter()
            .map(|(val, detail)| DropdownOption {
                selected: current.trim() == val,
                label: val.to_string(),
                insert_value: val.to_string(),
                detail: detail.to_string(),
            })
            .collect();
            for (name, detail) in collect_script_variables(project) {
                opts.push(DropdownOption {
                    selected: current.trim() == name,
                    label: name.clone(),
                    insert_value: name,
                    detail,
                });
            }
            opts
        }
        DropdownTarget::None => Vec::new(),
    }
}

fn short_param_kind_name(param: &FluentParamSchema) -> String {
    let base = match &param.kind {
        FluentParamKind::Bool => "Bool".to_string(),
        FluentParamKind::Int => "Int".to_string(),
        FluentParamKind::Float => "Float".to_string(),
        FluentParamKind::Duration => "Duration".to_string(),
        FluentParamKind::String { asset_hint } => match asset_hint {
            AssetHint::Character => "Character".into(),
            AssetHint::CharacterPose => "Pose".into(),
            AssetHint::CharacterMotion => "Motion".into(),
            AssetHint::Texture => "Texture".into(),
            AssetHint::Music => "Music".into(),
            AssetHint::Sfx => "SFX".into(),
            AssetHint::Voice => "Voice".into(),
            AssetHint::Movie => "Movie".into(),
            AssetHint::Stage => "Stage".into(),
            AssetHint::Effect => "Effect".into(),
            AssetHint::Script => "Script".into(),
            AssetHint::None => "String".into(),
        },
        FluentParamKind::Enum { enum_names } => enum_names.join(" | "),
        FluentParamKind::Handle { type_name } => type_name.clone(),
        FluentParamKind::Any => "Any".to_string(),
    };
    if param.optional {
        format!("{base}?")
    } else {
        base
    }
}

fn options_for_param(
    param: &FluentParamSchema,
    current: &str,
    project: &EditorProject,
    actor_char_id: Option<&str>,
) -> Vec<DropdownOption> {
    let schema = story_fluent_schema();
    match &param.kind {
        FluentParamKind::Enum { enum_names } => {
            let mut out = Vec::new();
            for enum_name in enum_names {
                if let Some(en) = schema.enum_schema(enum_name) {
                    for variant in &en.variants {
                        let insert_value = if variant.params.is_empty() {
                            format!(".{}", variant.name)
                        } else {
                            let args: Vec<String> = variant
                                .params
                                .iter()
                                .map(|pk| default_expr_for_kind(pk, project, None))
                                .collect();
                            format!(".{}({})", variant.name, args.join(", "))
                        };
                        out.push(DropdownOption {
                            selected: current.trim() == insert_value
                                || current.trim().starts_with(&format!(".{}(", variant.name)),
                            label: insert_value.clone(),
                            insert_value,
                            detail: enum_name.clone(),
                        });
                    }
                }
            }
            out
        }
        FluentParamKind::Bool => ["true", "false"]
            .into_iter()
            .map(|b| DropdownOption {
                selected: current.trim() == b,
                label: b.to_string(),
                insert_value: b.to_string(),
                detail: "Bool".to_string(),
            })
            .collect(),
        FluentParamKind::String { asset_hint } => {
            let unquoted = current.trim().trim_matches('"');
            match asset_hint {
                AssetHint::Texture => {
                    let q = if project.assets.has_texture_id(unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_texture_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "texture".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Music => {
                    let q = if project.assets.has_audio_id("bgm", unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_music_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "bgm".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Sfx => {
                    let q = if project.assets.has_audio_id("sfx", unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_sfx_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "sfx".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Voice => {
                    let q = if project.assets.has_voice_id(unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_voice_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "voice".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Movie => {
                    let q = if project.assets.has_movie_id(unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_movie_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "movie".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Character => {
                    let q = if project.assets.has_character_id(unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_character_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "character".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::CharacterPose => {
                    let mut out = Vec::new();
                    for c in &project.assets.engine_catalog.characters {
                        if let Some(target_char) = actor_char_id
                            && !c.id.eq_ignore_ascii_case(target_char)
                            && !c.display_name.eq_ignore_ascii_case(target_char)
                        {
                            continue;
                        }
                        for pose in &c.poses {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(pose));
                            out.push(DropdownOption {
                                selected: current.trim() == quoted,
                                label: pose.clone(),
                                insert_value: quoted,
                                detail: c.id.clone(),
                            });
                            if out.len() >= 120 {
                                break;
                            }
                        }
                        if out.len() >= 120 {
                            break;
                        }
                    }
                    if out.is_empty() && actor_char_id.is_some() {
                        return options_for_param(param, current, project, None);
                    }
                    out
                }
                AssetHint::CharacterMotion => {
                    collect_character_motion_options(project, actor_char_id, current)
                }
                AssetHint::Script => {
                    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
                    project
                        .documents
                        .keys()
                        .filter(|p| !project.is_ui_script(p))
                        .take(80)
                        .map(|p| {
                            let target_at = EditorProject::format_relative_script_target(active_script, p);
                            DropdownOption {
                                selected: current.trim() == target_at,
                                label: target_at.clone(),
                                insert_value: target_at,
                                detail: p.clone(),
                            }
                        })
                        .collect()
                }
                AssetHint::Stage => discover_project_assets_by_suffix(
                    &project.root,
                    &[".stage.hson", ".glb", ".gltf"],
                    64,
                )
                .into_iter()
                .map(|rel| {
                    let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(&rel));
                    DropdownOption {
                        selected: current.trim() == quoted,
                        label: rel,
                        insert_value: quoted,
                        detail: "stage".to_string(),
                    }
                })
                .collect(),
                AssetHint::Effect => discover_project_assets_by_suffix(
                    &project.root,
                    &[".effect.hson"],
                    64,
                )
                .into_iter()
                .map(|rel| {
                    let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(&rel));
                    DropdownOption {
                        selected: current.trim() == quoted,
                        label: rel,
                        insert_value: quoted,
                        detail: "effect".to_string(),
                    }
                })
                .collect(),
                _ => Vec::new(),
            }
        }
        FluentParamKind::Handle { type_name } => {
            collect_tracked_handle_options(project, type_name, current.trim())
        }
        FluentParamKind::Int | FluentParamKind::Float | FluentParamKind::Duration | FluentParamKind::Any => {
            Vec::new()
        }
    }
}

fn collect_character_motion_options(
    project: &EditorProject,
    actor_char_id: Option<&str>,
    current: &str,
) -> Vec<DropdownOption> {
    let mut out = Vec::new();
    let mut matched_kind: Option<&str> = None;
    for c in &project.assets.engine_catalog.characters {
        if let Some(target_char) = actor_char_id
            && !c.id.eq_ignore_ascii_case(target_char)
            && !c.display_name.eq_ignore_ascii_case(target_char)
        {
            continue;
        }
        matched_kind = Some(c.kind.as_str());
        for motion in &c.motions {
            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(motion));
            out.push(DropdownOption {
                selected: current.trim() == quoted,
                label: motion.clone(),
                insert_value: quoted,
                detail: format!("{} ({})", c.id, c.kind),
            });
            if out.len() >= 120 {
                break;
            }
        }
        if out.len() >= 120 {
            break;
        }
    }
    if out.is_empty() && actor_char_id.is_some() && matched_kind != Some("layered2d") {
        // Fall back to all project character motions if target actor had none declared yet.
        for c in &project.assets.engine_catalog.characters {
            for motion in &c.motions {
                let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(motion));
                out.push(DropdownOption {
                    selected: current.trim() == quoted,
                    label: motion.clone(),
                    insert_value: quoted,
                    detail: format!("{} ({})", c.id, c.kind),
                });
                if out.len() >= 64 {
                    break;
                }
            }
        }
    }
    if out.is_empty() || matched_kind == Some("layered2d") {
        for (preset, desc) in [
            ("breathe", "2D procedural breathing"),
            ("bob", "2D procedural bobbing"),
        ] {
            let quoted = format!("\"{preset}\"");
            if !out.iter().any(|o| o.insert_value == quoted) {
                out.push(DropdownOption {
                    selected: current.trim() == quoted,
                    label: preset.to_string(),
                    insert_value: quoted,
                    detail: desc.to_string(),
                });
            }
        }
    }
    out
}

pub(super) fn infer_actor_character_id(
    project: &EditorProject,
    root_callee: &str,
    receiver_is_var: bool,
    root_args: &[String],
) -> Option<String> {
    project.resolve_actor_character_id(
        project.active_tab.as_deref(),
        root_callee,
        receiver_is_var,
        root_args,
    )
}

pub(super) fn default_expr_for_kind(
    kind: &FluentParamKind,
    project: &EditorProject,
    actor_char_id: Option<&str>,
) -> String {
    let schema = story_fluent_schema();
    match kind {
        FluentParamKind::Bool => "false".into(),
        FluentParamKind::Int => "0".into(),
        FluentParamKind::Float => "1.0".into(),
        FluentParamKind::Duration => "0.5s".into(),
        FluentParamKind::String { asset_hint } => match asset_hint {
            AssetHint::CharacterPose => project
                .assets
                .engine_catalog
                .characters
                .iter()
                .find(|c| {
                    actor_char_id
                        .map(|t| c.id.eq_ignore_ascii_case(t) || c.display_name.eq_ignore_ascii_case(t))
                        .unwrap_or(true)
                })
                .and_then(|c| c.poses.first())
                .map(|p| format!("\"{}\"", crate::model::command_list::escape_hks_string(p)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::CharacterMotion => project
                .assets
                .engine_catalog
                .characters
                .iter()
                .find(|c| {
                    actor_char_id
                        .map(|t| c.id.eq_ignore_ascii_case(t) || c.display_name.eq_ignore_ascii_case(t))
                        .unwrap_or(true)
                })
                .and_then(|c| c.motions.first())
                .map(|m| format!("\"{}\"", crate::model::command_list::escape_hks_string(m)))
                .unwrap_or_else(|| "\"breathe\"".into()),
            AssetHint::Texture => project
                .assets
                .matching_texture_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Music => project
                .assets
                .matching_music_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Sfx => project
                .assets
                .matching_sfx_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Voice => project
                .assets
                .matching_voice_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Movie => project
                .assets
                .matching_movie_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Stage => discover_project_assets_by_suffix(
                &project.root,
                &[".stage.hson", ".glb", ".gltf"],
                1,
            )
            .first()
            .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
            .unwrap_or_else(|| "\"room.stage.hson\"".into()),
            AssetHint::Effect => discover_project_assets_by_suffix(
                &project.root,
                &[".effect.hson"],
                1,
            )
            .first()
            .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
            .unwrap_or_else(|| "\"effect\"".into()),
            _ => "\"\"".into(),
        },
        FluentParamKind::Enum { enum_names } => enum_names
            .first()
            .and_then(|en| schema.enum_schema(en))
            .and_then(|en| en.variants.first())
            .map(|v| {
                if v.params.is_empty() {
                    format!(".{}", v.name)
                } else {
                    let args: Vec<String> = v
                        .params
                        .iter()
                        .map(|pk| default_expr_for_kind(pk, project, None))
                        .collect();
                    format!(".{}({})", v.name, args.join(", "))
                }
            })
            .unwrap_or_else(|| ".".into()),
        FluentParamKind::Handle { type_name } => {
            if type_name == "PostProcess" {
                ".identity".into()
            } else {
                collect_tracked_handle_options(project, type_name, "")
                    .into_iter()
                    .next()
                    .map(|o| o.insert_value)
                    .unwrap_or_else(|| match type_name.as_str() {
                        "Stage" => "room".into(),
                        "Countdown" => "timer".into(),
                        "MountedUi" => "hud".into(),
                        "MovieOperation" => "movie_op".into(),
                        "Actor" => "actor".into(),
                        _ => "handle".into(),
                    })
            }
        }
        FluentParamKind::Any => "\"\"".into(),
    }
}

pub(super) fn dismiss_dropdown_on_context_or_input(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_root: Query<Entity, With<InspectorDropdownRoot>>,
    state: Res<InspectorState>,
    project: Res<EditorProject>,
    mut dropdown: ResMut<InspectorDropdownState>,
) {
    if !dropdown.open {
        dropdown.just_opened = false;
        return;
    }
    if dropdown.just_opened {
        dropdown.just_opened = false;
        return;
    }
    let context_changed = dropdown.last_tab != state.tab
        || dropdown.last_selected_command != project.selected_command
        || dropdown.last_active_script != project.active_tab;
    if context_changed || keys.just_pressed(KeyCode::Escape) {
        dropdown.open = false;
        dropdown.revision = dropdown.revision.wrapping_add(1);
        return;
    }
    if mouse.just_pressed(MouseButton::Left) {
        let Ok(root_ent) = q_root.single() else {
            return;
        };
        let inside_dropdown = hover_map.values().any(|map| {
            map.keys().any(|&ent| {
                ent == root_ent || parents.iter_ancestors(ent).any(|anc| anc == root_ent)
            })
        });
        if !inside_dropdown {
            dropdown.open = false;
            dropdown.revision = dropdown.revision.wrapping_add(1);
        }
    }
}

const DROPDOWN_FILTER_THRESHOLD: usize = 8;

pub(super) fn filter_dropdown_indices(items: &[DropdownOption], filter: &str) -> Vec<usize> {
    let q = filter.trim().to_ascii_lowercase();
    if q.is_empty() {
        return (0..items.len()).collect();
    }
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item.label.to_ascii_lowercase().contains(&q)
                || item.detail.to_ascii_lowercase().contains(&q)
                || item.insert_value.to_ascii_lowercase().contains(&q)
        })
        .map(|(idx, _)| idx)
        .collect()
}

pub(super) fn compute_dropdown_popup_rect(
    item_count: usize,
    anchor_below: Vec2,
    anchor_above_y: f32,
    anchor_width: f32,
    win_size: Vec2,
) -> (f32, f32, f32, bool) {
    let has_filter = item_count > DROPDOWN_FILTER_THRESHOLD;
    let list_h = ((item_count.min(9) as f32) * 26.0 + 4.0).min(256.0);
    let est_h = list_h + if has_filter { 34.0 } else { 0.0 } + 10.0;
    let width = anchor_width.clamp(210.0, 320.0);
    let x = anchor_below.x.clamp(8.0, (win_size.x - width - 8.0).max(8.0));
    let y = if anchor_below.y + est_h > win_size.y - 12.0 {
        (anchor_above_y - est_h).max(8.0)
    } else {
        anchor_below.y.max(8.0)
    };
    let y = y.clamp(8.0, (win_size.y - est_h - 8.0).max(8.0));
    (x, y, width, has_filter)
}

fn on_dropdown_filter_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_input: Query<&EditableText, With<InspectorDropdownFilterInput>>,
    mut dropdown: ResMut<InspectorDropdownState>,
) {
    if !dropdown.open || focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok(editable) = q_input.get(change.event_target()) else {
        return;
    };
    let next = editable.value().to_string();
    if dropdown.filter != next {
        dropdown.filter = next;
        dropdown.list_revision = dropdown.list_revision.wrapping_add(1);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn rebuild_dropdown_overlay_on_change(
    mut commands: Commands,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut focus: ResMut<InputFocus>,
    mut dropdown: ResMut<InspectorDropdownState>,
    mut q_root: Query<&mut Node, (With<InspectorDropdownRoot>, Without<InspectorDropdownFilterRow>)>,
    mut q_filter_row: Query<
        &mut Node,
        (With<InspectorDropdownFilterRow>, Without<InspectorDropdownRoot>),
    >,
    mut q_filter_input: Query<(Entity, &mut EditableText), With<InspectorDropdownFilterInput>>,
    mut q_scroll: Query<&mut ScrollPosition, With<InspectorDropdownScrollArea>>,
    q_list_body: Query<Entity, With<InspectorDropdownListBody>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let rev_changed = dropdown.last_built_revision != dropdown.revision;
    let list_changed = dropdown.last_built_list_revision != dropdown.list_revision;
    if !rev_changed && !list_changed {
        return;
    }
    dropdown.last_built_revision = dropdown.revision;
    dropdown.last_built_list_revision = dropdown.list_revision;

    let Ok(mut style) = q_root.single_mut() else {
        return;
    };
    let Ok(list_body) = q_list_body.single() else {
        return;
    };

    if !dropdown.open || dropdown.items.is_empty() {
        commands.entity(list_body).despawn_children();
        if let Ok(mut scroll) = q_scroll.single_mut() {
            scroll.y = 0.0;
        }
        if let Ok((input_ent, _)) = q_filter_input.single_mut()
            && focus.get() == Some(input_ent)
        {
            focus.clear();
        }
        style.display = Display::None;
        redraw.write(RequestRedraw);
        return;
    }

    if rev_changed {
        let win_size = windows
            .single()
            .map(|w| Vec2::new(w.width(), w.height()))
            .unwrap_or(Vec2::new(1540.0, 920.0));
        let (x, y, width, has_filter) = compute_dropdown_popup_rect(
            dropdown.items.len(),
            dropdown.anchor_below,
            dropdown.anchor_above_y,
            dropdown.anchor_width,
            win_size,
        );
        style.left = px(x);
        style.top = px(y);
        style.width = px(width);
        style.display = Display::Flex;

        if let Ok(mut filter_style) = q_filter_row.single_mut() {
            filter_style.display = if has_filter {
                Display::Flex
            } else {
                Display::None
            };
        }
        if let Ok((_, mut editable)) = q_filter_input.single_mut()
            && editable.value() != ""
        {
            editable.queue_edit(TextEdit::SelectAll);
            editable.queue_edit(TextEdit::Backspace);
        }
    }

    commands.entity(list_body).despawn_children();
    if let Ok(mut scroll) = q_scroll.single_mut() {
        scroll.y = 0.0;
    }
    redraw.write(RequestRedraw);

    let visible_indices = filter_dropdown_indices(&dropdown.items, &dropdown.filter);
    if visible_indices.is_empty() {
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::axes(px(8), px(6)),
                }
                Children [
                    Text("No matching items")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(list_body).add_child(empty);
        return;
    }

    for idx in visible_indices {
        let item = &dropdown.items[idx];
        let bg = if item.selected {
            colors::ROW_SELECTED_BG
        } else {
            Color::NONE
        };
        let label = item.label.clone();
        let detail = item.detail.clone();
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(8),
                    padding: UiRect::axes(px(8), px(4)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({bg})
                DropdownOptionItem { index: {idx} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_dropdown_option_over)
                on(on_dropdown_option_out)
                on(on_dropdown_option_press)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Text({detail})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(list_body).add_child(row);
    }
}

fn on_dropdown_option_over(
    over: On<PointerOver>,
    dropdown: Res<InspectorDropdownState>,
    mut q_rows: Query<(&DropdownOptionItem, &mut BackgroundColor)>,
) {
    if let Ok((item, mut bg)) = q_rows.get_mut(over.event_target())
        && dropdown.items.get(item.index).is_some_and(|opt| !opt.selected)
    {
        bg.0 = colors::ROW_HOVER;
    }
}

fn on_dropdown_option_out(
    out: On<PointerOut>,
    dropdown: Res<InspectorDropdownState>,
    mut q_rows: Query<(&DropdownOptionItem, &mut BackgroundColor)>,
) {
    if let Ok((item, mut bg)) = q_rows.get_mut(out.event_target()) {
        let selected = dropdown.items.get(item.index).is_some_and(|opt| opt.selected);
        bg.0 = if selected {
            colors::ROW_SELECTED_BG
        } else {
            Color::NONE
        };
    }
}

fn on_dropdown_option_press(
    mut press: On<PointerPress>,
    q_rows: Query<&DropdownOptionItem>,
    mut dropdown: ResMut<InspectorDropdownState>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(row) = q_rows.get(press.event_target()) else {
        return;
    };
    let Some(opt) = dropdown.items.get(row.index).cloned() else {
        return;
    };
    let target = dropdown.target.clone();
    dropdown.open = false;
    dropdown.revision = dropdown.revision.wrapping_add(1);
    press.propagate(false);

    let Some(draft) = state.draft.as_mut() else {
        return;
    };
    let schema = story_fluent_schema();
    match target {
        DropdownTarget::BackgroundTransition => {
            if let CommandFields::Background { transition, .. } = draft {
                *transition = opt.insert_value;
            }
        }
        DropdownTarget::DialogueSpeaker => {
            if let CommandFields::Dialogue { speaker, .. } = draft {
                *speaker = opt.insert_value;
            }
        }
        DropdownTarget::CharacterQuickMotion | DropdownTarget::CharacterQuickPlay => {
            let is_play = matches!(target, DropdownTarget::CharacterQuickPlay);
            if !matches!(draft, CommandFields::FluentCall { .. })
                && let Some(promoted) = promote_to_fluent_call(draft)
            {
                *draft = promoted;
            }
            if let CommandFields::FluentCall { modifiers, .. } = draft {
                let new_mod = if opt.insert_value == "__stopMotion__" {
                    FluentModifierCall {
                        method: "stopMotion".to_string(),
                        args: Vec::new(),
                    }
                } else {
                    FluentModifierCall {
                        method: if is_play { "play" } else { "motion" }.to_string(),
                        args: vec![opt.insert_value],
                    }
                };
                insert_fluent_modifier_smart(modifiers, new_mod, false);
            }
        }
        DropdownTarget::FluentRootArg { arg_index } => {
            if let CommandFields::FluentCall { root_args, .. } = draft
                && let Some(slot) = root_args.get_mut(arg_index)
            {
                *slot = opt.insert_value;
            }
        }
        DropdownTarget::FluentModifierArg {
            mod_index,
            arg_index,
        } => {
            if let CommandFields::FluentCall { modifiers, .. } = draft
                && let Some(m) = modifiers.get_mut(mod_index)
                && let Some(slot) = m.args.get_mut(arg_index)
            {
                *slot = opt.insert_value;
            }
        }
        DropdownTarget::AddFluentModifier { current_builder } => {
            if !matches!(draft, CommandFields::FluentCall { .. })
                && let Some(promoted) = promote_to_fluent_call(draft)
            {
                *draft = promoted;
            }
            if let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                root_args,
                modifiers,
                ..
            } = draft
                && let Some(builder) = schema.builder(&current_builder)
                && let Some(ms) = builder.methods.iter().find(|entry| entry.name == opt.insert_value)
            {
                let actor_hint = infer_actor_character_id(
                    &project,
                    root_callee,
                    *receiver_is_var,
                    root_args,
                );
                let default_args = default_fluent_method_args(ms, &project, actor_hint.as_deref());
                let new_mod = FluentModifierCall {
                    method: ms.name.clone(),
                    args: default_args,
                };
                match ms.property.cardinality {
                    FluentCardinality::ExclusiveGroup(gk) => {
                        let group_methods: Vec<String> = builder
                            .methods
                            .iter()
                            .filter(|entry| {
                                entry.property.cardinality == FluentCardinality::ExclusiveGroup(gk)
                            })
                            .map(|entry| entry.name.clone())
                            .collect();
                        set_fluent_exclusive_group_modifier(modifiers, &group_methods, Some(new_mod));
                    }
                    FluentCardinality::OrderedList => {
                        insert_fluent_modifier_smart(modifiers, new_mod, true);
                    }
                    _ => {
                        insert_fluent_modifier_smart(modifiers, new_mod, false);
                    }
                }
            }
        }
        DropdownTarget::AddFluentListItem {
            builder_type,
            method,
        } => {
            if let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                root_args,
                modifiers,
                ..
            } = draft
            {
                let mut args = vec![opt.insert_value];
                if let Some(ms) = schema
                    .builder(&builder_type)
                    .and_then(|b| b.methods.iter().find(|entry| entry.name == method))
                {
                    let actor_hint = infer_actor_character_id(
                        &project,
                        root_callee,
                        *receiver_is_var,
                        root_args,
                    );
                    for p in ms.params.iter().skip(1).filter(|p| !p.optional) {
                        args.push(default_expr_for_kind(
                            &p.kind,
                            &project,
                            actor_hint.as_deref(),
                        ));
                    }
                }
                let new_mod = FluentModifierCall { method, args };
                insert_fluent_modifier_smart(modifiers, new_mod, true);
            }
        }
        DropdownTarget::AwaitTaskTarget => {
            if let CommandFields::AwaitTask { handle, .. } = draft {
                *handle = opt.insert_value;
            }
        }
        DropdownTarget::ActionCallee => {
            if let CommandFields::ActionCall { callee, args, .. } = draft {
                *callee = opt.insert_value.clone();
                if let Some(sig) = collect_project_functions(&project, project.active_tab.as_deref())
                    .into_iter()
                    .find(|s| s.call_name == opt.insert_value)
                {
                    let target_count = sig.params.len();
                    while args.len() < target_count {
                        let p = &sig.params[args.len()];
                        args.push(default_action_arg_expr(&p.type_name));
                    }
                }
            }
        }
        DropdownTarget::ActionArgVar { arg_index }
        | DropdownTarget::ActionArgFn { arg_index }
        | DropdownTarget::ActionArgUiScreen { arg_index } => {
            if let CommandFields::ActionCall { args, .. } = draft
                && let Some(slot) = args.get_mut(arg_index)
            {
                *slot = opt.insert_value;
            }
        }
        DropdownTarget::ScopedArgUiScreen { arg_index } => {
            if let CommandFields::ScopedBlock { args, .. } = draft {
                while args.len() <= arg_index {
                    args.push(String::new());
                }
                args[arg_index] = opt.insert_value;
            }
        }
        DropdownTarget::FluentReceiverHandle { .. } => {
            if let CommandFields::FluentCall { root_callee, .. } = draft {
                *root_callee = opt.insert_value;
            }
        }
        DropdownTarget::ConditionLhs { path } => {
            let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            }) else {
                return;
            };
            let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
            if let Some(ConditionNode::Atom(a)) = tree.node_mut(&path) {
                a.lhs = opt.insert_value;
                commit_condition_tree_edit(&mut state, &mut project, tree, true);
            }
            return;
        }
        DropdownTarget::ConditionOp { path } => {
            let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            }) else {
                return;
            };
            if let Some(new_op) = ConditionOp::ALL
                .into_iter()
                .find(|op| op.label() == opt.insert_value)
            {
                let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
                if let Some(ConditionNode::Atom(a)) = tree.node_mut(&path) {
                    a.op = new_op;
                    if !new_op.takes_rhs() {
                        a.rhs.clear();
                    } else if a.rhs.trim().is_empty() {
                        a.rhs = if a.lhs.contains("<Bool>") {
                            "true".to_string()
                        } else if a.lhs.contains("<String>") {
                            "\"\"".to_string()
                        } else {
                            "0".to_string()
                        };
                    }
                    commit_condition_tree_edit(&mut state, &mut project, tree, true);
                }
            }
            return;
        }
        DropdownTarget::ConditionRhs { path } => {
            let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            }) else {
                return;
            };
            let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
            if let Some(ConditionNode::Atom(a)) = tree.node_mut(&path) {
                a.rhs = opt.insert_value;
                commit_condition_tree_edit(&mut state, &mut project, tree, true);
            }
            return;
        }
        DropdownTarget::None => return,
    }

    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
}

fn collect_ui_screen_options(project: &EditorProject, current: &str) -> Vec<DropdownOption> {
    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
    project
        .assets
        .ui_scripts
        .iter()
        .map(|path| {
            let mod_ref = EditorProject::format_relative_script_target(active_script, path);
            let fn_name = project
                .documents
                .get(path)
                .and_then(|d| hiraku_script::parse_program(&d.source).ok())
                .and_then(|p| hiraku_ui::exported_ui_functions(&p).into_iter().next())
                .unwrap_or_else(|| "view".to_string());
            let expr = format!("{mod_ref}.{fn_name}");
            let root_mod = path.trim_end_matches(".hks").replace('/', ".");
            let alt_root = format!("@root.{root_mod}.{fn_name}");
            let alt_short = format!("@{root_mod}.{fn_name}");
            DropdownOption {
                selected: current == expr || current == alt_root || current == alt_short,
                label: expr.clone(),
                insert_value: expr,
                detail: path.clone(),
            }
        })
        .collect()
}

fn collect_tracked_handle_options(
    project: &EditorProject,
    type_name: &str,
    current: &str,
) -> Vec<DropdownOption> {
    let Some(doc) = project.active_doc() else {
        return Vec::new();
    };
    let cur_line = project
        .selected_command
        .and_then(|id| doc.commands.iter().find(|c| c.id == id))
        .map(|c| c.line);
    let mut handles = script_handles_for_type(&doc.source, type_name, cur_line);
    if handles.is_empty() && cur_line.is_some() {
        handles = script_handles_for_type(&doc.source, type_name, None);
    }
    handles
        .into_iter()
        .map(|name| DropdownOption {
            selected: current == name,
            label: name.clone(),
            insert_value: name,
            detail: type_name.to_string(),
        })
        .collect()
}

fn discover_project_assets_by_suffix(
    root: &std::path::Path,
    suffixes: &[&str],
    limit: usize,
) -> Vec<String> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        suffixes: &[&str],
        out: &mut Vec<String>,
        limit: usize,
    ) {
        if out.len() >= limit {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<std::path::PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            if out.len() >= limit {
                break;
            }
            if p.is_dir() {
                let skip = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| matches!(n, ".git" | "target" | "temp" | "node_modules"));
                if !skip {
                    walk(root, &p, suffixes, out, limit);
                }
            } else if let Some(rel) = p.strip_prefix(root).ok().and_then(|r| r.to_str()) {
                let norm = rel.replace('\\', "/");
                if suffixes.iter().any(|s| norm.ends_with(s)) {
                    out.push(norm);
                }
            }
        }
    }
    let mut out = Vec::new();
    if root.exists() {
        walk(root, root, suffixes, &mut out, limit);
    }
    out
}
