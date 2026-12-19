use bevy::prelude::*;
use hiraku_engine::authoring::{
    AssetHint, FluentCardinality, FluentMethodSchema, FluentParamKind, FluentParamSchema,
};

use crate::model::authoring::AuthoringIndex;
use crate::model::command_list::expand_compact_fluent_view;
use crate::model::{
    BUILTIN_CONDITION_QUERIES, CommandFields, ConditionNode, ConditionOp, EditorProject,
    active_task_candidates_before, collect_project_functions, script_handles_for_type,
    story_fluent_schema,
};
#[cfg(test)]
use crate::ui::widgets::DROPDOWN_FILTER_THRESHOLD;
use crate::ui::widgets::{
    DropdownOption as WidgetDropdownOption, DropdownSelected,
    DropdownSpec, PickerKind, PropertyPickerRequested, spawn_dropdown_overlay,
};

use super::apply::apply_dropdown_selection;
use super::conditions::resolve_condition_tree;
use super::fluent::{fluent_group_rank, fluent_property_display_label};
use super::persistence::{
    collect_project_profile_keys, collect_project_save_slots, collect_script_variables,
};
use super::state::{
    ActiveInspectorDropdownTarget, ConditionDraftCache, DropdownOption, DropdownTarget,
    DropdownTrigger, InspectorDropdownRoot, InspectorField, InspectorState, UI_ROLE_PRESETS,
};

/// Compatibility anchor mounted in `layout.rs`; live Inspector dropdowns spawn dynamically through
/// [`crate::ui::widgets::spawn_dropdown_overlay`] with multi-window clamping and `OverlayStack`.
pub fn inspector_dropdown_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            display: Display::None,
        }
        InspectorDropdownRoot
    }
}

#[cfg(test)]
pub(super) fn compute_dropdown_popup_rect(
    item_count: usize,
    anchor_below: Vec2,
    anchor_above_y: f32,
    anchor_width: f32,
    window_size: Vec2,
) -> (f32, f32, f32, bool) {
    let has_filter = item_count >= DROPDOWN_FILTER_THRESHOLD;
    let width = anchor_width.clamp(210.0, 320.0);
    let est_h = ((item_count as f32 * 24.0) + if has_filter { 34.0 } else { 8.0 }).min(300.0);
    let margin = 8.0f32;
    let x = anchor_below
        .x
        .clamp(margin, (window_size.x - width - margin).max(margin));
    let y = if anchor_below.y + est_h > window_size.y - margin && anchor_above_y - est_h >= margin {
        anchor_above_y - est_h
    } else {
        anchor_below
            .y
            .clamp(margin, (window_size.y - est_h - margin).max(margin))
    };
    (x, y, width, has_filter)
}

#[cfg(test)]
pub(super) fn filter_dropdown_indices(items: &[DropdownOption], filter: &str) -> Vec<usize> {
    let needle = filter.trim().to_ascii_lowercase();
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            needle.is_empty()
                || item.label.to_ascii_lowercase().contains(&needle)
                || item.insert_value.to_ascii_lowercase().contains(&needle)
                || item.detail.to_ascii_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect()
}

pub(super) fn infer_actor_character_id(
    project: &EditorProject,
    root_callee: &str,
    receiver_is_var: bool,
    root_args: &[String],
) -> Option<String> {
    if !receiver_is_var && root_callee == "char" {
        return root_args
            .first()
            .map(|s| s.trim().trim_matches('"').to_string())
            .filter(|s| !s.is_empty());
    }
    if receiver_is_var {
        let bindings = project.collect_actor_bindings();
        if let Some(id) = bindings.get(root_callee.trim()) {
            return Some(id.clone());
        }
    }
    None
}

pub(super) fn default_expr_for_kind(
    kind: &FluentParamKind,
    project: &EditorProject,
    actor_hint: Option<&str>,
) -> String {
    match kind {
        FluentParamKind::Bool => "true".to_string(),
        FluentParamKind::Int => "0".to_string(),
        FluentParamKind::Float => "1.0".to_string(),
        FluentParamKind::Duration => "0.5s".to_string(),
        FluentParamKind::Enum { enum_names } => {
            let schema = story_fluent_schema();
            let chosen = enum_names
                .iter()
                .filter_map(|en| schema.enum_schema(en))
                .flat_map(|es| es.variants.iter().map(move |v| (es.name.as_str(), v)))
                .find(|(_, v)| v.params.is_empty())
                .or_else(|| {
                    enum_names
                        .iter()
                        .filter_map(|en| schema.enum_schema(en))
                        .flat_map(|es| es.variants.iter().map(move |v| (es.name.as_str(), v)))
                        .next()
                });
            match chosen {
                Some((_, v)) if v.params.is_empty() => format!(".{}", v.name),
                Some(("Point", v)) if v.name == "pos" => ".pos(0.0, 0.0)".to_string(),
                Some(("Point", v)) if v.name == "rel" => ".rel(50.0, 50.0)".to_string(),
                Some((_, v)) => {
                    let args = v
                        .params
                        .iter()
                        .map(|p| default_expr_for_kind(p, project, actor_hint))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(".{}({args})", v.name)
                }
                None => ".default".to_string(),
            }
        }
        FluentParamKind::Handle { type_name } => project
            .active_doc()
            .and_then(|d| {
                script_handles_for_type(&d.source, type_name, None)
                    .into_iter()
                    .next()
            })
            .unwrap_or_else(|| type_name.to_ascii_lowercase()),
        FluentParamKind::String { asset_hint } => match asset_hint {
            AssetHint::Texture => project
                .assets
                .default_background_id()
                .map(|s| format!("\"{s}\""))
                .unwrap_or_else(|| "\"bg/default\"".to_string()),
            AssetHint::Character => project
                .assets
                .engine_catalog
                .characters
                .first()
                .map(|c| format!("\"{}\"", c.id))
                .unwrap_or_else(|| "\"Hero\"".to_string()),
            AssetHint::CharacterPose => actor_hint
                .and_then(|id| {
                    project
                        .assets
                        .engine_catalog
                        .characters
                        .iter()
                        .find(|c| c.id.eq_ignore_ascii_case(id))
                })
                .and_then(|c| c.poses.first())
                .map(|p| format!("\"{p}\""))
                .unwrap_or_else(|| "\"neutral\"".to_string()),
            AssetHint::CharacterMotion => actor_hint
                .and_then(|id| {
                    project
                        .assets
                        .engine_catalog
                        .characters
                        .iter()
                        .find(|c| c.id.eq_ignore_ascii_case(id))
                })
                .and_then(|c| c.motions.first())
                .map(|m| format!("\"{m}\""))
                .unwrap_or_else(|| "\"idle\"".to_string()),
            AssetHint::Music => project
                .assets
                .engine_catalog
                .music
                .first()
                .map(|m| format!("\"{}\"", m.id))
                .unwrap_or_else(|| "\"theme\"".to_string()),
            AssetHint::Sfx => project
                .assets
                .engine_catalog
                .sfx
                .first()
                .map(|s| format!("\"{}\"", s.id))
                .unwrap_or_else(|| "\"click\"".to_string()),
            AssetHint::Voice => project
                .assets
                .engine_catalog
                .voices
                .first()
                .map(|v| format!("\"{}\"", v.id))
                .unwrap_or_else(|| "\"v001\"".to_string()),
            AssetHint::Movie => project
                .assets
                .engine_catalog
                .movies
                .first()
                .map(|m| format!("\"{}\"", m.id))
                .unwrap_or_else(|| "\"intro\"".to_string()),
            AssetHint::Stage => "\"room_3d\"".to_string(),
            AssetHint::Script => "\"startup.hks\"".to_string(),
            AssetHint::Effect => "\"bloom\"".to_string(),
            AssetHint::None => "\"\"".to_string(),
        },
        FluentParamKind::Any => "\"\"".to_string(),
    }
}

fn short_param_kind_name(param: &FluentParamSchema) -> String {
    match &param.kind {
        FluentParamKind::Bool => "Bool".into(),
        FluentParamKind::Int => "Int".into(),
        FluentParamKind::Float => "Float".into(),
        FluentParamKind::Duration => "Duration".into(),
        FluentParamKind::String { .. } => "String".into(),
        FluentParamKind::Enum { enum_names } => {
            enum_names.first().map(String::as_str).unwrap_or("Enum").into()
        }
        FluentParamKind::Handle { type_name } => type_name.clone(),
        FluentParamKind::Any => "Value".into(),
    }
}

fn collect_ui_screen_options(project: &EditorProject, current: &str) -> Vec<DropdownOption> {
    let mut index = AuthoringIndex::default();
    if !project.authoring_index.ui_screens.is_empty() {
        index = project.authoring_index.clone();
    }
    index.sync_project(project);

    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for screen in index.ui_screens.values() {
        let val = screen.canonical_selector.clone();
        if seen.insert(val.clone()) {
            out.push(DropdownOption {
                selected: current.trim() == val,
                label: val.clone(),
                insert_value: val,
                detail: screen.path.clone(),
            });
        }
    }
    for rel in &project.assets.ui_scripts {
        let val = format!(
            "@ui.{}.view",
            rel.trim_start_matches("ui/")
                .trim_end_matches(".hks")
                .replace('/', ".")
        );
        if seen.insert(val.clone()) {
            out.push(DropdownOption {
                selected: current.trim() == val,
                label: val.clone(),
                insert_value: val,
                detail: rel.clone(),
            });
        }
    }
    out
}

fn collect_character_motion_options(
    project: &EditorProject,
    actor_id: Option<&str>,
    current: &str,
) -> Vec<DropdownOption> {
    let mut opts = Vec::new();
    if let Some(id) = actor_id
        && let Some(c) = project
            .assets
            .engine_catalog
            .characters
            .iter()
            .find(|c| c.id.eq_ignore_ascii_case(id))
    {
        for m in &c.motions {
            let q = format!("\"{m}\"");
            opts.push(DropdownOption {
                selected: current.trim() == q || current.trim() == m,
                label: m.clone(),
                insert_value: q,
                detail: format!("{} motion", c.id),
            });
        }
    }
    if opts.is_empty() {
        for c in &project.assets.engine_catalog.characters {
            for m in &c.motions {
                let q = format!("\"{m}\"");
                opts.push(DropdownOption {
                    selected: current.trim() == q,
                    label: format!("{m} ({})", c.id),
                    insert_value: q,
                    detail: "CharacterMotion".into(),
                });
            }
        }
    }
    opts
}

fn options_for_asset_hint(
    hint: AssetHint,
    current: &str,
    project: &EditorProject,
    actor_hint: Option<&str>,
    quoted: bool,
) -> Vec<DropdownOption> {
    let wrap = |id: &str| {
        if quoted {
            format!("\"{id}\"")
        } else {
            id.to_string()
        }
    };
    let cur = current.trim();
    match hint {
        AssetHint::Texture => project
            .assets
            .engine_catalog
            .textures
            .iter()
            .map(|t| {
                let ins = wrap(&t.id);
                DropdownOption {
                    selected: cur == ins || cur == t.id,
                    label: t.id.clone(),
                    insert_value: ins,
                    detail: "Texture".into(),
                }
            })
            .collect(),
        AssetHint::Character => project
            .assets
            .engine_catalog
            .characters
            .iter()
            .map(|c| {
                let ins = wrap(&c.id);
                DropdownOption {
                    selected: cur == ins || cur.eq_ignore_ascii_case(&c.id),
                    label: if c.display_name.is_empty() || c.display_name == c.id {
                        c.id.clone()
                    } else {
                        format!("{} ({})", c.id, c.display_name)
                    },
                    insert_value: ins,
                    detail: format!("{} poses", c.poses.len()),
                }
            })
            .collect(),
        AssetHint::CharacterPose => {
            let mut out = Vec::new();
            if let Some(id) = actor_hint
                && let Some(c) = project
                    .assets
                    .engine_catalog
                    .characters
                    .iter()
                    .find(|c| c.id.eq_ignore_ascii_case(id))
            {
                for p in &c.poses {
                    let ins = wrap(p);
                    out.push(DropdownOption {
                        selected: cur == ins || cur == p,
                        label: p.clone(),
                        insert_value: ins,
                        detail: format!("{} pose", c.id),
                    });
                }
            }
            if out.is_empty() {
                for c in &project.assets.engine_catalog.characters {
                    for p in c.poses.iter().take(12) {
                        let ins = wrap(p);
                        out.push(DropdownOption {
                            selected: cur == ins,
                            label: format!("{p} ({})", c.id),
                            insert_value: ins,
                            detail: "Pose".into(),
                        });
                    }
                }
            }
            out
        }
        AssetHint::CharacterMotion => collect_character_motion_options(project, actor_hint, cur),
        AssetHint::Music => project
            .assets
            .engine_catalog
            .music
            .iter()
            .map(|m| {
                let ins = wrap(&m.id);
                DropdownOption {
                    selected: cur == ins || cur == m.id,
                    label: m.id.clone(),
                    insert_value: ins,
                    detail: "Music".into(),
                }
            })
            .collect(),
        AssetHint::Sfx => project
            .assets
            .engine_catalog
            .sfx
            .iter()
            .map(|s| {
                let ins = wrap(&s.id);
                DropdownOption {
                    selected: cur == ins || cur == s.id,
                    label: s.id.clone(),
                    insert_value: ins,
                    detail: "SFX".into(),
                }
            })
            .collect(),
        AssetHint::Voice => project
            .assets
            .engine_catalog
            .voices
            .iter()
            .take(64)
            .map(|v| {
                let ins = wrap(&v.id);
                DropdownOption {
                    selected: cur == ins || cur == v.id,
                    label: v.id.clone(),
                    insert_value: ins,
                    detail: "Voice".into(),
                }
            })
            .collect(),
        AssetHint::Movie => project
            .assets
            .engine_catalog
            .movies
            .iter()
            .map(|m| {
                let ins = wrap(&m.id);
                DropdownOption {
                    selected: cur == ins || cur == m.id,
                    label: m.id.clone(),
                    insert_value: ins,
                    detail: "Movie".into(),
                }
            })
            .collect(),
        AssetHint::Stage | AssetHint::Script | AssetHint::Effect | AssetHint::None => Vec::new(),
    }
}

fn options_for_param(
    param: &FluentParamSchema,
    current: &str,
    project: &EditorProject,
    actor_hint: Option<&str>,
) -> Vec<DropdownOption> {
    let schema = story_fluent_schema();
    match &param.kind {
        FluentParamKind::Enum { enum_names } => {
            let mut out = Vec::new();
            for en in enum_names {
                if let Some(es) = schema.enum_schema(en.as_str()) {
                    for v in &es.variants {
                        let val = format!(".{}", v.name);
                        out.push(DropdownOption {
                            selected: current.trim() == val,
                            label: val.clone(),
                            insert_value: val,
                            detail: en.clone(),
                        });
                    }
                }
            }
            out
        }
        FluentParamKind::Bool => vec![
            DropdownOption {
                selected: current.trim() == "true",
                label: "true".into(),
                insert_value: "true".into(),
                detail: "Bool".into(),
            },
            DropdownOption {
                selected: current.trim() == "false",
                label: "false".into(),
                insert_value: "false".into(),
                detail: "Bool".into(),
            },
        ],
        FluentParamKind::Handle { type_name } => project
            .active_doc()
            .map(|doc| {
                script_handles_for_type(&doc.source, type_name, None)
                    .into_iter()
                    .map(|h| DropdownOption {
                        selected: current.trim() == h,
                        label: h.clone(),
                        insert_value: h,
                        detail: type_name.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        FluentParamKind::String { asset_hint } => {
            options_for_asset_hint(*asset_hint, current, project, actor_hint, true)
        }
        _ => Vec::new(),
    }
}

fn build_picker_kind_options(
    key: &InspectorField,
    kind: &PickerKind,
    current: &str,
    draft: &CommandFields,
    project: &EditorProject,
) -> Vec<DropdownOption> {
    match kind {
        PickerKind::ProfileKey => collect_project_profile_keys(project)
            .into_iter()
            .map(|(k, detail)| DropdownOption {
                selected: current.trim() == k,
                label: k.clone(),
                insert_value: k,
                detail,
            })
            .collect(),
        PickerKind::SaveSlot => {
            let mut seen = std::collections::BTreeSet::new();
            let mut out = Vec::new();
            for (slot, detail) in collect_project_save_slots(project) {
                if seen.insert(slot.clone()) {
                    out.push(DropdownOption {
                        selected: current.trim() == slot,
                        label: slot.clone(),
                        insert_value: slot,
                        detail,
                    });
                }
            }
            for preset in ["continue", "quick", "auto", "slot_1", "slot_2"] {
                if seen.insert(preset.to_string()) {
                    out.push(DropdownOption {
                        selected: current.trim() == preset,
                        label: preset.to_string(),
                        insert_value: preset.to_string(),
                        detail: "preset slot".into(),
                    });
                }
            }
            out
        }
        PickerKind::ScriptModule { include_ui } => {
            let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
            project
                .documents
                .keys()
                .filter(|p| *include_ui || !project.is_ui_script(p))
                .map(|p| {
                    let mod_ref = if project.is_ui_script(p) {
                        format!(
                            "@ui.{}",
                            p.trim_start_matches("ui/")
                                .trim_end_matches(".hks")
                                .replace('/', ".")
                        )
                    } else {
                        EditorProject::format_relative_script_target(active_script, p)
                    };
                    DropdownOption {
                        selected: current.trim() == mod_ref,
                        label: mod_ref.clone(),
                        insert_value: mod_ref,
                        detail: p.clone(),
                    }
                })
                .collect()
        }
        PickerKind::UiScreen { allow_roles } => {
            let mut opts = collect_ui_screen_options(project, current);
            if *allow_roles {
                for &(val, lbl) in UI_ROLE_PRESETS {
                    opts.push(DropdownOption {
                        selected: current.trim() == val,
                        label: lbl.to_string(),
                        insert_value: val.to_string(),
                        detail: "UiRole".into(),
                    });
                }
            }
            opts
        }
        PickerKind::TrackedHandle { builder_type } => project
            .active_doc()
            .map(|doc| {
                let line = project.selected_command_item().map(|c| c.line);
                script_handles_for_type(&doc.source, builder_type, line)
                    .into_iter()
                    .map(|h| DropdownOption {
                        selected: current.trim() == h,
                        label: h.clone(),
                        insert_value: h,
                        detail: builder_type.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PickerKind::ProjectFunction { return_filter } => {
            collect_project_functions(project, project.active_tab.as_deref())
                .into_iter()
                .filter(|sig| {
                    return_filter
                        .as_ref()
                        .is_none_or(|allowed| allowed.iter().any(|r| r == &sig.return_type))
                })
                .map(|sig| {
                    let params_str = sig
                        .params
                        .iter()
                        .map(|p| format!("{}: {}", p.name, p.type_name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let detail = match (&sig.source_path, sig.line) {
                        (Some(path), Some(line)) => {
                            format!("{} · {path}:{line}", sig.return_type)
                        }
                        (Some(path), None) => format!("{} · {path}", sig.return_type),
                        _ => format!("-> {}", sig.return_type),
                    };
                    DropdownOption {
                        selected: current.trim() == sig.call_name,
                        label: format!("{}({params_str})", sig.call_name),
                        insert_value: sig.call_name,
                        detail,
                    }
                })
                .collect()
        }
        PickerKind::TaskProducer => build_dropdown_options(
            &DropdownTarget::AwaitTaskTarget,
            draft,
            project,
            None,
        ),
        PickerKind::EnumVariants { enum_names } => {
            let schema = story_fluent_schema();
            let mut out = Vec::new();
            for en in enum_names {
                if let Some(es) = schema.enum_schema(en) {
                    for v in &es.variants {
                        let val = format!(".{}", v.name);
                        out.push(DropdownOption {
                            selected: current.trim() == val,
                            label: val.clone(),
                            insert_value: val,
                            detail: en.clone(),
                        });
                    }
                }
            }
            out
        }
        PickerKind::Asset(hint) => {
            let quoted = matches!(
                key,
                InspectorField::FluentRootArgPicker(_)
                    | InspectorField::FluentModifierArgPicker { .. }
            );
            let actor_hint = match draft {
                CommandFields::Character { name, .. } => Some(name.trim().to_string()),
                CommandFields::FluentCall {
                    root_callee,
                    receiver_is_var,
                    root_args,
                    ..
                } => infer_actor_character_id(project, root_callee, *receiver_is_var, root_args),
                _ => None,
            };
            options_for_asset_hint(*hint, current, project, actor_hint.as_deref(), quoted)
        }
    }
}

pub(super) fn build_dropdown_options(
    target: &DropdownTarget,
    draft: &CommandFields,
    project: &EditorProject,
    condition_draft: Option<&ConditionDraftCache>,
) -> Vec<DropdownOption> {
    let schema = story_fluent_schema();
    match target {
        DropdownTarget::None => Vec::new(),
        DropdownTarget::PropertyPicker { key, kind } => {
            build_picker_kind_options(key, kind, "", draft, project)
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
            let actor_hint =
                infer_actor_character_id(project, root_callee, *receiver_is_var, root_args);
            options_for_param(&param, current, project, actor_hint.as_deref())
        }
        DropdownTarget::AddFluentModifier { current_builder } => {
            let Some(builder) = schema.builder(current_builder) else {
                return Vec::new();
            };
            let promoted = expand_compact_fluent_view(draft);
            let existing_methods: std::collections::HashSet<&str> = match promoted.as_ref().unwrap_or(draft) {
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
        DropdownTarget::ConditionLhs { path } => {
            let cond = match draft {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    condition.as_str()
                }
                _ => "",
            };
            let tree = resolve_condition_tree(condition_draft, project, cond);
            let current = match tree.node(path) {
                Some(ConditionNode::Atom(a)) => a.lhs.trim().to_string(),
                _ => String::new(),
            };
            let mut opts = Vec::new();
            for (var, detail) in collect_script_variables(project) {
                opts.push(DropdownOption {
                    selected: current == var,
                    label: var.clone(),
                    insert_value: var,
                    detail,
                });
            }
            for (key, detail) in collect_project_profile_keys(project) {
                let expr = if detail.starts_with("Int") {
                    format!("profile.read<Int>(\"{key}\") ?: 0")
                } else if detail.starts_with("String") {
                    format!("profile.read<String>(\"{key}\") ?: \"\"")
                } else if detail.starts_with("Float") {
                    format!("profile.read<Float>(\"{key}\") ?: 0.0")
                } else {
                    format!("profile.read<Bool>(\"{key}\") ?: false")
                };
                opts.push(DropdownOption {
                    selected: current == expr,
                    label: format!("Profile: {key}"),
                    insert_value: expr,
                    detail: format!("Profile ({detail})"),
                });
            }
            for (slot, _) in collect_project_save_slots(project) {
                let expr = format!("storage.exists(\"{slot}\")");
                opts.push(DropdownOption {
                    selected: current == expr,
                    label: format!("Save Slot Exists: {slot}"),
                    insert_value: expr,
                    detail: "Save Slot".into(),
                });
            }
            for q in BUILTIN_CONDITION_QUERIES {
                opts.push(DropdownOption {
                    selected: current == q.expr,
                    label: q.label.to_string(),
                    insert_value: q.expr.to_string(),
                    detail: q.description.to_string(),
                });
            }
            for fn_sig in collect_project_functions(project, project.active_tab.as_deref()) {
                if fn_sig.params.is_empty() && fn_sig.return_type != "Unit" {
                    let expr = format!("{}()", fn_sig.call_name);
                    opts.push(DropdownOption {
                        selected: current == expr,
                        label: expr.clone(),
                        insert_value: expr,
                        detail: format!("Project fn -> {}", fn_sig.return_type),
                    });
                }
            }
            opts
        }
        DropdownTarget::ConditionOp { path } => {
            let cond = match draft {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    condition.as_str()
                }
                _ => "",
            };
            let tree = resolve_condition_tree(condition_draft, project, cond);
            let current = match tree.node(path) {
                Some(ConditionNode::Atom(a)) => a.op,
                _ => ConditionOp::Truthy,
            };
            ConditionOp::ALL
                .into_iter()
                .map(|op| DropdownOption {
                    selected: current == op,
                    label: op.label().to_string(),
                    insert_value: op.label().to_string(),
                    detail: if op.takes_rhs() {
                        "binary comparison".into()
                    } else {
                        "unary check".into()
                    },
                })
                .collect()
        }
        DropdownTarget::ConditionRhs { path } => {
            let cond = match draft {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    condition.as_str()
                }
                _ => "",
            };
            let tree = resolve_condition_tree(condition_draft, project, cond);
            let current = match tree.node(path) {
                Some(ConditionNode::Atom(a)) => a.rhs.trim().to_string(),
                _ => String::new(),
            };
            let mut opts: Vec<DropdownOption> =
                [("true", "Bool"), ("false", "Bool"), ("0", "Int"), ("1", "Int"), ("\"\"", "String")]
                    .into_iter()
                    .map(|(v, d)| DropdownOption {
                        selected: current == v,
                        label: v.into(),
                        insert_value: v.into(),
                        detail: d.into(),
                    })
                    .collect();
            for (var, detail) in collect_script_variables(project) {
                opts.push(DropdownOption {
                    selected: current == var,
                    label: var.clone(),
                    insert_value: var,
                    detail,
                });
            }
            opts
        }
    }
}

fn spawn_inspector_dropdown_for_options(
    commands: &mut Commands,
    anchor: Entity,
    target: DropdownTarget,
    options: Vec<DropdownOption>,
) {
    if options.is_empty() {
        return;
    }
    let selected = options
        .iter()
        .find(|o| o.selected)
        .map(|o| o.insert_value.clone());
    let widget_options: Vec<WidgetDropdownOption> = options
        .into_iter()
        .map(|o| WidgetDropdownOption {
            id: o.insert_value,
            label: o.label,
            subtitle: (!o.detail.is_empty()).then_some(o.detail),
            group: None,
            badge: None,
            disabled: false,
        })
        .collect();
    commands.queue(move |world: &mut World| {
        if world.get_entity(anchor).is_err() {
            return;
        }
        let dd = spawn_dropdown_overlay(
            world,
            anchor,
            DropdownSpec {
                options: widget_options,
                selected,
                width: 276.0,
                max_height: 310.0,
            },
        );
        world
            .entity_mut(dd.root)
            .insert(ActiveInspectorDropdownTarget(target))
            .observe(on_inspector_dropdown_selected);
    });
}

pub(super) fn on_inspector_picker_requested(
    ev: On<PropertyPickerRequested<InspectorField>>,
    state: Res<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    project.sync_authoring_index();
    let Some(draft) = state.draft.as_ref() else {
        return;
    };
    let options = build_picker_kind_options(&ev.key, &ev.kind, &ev.current, draft, &project);
    let target = DropdownTarget::PropertyPicker {
        key: ev.key.clone(),
        kind: ev.kind.clone(),
    };
    spawn_inspector_dropdown_for_options(&mut commands, ev.anchor, target, options);
}

pub(super) fn on_dropdown_trigger_press(
    mut press: On<PointerPress>,
    q_triggers: Query<&DropdownTrigger>,
    state: Res<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let anchor = press.event_target();
    let Ok(trigger) = q_triggers.get(anchor) else {
        return;
    };
    press.propagate(false);

    project.sync_authoring_index();
    let Some(draft) = state.draft.as_ref() else {
        return;
    };
    let options = build_dropdown_options(
        &trigger.target,
        draft,
        &project,
        state.condition_draft.as_ref(),
    );
    spawn_inspector_dropdown_for_options(&mut commands, anchor, trigger.target.clone(), options);
}

fn on_inspector_dropdown_selected(
    ev: On<DropdownSelected>,
    q_target: Query<&ActiveInspectorDropdownTarget>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    let Ok(ActiveInspectorDropdownTarget(target)) = q_target.get(ev.entity) else {
        return;
    };
    apply_dropdown_selection(
        target.clone(),
        ev.option_id.clone(),
        &mut state,
        &mut project,
        &mut commands,
    );
}
