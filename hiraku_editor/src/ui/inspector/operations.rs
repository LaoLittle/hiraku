use bevy::feathers::constants::fonts;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;

use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::authoring::{AuthoringIndex, TypeRef, engine_catalog};
use crate::model::command_list::semantic::{
    AudioActionCommand, BoundInvocation, CallArg, CatalogOperation, CompletionMode, DynamicCall,
    LiteralValue, Operation, PrinterCommand, ProjectFnCall, SceneActionCommand, ScopedCommand,
    StoryCommand, SystemCommand, UiCommand, ValueExpr,
};
use crate::model::{
    AsyncExecMode, CommandKind, DurationUnit, EditorProject, InputPatchModel,
    InputPermissionsModel, NewCommandPreset, ValueSourceMode, parse_duration_expr,
    parse_input_patch_expr,
};
use crate::theme::{colors, command_accent};
use crate::ui::widgets::{
    BoolToggleStyle, InlineNoticeSpec, NoticeSeverity, PickerKind, PropertyControl, PropertyRow,
    PropertySection, PropertyState, QuickPickItem, SegmentOption,
};

use super::panel::{on_jump_to_command_press, on_jump_to_script_line_press};
use super::persistence::{
    build_profile_write_sections, build_save_slot_sections, collect_script_variables,
};
use super::state::{
    AddInsideBlockBtn, AddSceneTitleBtn, InputPatchField, InspectorField, InspectorHeaderMeta,
    InspectorState, JumpToCommandBtn, JumpToScriptLineBtn, PRINTER_SPEED_PRESETS,
    RemoveSceneTitleBtn, SplitDeferredAwaitBtn, UI_ROLE_PRESETS,
};

pub(super) fn default_typed_value_expr(ty: &TypeRef) -> ValueExpr {
    let s = ty.as_str();
    if s.ends_with('?') {
        return ValueExpr::Literal(LiteralValue::Null);
    }
    match s {
        "Bool" => ValueExpr::Literal(LiteralValue::Bool(false)),
        "Int" => ValueExpr::Literal(LiteralValue::Int("0".into())),
        "Float" => ValueExpr::Literal(LiteralValue::Float("1.0".into())),
        "Duration" => ValueExpr::Literal(LiteralValue::Duration("0.5s".into())),
        "String" => ValueExpr::string(""),
        "Module" => ValueExpr::ModuleRef("@startup".into()),
        "UiRole" => ValueExpr::Literal(LiteralValue::EnumSymbol("dialogue".into())),
        _ => ValueExpr::string(""),
    }
}

/// Resolves `inv` against the project's live [`AuthoringIndex`] so cross-module `global fn` calls
/// that parsed single-file as `Operation::Dynamic` upgrade immediately to `Operation::ProjectFn`.
pub(super) fn resolve_invocation_with_project(
    inv: &BoundInvocation,
    project: &EditorProject,
) -> BoundInvocation {
    let Operation::Dynamic(dyn_call) = &inv.operation else {
        return inv.clone();
    };
    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
    let mut index = AuthoringIndex::default();
    if !project.authoring_index.functions.declarations.is_empty() {
        index = project.authoring_index.clone();
    }
    index.sync_project(project);
    let resolved = index
        .functions
        .resolve_project_call(active_script, &dyn_call.callee)
        .or_else(|| index.functions.resolve_global_export(&dyn_call.callee));
    let Some(fn_entry) = resolved else {
        return inv.clone();
    };
    BoundInvocation {
        binding: inv.binding.clone(),
        operation: Operation::ProjectFn(ProjectFnCall {
            callee: dyn_call.callee.clone(),
            definition_path: fn_entry.path.clone(),
            definition_line: fn_entry.line,
            params: fn_entry.params.clone(),
            return_type: fn_entry.return_type.clone(),
            type_arguments: dyn_call.type_arguments.clone(),
            args: dyn_call.args.clone(),
        }),
        completion: inv.completion,
        execution: fn_entry.execution.clone(),
        spans: inv.spans.clone(),
    }
}

pub(super) fn apply_input_patch_field(
    patch: &mut InputPatchModel,
    field: InputPatchField,
    value: Option<bool>,
) {
    match field {
        InputPatchField::Enabled => {
            patch.driven_fields.remove("enabled");
            patch.enabled = value;
        }
        InputPatchField::FastForward => {
            patch.driven_fields.remove("fastForward");
            patch.fast_forward = value;
        }
        InputPatchField::Auto => {
            patch.driven_fields.remove("auto");
            patch.auto = value;
        }
        _ => {
            patch.driven_fields.remove("permissions");
            let perms = patch
                .permissions
                .get_or_insert_with(InputPermissionsModel::default);
            match field {
                InputPatchField::PermAdvance => {
                    perms.driven_fields.remove("advance");
                    perms.advance = value;
                }
                InputPatchField::PermPause => {
                    perms.driven_fields.remove("pause");
                    perms.pause = value;
                }
                InputPatchField::PermFastForward => {
                    perms.driven_fields.remove("fastForward");
                    perms.fast_forward = value;
                }
                InputPatchField::PermSkipMovie => {
                    perms.driven_fields.remove("skipMovie");
                    perms.skip_movie = value;
                }
                InputPatchField::PermAuto => {
                    perms.driven_fields.remove("auto");
                    perms.auto = value;
                }
                InputPatchField::PermVisibility => {
                    perms.driven_fields.remove("visibility");
                    perms.visibility = value;
                }
                InputPatchField::PermHistory => {
                    perms.driven_fields.remove("history");
                    perms.history = value;
                }
                InputPatchField::PermRollback => {
                    perms.driven_fields.remove("rollback");
                    perms.rollback = value;
                }
                _ => {}
            }
        }
    }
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

fn quick_picks_from_pairs(pairs: &[(&str, &str)], _current: &str) -> Vec<QuickPickItem> {
    pairs
        .iter()
        .map(|&(val, lbl)| QuickPickItem {
            label: lbl.to_string(),
            value: val.to_string(),
            badge: None,
        })
        .collect()
}

fn ui_screen_quick_picks(project: &EditorProject, _current: &str) -> Vec<QuickPickItem> {
    project
        .assets
        .ui_scripts
        .iter()
        .take(6)
        .map(|rel| {
            let module = format!(
                "@ui.{}.view",
                rel.trim_start_matches("ui/")
                    .trim_end_matches(".hks")
                    .replace('/', ".")
            );
            let short = rel
                .trim_start_matches("ui/")
                .trim_end_matches(".hks")
                .to_string();
            QuickPickItem {
                label: short,
                value: module,
                badge: None,
            }
        })
        .collect()
}

fn build_typed_arg_control(
    key: &InspectorField,
    ty: &TypeRef,
    val: &ValueExpr,
    state: &InspectorState,
) -> PropertyControl {
    let natural_mode = match val {
        ValueExpr::Literal(_) | ValueExpr::ModuleRef(_) => ValueSourceMode::Literal,
        ValueExpr::Variable(_) => ValueSourceMode::Variable,
        ValueExpr::InlineCall(_) => ValueSourceMode::FunctionCall,
        _ => ValueSourceMode::Expression,
    };
    let mode = state
        .arg_mode_overrides
        .get(key)
        .copied()
        .unwrap_or(natural_mode);
    let raw_expr = val.to_hks();

    let inner = match ty.as_str() {
        "Bool" => {
            let checked = matches!(val, ValueExpr::Literal(LiteralValue::Bool(true)));
            PropertyControl::SegmentedEnum {
                selected: if checked { "true" } else { "false" }.into(),
                options: vec![seg("false", "False"), seg("true", "True")],
            }
        }
        "Int" => PropertyControl::Number {
            raw_text: match val {
                ValueExpr::Literal(LiteralValue::Int(s)) => s.clone(),
                _ => "0".into(),
            },
            allow_float: false,
            min: None,
            max: None,
            step: Some(1.0),
        },
        "Float" => PropertyControl::Number {
            raw_text: match val {
                ValueExpr::Literal(LiteralValue::Float(s) | LiteralValue::Int(s)) => s.clone(),
                _ => "1.0".into(),
            },
            allow_float: true,
            min: None,
            max: None,
            step: Some(0.1),
        },
        "Duration" => {
            let (mag, unit) = parse_duration_expr(&raw_expr)
                .unwrap_or_else(|| ("0.5".to_string(), DurationUnit::Sec));
            PropertyControl::DurationField {
                magnitude: mag,
                unit,
            }
        }
        "String" => PropertyControl::Text {
            value: val
                .as_str_literal()
                .map(str::to_string)
                .unwrap_or_default(),
            mono: false,
            placeholder: "Text...".into(),
            autocomplete: None,
        },
        "Module" => PropertyControl::Picker {
            current: raw_expr.clone(),
            placeholder: "Select module...".into(),
            kind: PickerKind::ScriptModule { include_ui: false },
        },
        other if crate::model::story_fluent_schema().enum_schema(other).is_some() => {
            PropertyControl::Picker {
                current: raw_expr.clone(),
                placeholder: format!("Pick {other}..."),
                kind: PickerKind::EnumVariants {
                    enum_names: vec![other.to_string()],
                },
            }
        }
        _ => {
            return PropertyControl::Text {
                value: raw_expr,
                mono: true,
                placeholder: ty.as_str().to_string(),
                autocomplete: None,
            };
        }
    };

    PropertyControl::ExprOrLiteral {
        mode,
        inner: Box::new(inner),
        raw_expr,
    }
}

fn build_input_patch_rows(
    patch: &InputPatchModel,
    raw_expr: &str,
    preset_field: InspectorField,
    toggle_ctor: fn(InputPatchField) -> InspectorField,
) -> Vec<PropertyRow<InspectorField>> {
    let presets = [
        (".{ enabled: false }", "Lock All"),
        (".{ enabled: true }", "Unlock All"),
        (".{ fastForward: false, auto: false }", "Stop Auto/Skip"),
        (
            ".{ permissions: .{ fastForward: false, auto: false, rollback: false } }",
            "Cutscene",
        ),
    ];
    let mut preset_row = row(
        preset_field,
        "Quick Policy",
        PropertyControl::ReadOnly {
            text: raw_expr.to_string(),
            mono: true,
        },
    );
    preset_row.quick_picks = quick_picks_from_pairs(&presets, raw_expr.trim());
    let mut rows = vec![preset_row];

    let perms = patch.permissions.clone().unwrap_or_default();
    let specs: &[(&str, &str, bool, InputPatchField, Option<bool>)] = &[
        ("Input Enabled", "enabled", false, InputPatchField::Enabled, patch.enabled),
        ("Fast-Forward", "fastForward", false, InputPatchField::FastForward, patch.fast_forward),
        ("Auto Mode", "auto", false, InputPatchField::Auto, patch.auto),
        ("Allow Advance", "advance", true, InputPatchField::PermAdvance, perms.advance),
        ("Allow Pause", "pause", true, InputPatchField::PermPause, perms.pause),
        ("Allow Skip", "fastForward", true, InputPatchField::PermFastForward, perms.fast_forward),
        ("Allow Skip Movie", "skipMovie", true, InputPatchField::PermSkipMovie, perms.skip_movie),
        ("Allow Auto", "auto", true, InputPatchField::PermAuto, perms.auto),
        ("Allow Hide UI", "visibility", true, InputPatchField::PermVisibility, perms.visibility),
        ("Allow History", "history", true, InputPatchField::PermHistory, perms.history),
        ("Allow Rollback", "rollback", true, InputPatchField::PermRollback, perms.rollback),
    ];
    for &(lbl, key_name, is_perm, field, cur) in specs {
        let driven_expr = if is_perm {
            perms.driven_fields.get(key_name)
        } else {
            patch.driven_fields.get(key_name)
        };
        if let Some(expr) = driven_expr {
            let mut driven_row = row(
                toggle_ctor(field),
                lbl,
                PropertyControl::ReadOnly {
                    text: format!("fx({expr})"),
                    mono: true,
                },
            );
            driven_row.state.read_only = true;
            rows.push(driven_row);
            continue;
        }
        let sel = match cur {
            None => "unset",
            Some(true) => "true",
            Some(false) => "false",
        };
        rows.push(row(
            toggle_ctor(field),
            lbl,
            PropertyControl::SegmentedEnum {
                selected: sel.into(),
                options: vec![
                    seg("unset", "—"),
                    seg("true", "On"),
                    seg("false", "Off"),
                ],
            },
        ));
    }
    rows
}

fn append_execution_contract_section(
    sections: &mut Vec<PropertySection<InspectorField>>,
    inv: &BoundInvocation,
) {
    let mut exec_rows = Vec::new();
    if inv.can_await() && inv.binding.is_none() {
        exec_rows.push(row(
            InspectorField::CompletionAwait,
            "Await (.await())",
            PropertyControl::BoolToggle {
                checked: inv.completion == CompletionMode::Await,
                style: BoolToggleStyle::PillSwitch,
            },
        ));
    }
    if inv.can_bind_result() || inv.binding.is_some() {
        exec_rows.push(row(
            InspectorField::ResultBindingEnabled,
            "Store Result",
            PropertyControl::BoolToggle {
                checked: inv.binding.is_some(),
                style: BoolToggleStyle::PillSwitch,
            },
        ));
        if let Some(binding) = &inv.binding {
            exec_rows.push(row(
                InspectorField::ResultBindingMutable,
                "Mutable (var)",
                PropertyControl::BoolToggle {
                    checked: binding.mutable,
                    style: BoolToggleStyle::PillSwitch,
                },
            ));
            exec_rows.push(row(
                InspectorField::ResultBindingName,
                if inv.execution.allows_deferred_handle() {
                    "Task Handle"
                } else {
                    "Result Variable"
                },
                PropertyControl::Text {
                    value: binding.name.clone(),
                    mono: true,
                    placeholder: "result".into(),
                    autocomplete: None,
                },
            ));
        }
    }
    if !exec_rows.is_empty() {
        sections.push(PropertySection {
            id: "invocation_execution",
            title: Some("Execution & Result".into()),
            collapsible: None,
            rows: exec_rows,
        });
    }
}

pub(super) fn build_operation_sections(
    raw_inv: &BoundInvocation,
    state: &InspectorState,
    project: &EditorProject,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let inv = resolve_invocation_with_project(raw_inv, project);
    let (header, mut sections) = match &inv.operation {
        Operation::Profile(cmd) => build_profile_write_sections(cmd, project),
        Operation::SaveSlot(cmd) => build_save_slot_sections(cmd, project),
        Operation::Ui(cmd) => {
            let (is_set, is_open_role) = (
                matches!(cmd, UiCommand::SetRole { .. }),
                matches!(cmd, UiCommand::OpenRole { .. }),
            );
            let header = InspectorHeaderMeta {
                title: if is_set {
                    "Bind UI Role".into()
                } else if is_open_role {
                    "Open UI Role".into()
                } else {
                    "Open UI Screen".into()
                },
                subtitle: None,
                badge: Some("UI".into()),
                icon: Icon::LayoutPanelTop,
                accent: command_accent(CommandKind::Ui),
            };
            let mut rows = vec![row(
                InspectorField::UiAction,
                "Operation",
                PropertyControl::SegmentedEnum {
                    selected: if is_set {
                        "set"
                    } else if is_open_role {
                        "open_role"
                    } else {
                        "open"
                    }
                    .into(),
                    options: vec![
                        seg("set", "Bind Role"),
                        seg("open_role", "Open Role"),
                        seg("open", "Open Screen"),
                    ],
                },
            )];
            match cmd {
                UiCommand::SetRole { role, screen } => {
                    let role_str = role.to_hks();
                    let screen_str = screen.to_hks();
                    let mut role_row = row(
                        InspectorField::UiRole,
                        "UI Role",
                        PropertyControl::Text {
                            value: role_str.clone(),
                            mono: true,
                            placeholder: ".dialogue".into(),
                            autocomplete: None,
                        },
                    );
                    role_row.quick_picks = quick_picks_from_pairs(UI_ROLE_PRESETS, role_str.trim());
                    rows.push(role_row);

                    let mut screen_row = row(
                        InspectorField::UiScreen,
                        "UI Screen",
                        PropertyControl::Text {
                            value: screen_str.clone(),
                            mono: true,
                            placeholder: "@ui.dialogue.view".into(),
                            autocomplete: None,
                        },
                    );
                    screen_row.quick_picks = ui_screen_quick_picks(project, screen_str.trim());
                    rows.push(screen_row);

                    rows.push(row(
                        InspectorField::UiScreenPicker,
                        "Browse Screens",
                        PropertyControl::Picker {
                            current: screen_str,
                            placeholder: "Pick @ui screen...".into(),
                            kind: PickerKind::UiScreen { allow_roles: false },
                        },
                    ));
                }
                UiCommand::OpenRole { role, props } => {
                    let role_str = role.to_hks();
                    let mut role_row = row(
                        InspectorField::UiRole,
                        "UI Role",
                        PropertyControl::Text {
                            value: role_str.clone(),
                            mono: true,
                            placeholder: "roles.settings".into(),
                            autocomplete: None,
                        },
                    );
                    const MODAL_ROLE_PRESETS: &[(&str, &str)] = &[
                        ("roles.settings", "roles.settings"),
                        ("roles.menu", "roles.menu"),
                        ("roles.save", "roles.save"),
                        ("roles.load", "roles.load"),
                        ("roles.history", "roles.history"),
                        ("roles.title", "roles.title"),
                    ];
                    role_row.quick_picks =
                        quick_picks_from_pairs(MODAL_ROLE_PRESETS, role_str.trim());
                    rows.push(role_row);

                    rows.push(row(
                        InspectorField::UiPropsExpr,
                        "Props Value",
                        PropertyControl::Text {
                            value: props.to_hks(),
                            mono: true,
                            placeholder: "()".into(),
                            autocomplete: None,
                        },
                    ));
                }
                UiCommand::Open { target, props } => {
                    let target_str = target.to_hks();
                    let mut target_row = row(
                        InspectorField::UiScreen,
                        "Target Screen",
                        PropertyControl::Text {
                            value: target_str.clone(),
                            mono: true,
                            placeholder: "@ui.screen.view".into(),
                            autocomplete: None,
                        },
                    );
                    target_row.quick_picks = ui_screen_quick_picks(project, target_str.trim());
                    rows.push(target_row);

                    rows.push(row(
                        InspectorField::UiScreenPicker,
                        "Browse Screens",
                        PropertyControl::Picker {
                            current: target_str,
                            placeholder: "Pick @ui modal screen...".into(),
                            kind: PickerKind::UiScreen { allow_roles: false },
                        },
                    ));

                    rows.push(row(
                        InspectorField::UiPropsExpr,
                        "Props Value",
                        PropertyControl::Text {
                            value: props.to_hks(),
                            mono: true,
                            placeholder: "() or .{ key: value }".into(),
                            autocomplete: None,
                        },
                    ));
                }
            }
            (
                header,
                vec![PropertySection {
                    id: "ui_command",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        Operation::Printer(cmd) => {
            let (title, action_id) = match cmd {
                PrinterCommand::Show => ("Show Dialogue Printer", "show"),
                PrinterCommand::Clear => ("Clear Dialogue Printer", "clear"),
                PrinterCommand::Keep => ("Keep Printer Text", "keep"),
                PrinterCommand::Speed(_) => ("Dialogue Printer Speed", "speed"),
            };
            let header = InspectorHeaderMeta {
                title: title.into(),
                subtitle: None,
                badge: Some("Printer".into()),
                icon: Icon::LayoutPanelTop,
                accent: command_accent(CommandKind::Ui),
            };
            let mut rows = vec![row(
                InspectorField::PrinterAction,
                "Action",
                PropertyControl::SegmentedEnum {
                    selected: action_id.into(),
                    options: vec![
                        seg("show", "Show"),
                        seg("hide", "Hide"),
                        seg("clear", "Clear"),
                        seg("keep", "Keep"),
                        seg("speed", "Speed"),
                        seg("waitForReveal", "Wait Reveal"),
                    ],
                },
            )];
            if let PrinterCommand::Speed(val) = cmd {
                let raw = val.to_hks();
                let mut speed_row = row(
                    InspectorField::PrinterValue,
                    "Speed Multiplier",
                    PropertyControl::Number {
                        raw_text: raw.clone(),
                        allow_float: true,
                        min: Some(0.05),
                        max: Some(20.0),
                        step: Some(0.25),
                    },
                );
                speed_row.quick_picks = quick_picks_from_pairs(PRINTER_SPEED_PRESETS, raw.trim());
                rows.push(speed_row);
            }
            (
                header,
                vec![PropertySection {
                    id: "printer_command",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        Operation::Story(cmd) => {
            let (title, action_id, is_nav) = match cmd {
                StoryCommand::Goto { .. } => ("Story Goto", "goto", true),
                StoryCommand::Call { .. } => ("Story Call", "call", true),
                StoryCommand::SceneTitles(_) => ("Scene Titles", "sceneTitles", false),
                StoryCommand::Input(_) => ("Player Input Policy", "input", false),
                StoryCommand::MarkScene => ("Mark Scene Boundary", "markScene", false),
                StoryCommand::MarkOrigin => ("Mark Story Origin", "markOrigin", false),
            };
            let header = InspectorHeaderMeta {
                title: title.into(),
                subtitle: None,
                badge: Some("Story".into()),
                icon: if is_nav {
                    Icon::ArrowRight
                } else {
                    Icon::FileText
                },
                accent: command_accent(if matches!(cmd, StoryCommand::Input(_)) {
                    CommandKind::ControlFlow
                } else {
                    CommandKind::Navigate
                }),
            };
            let mut rows = Vec::new();
            if is_nav {
                rows.push(row(
                    InspectorField::StoryAction,
                    "Navigation",
                    PropertyControl::SegmentedEnum {
                        selected: action_id.into(),
                        options: vec![seg("goto", "Goto"), seg("call", "Call (Gosub)")],
                    },
                ));
            } else {
                rows.push(row(
                    InspectorField::StoryAction,
                    "Story Action",
                    PropertyControl::SegmentedEnum {
                        selected: action_id.into(),
                        options: vec![
                            seg("sceneTitles", "Titles"),
                            seg("input", "Input Policy"),
                            seg("markScene", "Mark Scene"),
                            seg("markOrigin", "Mark Origin"),
                        ],
                    },
                ));
            }
            match cmd {
                StoryCommand::Goto { target, options } | StoryCommand::Call { target, options } => {
                    let target_str = target.to_hks();
                    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
                    let story_scripts: Vec<QuickPickItem> = project
                        .documents
                        .keys()
                        .filter(|p| !project.is_ui_script(p))
                        .take(6)
                        .map(|p| {
                            let rel =
                                EditorProject::format_relative_script_target(active_script, p);
                            QuickPickItem {
                                label: rel.rsplit('.').next().unwrap_or(&rel).to_string(),
                                value: rel,
                                badge: None,
                            }
                        })
                        .collect();
                    let mut target_row = row(
                        InspectorField::StoryTarget,
                        "Target Script",
                        PropertyControl::Text {
                            value: target_str.clone(),
                            mono: true,
                            placeholder: "@next_scene".into(),
                            autocomplete: None,
                        },
                    );
                    target_row.quick_picks = story_scripts;
                    rows.push(target_row);

                    rows.push(row(
                        InspectorField::StoryTargetPicker,
                        "Browse Scripts",
                        PropertyControl::Picker {
                            current: target_str,
                            placeholder: "Pick story script...".into(),
                            kind: PickerKind::ScriptModule { include_ui: false },
                        },
                    ));

                    let opt_str = options.as_ref().map(ValueExpr::to_hks).unwrap_or_default();
                    let mut opt_row = row(
                        InspectorField::StoryOptions,
                        "Options",
                        PropertyControl::Text {
                            value: opt_str.clone(),
                            mono: true,
                            placeholder: "Default".into(),
                            autocomplete: None,
                        },
                    );
                    if matches!(cmd, StoryCommand::Goto { .. }) {
                        opt_row.quick_picks = quick_picks_from_pairs(
                            &[
                                ("", "Default"),
                                (".{ reset: .session }", "reset: .session"),
                                (".{ reset: .presentation }", "reset: .presentation"),
                                (".{ preload: false }", "preload: false"),
                            ],
                            opt_str.trim(),
                        );
                    }
                    rows.push(opt_row);
                }
                StoryCommand::SceneTitles(val) => match val {
                    ValueExpr::StringList(titles) => {
                        if titles.is_empty() {
                            let mut empty_row = row(
                                InspectorField::SceneTitlesRaw,
                                "Titles",
                                PropertyControl::ReadOnly {
                                    text: "Empty list [] (clears active scene titles)".into(),
                                    mono: false,
                                },
                            );
                            empty_row.quick_picks = quick_picks_from_pairs(
                                &[
                                    ("[\"Chapter 1\"]", "Single Title"),
                                    ("[\"Chapter 1\", \"Opening\"]", "Chapter + Subtitle"),
                                ],
                                "[]",
                            );
                            rows.push(empty_row);
                        } else {
                            for (i, title) in titles.iter().enumerate() {
                                rows.push(row(
                                    InspectorField::SceneTitleItem(i),
                                    format!("Title {}", i + 1),
                                    PropertyControl::Text {
                                        value: title.clone(),
                                        mono: false,
                                        placeholder: "Chapter or scene title...".into(),
                                        autocomplete: None,
                                    },
                                ));
                            }
                        }
                    }
                    other => {
                        rows.push(row(
                            InspectorField::SceneTitlesRaw,
                            "Titles Expr",
                            PropertyControl::Text {
                                value: other.to_hks(),
                                mono: true,
                                placeholder: "[\"Chapter 1\"]".into(),
                                autocomplete: None,
                            },
                        ));
                    }
                },
                StoryCommand::Input(val) => {
                    let raw = val.to_hks();
                    let patch = match val {
                        ValueExpr::InputPatch(p) => p.clone(),
                        _ => parse_input_patch_expr(&raw).unwrap_or_default(),
                    };
                    rows.extend(build_input_patch_rows(
                        &patch,
                        &raw,
                        InspectorField::InputPatchPreset,
                        InspectorField::InputPatchToggle,
                    ));
                }
                StoryCommand::MarkScene | StoryCommand::MarkOrigin => {
                    let msg = if matches!(cmd, StoryCommand::MarkScene) {
                        "Marks a replayable scene checkpoint boundary."
                    } else {
                        "Marks the story origin checkpoint for title return / rollback."
                    };
                    rows.push(row(
                        InspectorField::StoryOptions,
                        "Behavior",
                        PropertyControl::ReadOnly {
                            text: msg.into(),
                            mono: false,
                        },
                    ));
                }
            }
            (
                header,
                vec![PropertySection {
                    id: "story_command",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        Operation::AudioAction(cmd) => {
            let (title, action_id) = match cmd {
                AudioActionCommand::StopVoice => ("Stop Voice", "stopVoice"),
                AudioActionCommand::PauseVoice => ("Pause Voice", "pauseVoice"),
                AudioActionCommand::ResumeVoice => ("Resume Voice", "resumeVoice"),
                AudioActionCommand::PlayGuide(_) => ("Play Guide Track", "playGuide"),
            };
            let header = InspectorHeaderMeta {
                title: title.into(),
                subtitle: None,
                badge: Some("Voice / Audio".into()),
                icon: Icon::Mic,
                accent: command_accent(CommandKind::Audio),
            };
            let mut rows = vec![row(
                InspectorField::AudioActionKind,
                "Voice Action",
                PropertyControl::SegmentedEnum {
                    selected: action_id.into(),
                    options: vec![
                        seg("stopVoice", "Stop"),
                        seg("pauseVoice", "Pause"),
                        seg("resumeVoice", "Resume"),
                        seg("playGuide", "Play Guide"),
                    ],
                },
            )];
            if let AudioActionCommand::PlayGuide(track) = cmd {
                let text = track
                    .as_str_literal()
                    .map(str::to_string)
                    .unwrap_or_else(|| track.to_hks());
                rows.push(row(
                    InspectorField::AudioActionGuide,
                    "Guide Track",
                    PropertyControl::Text {
                        value: text,
                        mono: true,
                        placeholder: "guide_track".into(),
                        autocomplete: None,
                    },
                ));
            }
            (
                header,
                vec![PropertySection {
                    id: "audio_action",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        Operation::SceneAction(cmd) => {
            let is_start = matches!(cmd, SceneActionCommand::StartShake { .. });
            let header = InspectorHeaderMeta {
                title: if is_start {
                    "Start Continuous Shake".into()
                } else {
                    "Stop Continuous Shake".into()
                },
                subtitle: None,
                badge: Some("Effect".into()),
                icon: Icon::Sparkles,
                accent: command_accent(CommandKind::Effect),
            };
            let mut rows = vec![row(
                InspectorField::SceneActionKind,
                "Shake Action",
                PropertyControl::SegmentedEnum {
                    selected: if is_start { "startShake" } else { "stopShake" }.into(),
                    options: vec![seg("startShake", "Start Shake"), seg("stopShake", "Stop Shake")],
                },
            )];
            if let SceneActionCommand::StartShake { x, y, interval } = cmd {
                rows.push(row(
                    InspectorField::SceneShakeX,
                    "Amplitude X",
                    PropertyControl::Number {
                        raw_text: x.to_hks(),
                        allow_float: true,
                        min: Some(0.0),
                        max: None,
                        step: Some(1.0),
                    },
                ));
                rows.push(row(
                    InspectorField::SceneShakeY,
                    "Amplitude Y",
                    PropertyControl::Number {
                        raw_text: y.to_hks(),
                        allow_float: true,
                        min: Some(0.0),
                        max: None,
                        step: Some(1.0),
                    },
                ));
                let raw_dur = interval.to_hks();
                let (mag, unit) = parse_duration_expr(&raw_dur)
                    .unwrap_or_else(|| ("40".to_string(), DurationUnit::Ms));
                rows.push(row(
                    InspectorField::SceneShakeInterval,
                    "Interval",
                    PropertyControl::DurationField {
                        magnitude: mag,
                        unit,
                    },
                ));
            }
            (
                header,
                vec![PropertySection {
                    id: "scene_action",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        Operation::System(cmd) => {
            let (title, action_id) = match cmd {
                SystemCommand::Log(_) => ("Log Message", "log"),
                SystemCommand::AdjustSetting { .. } => ("Adjust Setting", "adjustSetting"),
                SystemCommand::RandomInt { .. } => ("Random Integer", "randomInt"),
                SystemCommand::ScreenEffects => ("Read Screen Effects", "screenEffects"),
                SystemCommand::Exit => ("Exit Application", "exit"),
            };
            let header = InspectorHeaderMeta {
                title: title.into(),
                subtitle: None,
                badge: Some("System".into()),
                icon: Icon::SlidersHorizontal,
                accent: command_accent(CommandKind::Action),
            };
            let mut rows = vec![row(
                InspectorField::SystemAction,
                "System Action",
                PropertyControl::SegmentedEnum {
                    selected: action_id.into(),
                    options: vec![
                        seg("log", "Log"),
                        seg("adjustSetting", "Setting"),
                        seg("randomInt", "Random Int"),
                        seg("screenEffects", "Effects"),
                        seg("exit", "Exit"),
                    ],
                },
            )];
            match cmd {
                SystemCommand::Log(msg) => {
                    let is_str = msg.as_str_literal().is_some();
                    let val = msg
                        .as_str_literal()
                        .map(str::to_string)
                        .unwrap_or_else(|| msg.to_hks());
                    rows.push(row(
                        InspectorField::SystemArgA,
                        if is_str { "Message" } else { "Message Expr" },
                        PropertyControl::Text {
                            value: val,
                            mono: !is_str,
                            placeholder: "Diagnostic log message...".into(),
                            autocomplete: None,
                        },
                    ));
                }
                SystemCommand::AdjustSetting { name, delta } => {
                    let name_val = name
                        .as_str_literal()
                        .map(str::to_string)
                        .unwrap_or_else(|| name.to_hks());
                    rows.push(row(
                        InspectorField::SystemArgA,
                        "Setting Key",
                        PropertyControl::Text {
                            value: name_val,
                            mono: true,
                            placeholder: "masterVolume".into(),
                            autocomplete: None,
                        },
                    ));
                    rows.push(row(
                        InspectorField::SystemArgB,
                        "Delta",
                        PropertyControl::Number {
                            raw_text: delta.to_hks(),
                            allow_float: true,
                            min: None,
                            max: None,
                            step: Some(0.1),
                        },
                    ));
                }
                SystemCommand::RandomInt { min, max } => {
                    rows.push(row(
                        InspectorField::SystemArgA,
                        "Minimum",
                        PropertyControl::Number {
                            raw_text: min.to_hks(),
                            allow_float: false,
                            min: None,
                            max: None,
                            step: Some(1.0),
                        },
                    ));
                    rows.push(row(
                        InspectorField::SystemArgB,
                        "Maximum",
                        PropertyControl::Number {
                            raw_text: max.to_hks(),
                            allow_float: false,
                            min: None,
                            max: None,
                            step: Some(1.0),
                        },
                    ));
                }
                SystemCommand::ScreenEffects | SystemCommand::Exit => {}
            }
            (
                header,
                vec![PropertySection {
                    id: "system_command",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        Operation::ProjectFn(f) => build_project_fn_sections(f, state, project),
        Operation::Dynamic(d) => build_dynamic_call_sections(d, &inv),
        Operation::Catalog(cat) => build_catalog_operation_sections(cat, state),
        Operation::Fluent(_) => {
            let header = InspectorHeaderMeta {
                title: "Fluent Operation".into(),
                subtitle: None,
                badge: None,
                icon: Icon::Sparkles,
                accent: command_accent(CommandKind::Action),
            };
            (header, Vec::new())
        }
    };

    append_execution_contract_section(&mut sections, &inv);
    (header, sections)
}

fn build_project_fn_sections(
    f: &ProjectFnCall,
    state: &InspectorState,
    project: &EditorProject,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let header = InspectorHeaderMeta {
        title: "Project Function".into(),
        subtitle: Some(format!("{}:{}", f.definition_path, f.definition_line)),
        badge: Some(format!("-> {}", f.return_type)),
        icon: Icon::Code,
        accent: command_accent(CommandKind::Action),
    };

    let mut rows = vec![row(
        InspectorField::ProjectFnTarget,
        "Function",
        PropertyControl::Picker {
            current: f.callee.clone(),
            placeholder: "Select project function...".into(),
            kind: PickerKind::ProjectFunction { return_filter: None },
        },
    )];

    let vars: Vec<(String, String)> = collect_script_variables(project)
        .into_iter()
        .map(|(n, _)| (n.clone(), n))
        .collect();

    for (idx, param) in f.params.iter().enumerate() {
        let key = InspectorField::ProjectFnParam(idx);
        let fallback_val = default_typed_value_expr(&param.ty);
        let arg_val = f
            .args
            .get(idx)
            .map(|a| &a.value)
            .unwrap_or(&fallback_val);
        let label = format!("{} ({})", param.name, param.ty);
        let mut r = row(
            key.clone(),
            label,
            build_typed_arg_control(&key, &param.ty, arg_val, state),
        );
        if matches!(arg_val, ValueExpr::Variable(_)) && !vars.is_empty() {
            r.quick_picks = vars
                .iter()
                .take(5)
                .map(|(v, l)| QuickPickItem {
                    label: l.clone(),
                    value: v.clone(),
                    badge: None,
                })
                .collect();
        }
        rows.push(r);
    }

    (
        header,
        vec![PropertySection {
            id: "project_fn",
            title: Some("Parameters".into()),
            collapsible: None,
            rows,
        }],
    )
}

fn build_dynamic_call_sections(
    d: &DynamicCall,
    inv: &BoundInvocation,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let header = InspectorHeaderMeta {
        title: "Unresolved Function Call".into(),
        subtitle: Some(d.callee.clone()),
        badge: Some("Unresolved".into()),
        icon: Icon::CircleAlert,
        accent: colors::PAUSE_AMBER,
    };
    let mut switch_row = row(
        InspectorField::DynamicSwitchToProjectFn,
        "Bind Function",
        PropertyControl::Picker {
            current: String::new(),
            placeholder: "Switch to defined project function...".into(),
            kind: PickerKind::ProjectFunction { return_filter: None },
        },
    );
    switch_row.notice = Some(InlineNoticeSpec {
        severity: NoticeSeverity::Warning,
        title: None,
        message: d.diagnostic.clone(),
    });
    let raw_row = row(
        InspectorField::DynamicRawCall,
        "HKS Call",
        PropertyControl::Text {
            value: inv.operation.to_hks(),
            mono: true,
            placeholder: "fnName(arg)".into(),
            autocomplete: None,
        },
    );
    (
        header,
        vec![PropertySection {
            id: "dynamic_call",
            title: None,
            collapsible: None,
            rows: vec![switch_row, raw_row],
        }],
    )
}

fn build_catalog_operation_sections(
    cat: &CatalogOperation,
    state: &InspectorState,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let catalog = engine_catalog();
    let entry = catalog.operation(cat.operation);
    let title = entry
        .map(|e| e.presentation.title.clone())
        .unwrap_or_else(|| cat.callee.clone());
    let badge = entry.map(|e| format!("{:?}", e.presentation.category));
    let icon = entry
        .map(|e| e.presentation.icon)
        .unwrap_or(Icon::Sparkles);
    let header = InspectorHeaderMeta {
        title,
        subtitle: None,
        badge,
        icon,
        accent: command_accent(CommandKind::Action),
    };

    let mut rows = Vec::new();
    if let Some(entry) = entry {
        for (idx, param) in entry.signature.params.iter().enumerate() {
            if param.optional && idx >= cat.args.len() {
                continue;
            }
            let key = InspectorField::CatalogArg(idx);
            let fallback = default_typed_value_expr(&param.ty);
            let val = cat.args.get(idx).map(|a| &a.value).unwrap_or(&fallback);
            let label = if !param.label.is_empty() {
                param.label.clone()
            } else {
                param.name.clone()
            };
            rows.push(row(
                key.clone(),
                label,
                build_typed_arg_control(&key, &param.ty, val, state),
            ));
        }
    } else {
        for (idx, arg) in cat.args.iter().enumerate() {
            rows.push(row(
                InspectorField::CatalogArg(idx),
                format!("Parameter {}", idx + 1),
                PropertyControl::Text {
                    value: arg.value.to_hks(),
                    mono: true,
                    placeholder: "Expression...".into(),
                    autocomplete: None,
                },
            ));
        }
    }

    (
        header,
        vec![PropertySection {
            id: "catalog_op",
            title: None,
            collapsible: None,
            rows,
        }],
    )
}

pub(super) fn build_scoped_block_sections(
    scoped: &ScopedCommand,
    project: &EditorProject,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    match scoped {
        ScopedCommand::ClickSkip => {
            let header = InspectorHeaderMeta {
                title: "Click-Skip Scope".into(),
                subtitle: None,
                badge: Some("Scope".into()),
                icon: Icon::MousePointerClick,
                accent: command_accent(CommandKind::ControlFlow),
            };
            let mut r = row(
                InspectorField::ScopedClickSkipInfo,
                "Behavior",
                PropertyControl::ReadOnly {
                    text: "Players can click to fast-forward animations inside this block.".into(),
                    mono: false,
                },
            );
            r.state.read_only = true;
            (
                header,
                vec![PropertySection {
                    id: "scoped_click_skip",
                    title: None,
                    collapsible: None,
                    rows: vec![r],
                }],
            )
        }
        ScopedCommand::WithInput { patch } => {
            let header = InspectorHeaderMeta {
                title: "Scoped Input Policy".into(),
                subtitle: None,
                badge: Some("Scope".into()),
                icon: Icon::SlidersHorizontal,
                accent: command_accent(CommandKind::ControlFlow),
            };
            let raw = crate::model::format_input_patch_expr(patch);
            let rows = build_input_patch_rows(
                patch,
                &raw,
                InspectorField::ScopedInputPatchPreset,
                InspectorField::ScopedInputPatchToggle,
            );
            (
                header,
                vec![PropertySection {
                    id: "scoped_input",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        ScopedCommand::WithUiRole { role, screen } => {
            let header = InspectorHeaderMeta {
                title: "Scoped UI Role".into(),
                subtitle: None,
                badge: Some("UI Scope".into()),
                icon: Icon::LayoutPanelTop,
                accent: command_accent(CommandKind::Ui),
            };
            let role_str = role.to_hks();
            let screen_str = screen.to_hks();
            let mut role_row = row(
                InspectorField::ScopedUiRole,
                "UI Role",
                PropertyControl::Text {
                    value: role_str.clone(),
                    mono: true,
                    placeholder: ".dialogue".into(),
                    autocomplete: None,
                },
            );
            role_row.quick_picks = quick_picks_from_pairs(UI_ROLE_PRESETS, role_str.trim());

            let mut screen_row = row(
                InspectorField::ScopedUiScreen,
                "UI Screen",
                PropertyControl::Text {
                    value: screen_str.clone(),
                    mono: true,
                    placeholder: "@ui.dialogue.view".into(),
                    autocomplete: None,
                },
            );
            screen_row.quick_picks = ui_screen_quick_picks(project, screen_str.trim());

            let picker_row = row(
                InspectorField::ScopedUiScreenPicker,
                "Browse Screens",
                PropertyControl::Picker {
                    current: screen_str,
                    placeholder: "Pick @ui screen...".into(),
                    kind: PickerKind::UiScreen { allow_roles: false },
                },
            );
            (
                header,
                vec![PropertySection {
                    id: "scoped_ui_role",
                    title: None,
                    collapsible: None,
                    rows: vec![role_row, screen_row, picker_row],
                }],
            )
        }
        ScopedCommand::Custom { callee, args } => {
            let header = InspectorHeaderMeta {
                title: "Scoped Block".into(),
                subtitle: Some(callee.clone()),
                badge: Some("Scope".into()),
                icon: Icon::GitFork,
                accent: command_accent(CommandKind::ControlFlow),
            };
            let rows = args
                .iter()
                .enumerate()
                .map(|(i, CallArg { label, value })| {
                    let lbl = label.clone().unwrap_or_else(|| format!("Param {}", i + 1));
                    row(
                        InspectorField::ScopedCustomArg(i),
                        lbl,
                        PropertyControl::Text {
                            value: value.to_hks(),
                            mono: true,
                            placeholder: "Expression...".into(),
                            autocomplete: None,
                        },
                    )
                })
                .collect();
            (
                header,
                vec![PropertySection {
                    id: "scoped_custom",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
    }
}

pub(super) fn build_async_block_sections(
    is_par: bool,
    exec_mode: AsyncExecMode,
    handle_name: &str,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let header = InspectorHeaderMeta {
        title: if is_par {
            "Parallel Group".into()
        } else {
            "Sequence Group".into()
        },
        subtitle: (exec_mode == AsyncExecMode::Handle && !handle_name.trim().is_empty())
            .then(|| format!("-> {}", handle_name.trim())),
        badge: Some(if is_par { "par" } else { "seq" }.into()),
        icon: if is_par { Icon::Layers } else { Icon::List },
        accent: command_accent(if is_par {
            CommandKind::Parallel
        } else {
            CommandKind::Sequence
        }),
    };
    let mut rows = vec![
        row(
            InspectorField::AsyncGroupKind,
            "Group Type",
            PropertyControl::SegmentedEnum {
                selected: if is_par { "par" } else { "seq" }.into(),
                options: vec![
                    seg("par", "Parallel (par)"),
                    seg("seq", "Sequence (seq)"),
                ],
            },
        ),
        row(
            InspectorField::AsyncTiming,
            "Timing",
            PropertyControl::SegmentedEnum {
                selected: match exec_mode {
                    AsyncExecMode::WaitHere => "wait",
                    AsyncExecMode::Background => "bg",
                    AsyncExecMode::Handle => "handle",
                }
                .into(),
                options: vec![
                    seg("wait", "Wait Here"),
                    seg("bg", "Background"),
                    seg("handle", "Wait Later"),
                ],
            },
        ),
    ];
    if exec_mode == AsyncExecMode::Handle {
        rows.push(row(
            InspectorField::AsyncHandleName,
            "Task Handle",
            PropertyControl::Text {
                value: handle_name.to_string(),
                mono: true,
                placeholder: "task_1".into(),
                autocomplete: None,
            },
        ));
    }
    (
        header,
        vec![PropertySection {
            id: "async_block",
            title: None,
            collapsible: None,
            rows,
        }],
    )
}

pub(super) fn build_await_task_sections(
    cmd_id: usize,
    handle: &str,
    is_cancel: bool,
    project: &EditorProject,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let header = InspectorHeaderMeta {
        title: if is_cancel {
            "Cancel Deferred Task".into()
        } else {
            "Await Deferred Task".into()
        },
        subtitle: (!handle.trim().is_empty()).then(|| handle.trim().to_string()),
        badge: Some("Task".into()),
        icon: Icon::Hourglass,
        accent: command_accent(CommandKind::AwaitTask),
    };
    let mut handle_row = row(
        InspectorField::AwaitTaskHandle,
        "Handle Name",
        PropertyControl::Text {
            value: handle.to_string(),
            mono: true,
            placeholder: "task_1".into(),
            autocomplete: None,
        },
    );
    if let Some(doc) = project.active_doc() {
        let analysis = &doc.task_analysis;
        if analysis.unresolved_awaits.contains(&cmd_id) {
            handle_row.notice = Some(InlineNoticeSpec {
                severity: NoticeSeverity::Warning,
                title: None,
                message: "No task producer found for this handle in the current script.".into(),
            });
        } else if analysis.invalid_order_awaits.contains(&cmd_id) {
            handle_row.notice = Some(InlineNoticeSpec {
                severity: NoticeSeverity::Warning,
                title: None,
                message: "This await appears before its task starts — drag it below the producer."
                    .into(),
            });
        }
    }
    let rows = vec![
        row(
            InspectorField::AwaitTaskMode,
            "Action",
            PropertyControl::SegmentedEnum {
                selected: if is_cancel { "cancel" } else { "await" }.into(),
                options: vec![
                    seg("await", "Await Completion"),
                    seg("cancel", "Cancel Task"),
                ],
            },
        ),
        row(
            InspectorField::AwaitTaskTargetPicker,
            "Target Task",
            PropertyControl::Picker {
                current: handle.to_string(),
                placeholder: "Select started task...".into(),
                kind: PickerKind::TaskProducer,
            },
        ),
        handle_row,
    ];
    (
        header,
        vec![PropertySection {
            id: "await_task",
            title: None,
            collapsible: None,
            rows,
        }],
    )
}

pub(super) fn on_split_deferred_await_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    project.split_selected_command_to_deferred_await();
    press.propagate(false);
}

fn on_add_inside_block_press(
    mut press: On<PointerPress>,
    q_btns: Query<&AddInsideBlockBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        project.insert_command_inside_selected_block(btn.0);
        press.propagate(false);
    }
}

pub(super) fn spawn_add_inside_block_buttons(commands: &mut Commands, parent: Entity, title: &str) {
    let section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(5),
                padding: UiRect::all(px(6)),
                margin: UiRect::top(px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({title.to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();

    let grid = commands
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

    let presets: &[(Icon, &str, NewCommandPreset)] = &[
        (Icon::Image, "BG", NewCommandPreset::Background),
        (Icon::User, "Char", NewCommandPreset::Character),
        (Icon::Layers, "Picture", NewCommandPreset::Picture),
        (Icon::Square, "Curtain", NewCommandPreset::Curtain),
        (Icon::Crosshair, "Camera", NewCommandPreset::Camera),
        (Icon::Music, "BGM", NewCommandPreset::Audio),
        (Icon::Music, "SFX", NewCommandPreset::Sfx),
        (Icon::Mic, "Voice", NewCommandPreset::Voice),
        (Icon::Clock, "Wait", NewCommandPreset::Wait),
        (Icon::Layers, "Par", NewCommandPreset::Parallel),
        (Icon::List, "Seq", NewCommandPreset::Sequence),
        (Icon::Code, "Fn Call", NewCommandPreset::ProjectFnCall),
    ];
    for &(glyph, lbl, preset) in presets {
        let accent = command_accent(preset.command_kind());
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    padding: UiRect::axes(px(6), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                AddInsideBlockBtn(preset)
                Tooltip({preset.label()})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_add_inside_block_press)
                Children [
                    @{icons::icon(glyph, 11.0, accent)}
                    --
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(grid).add_child(chip);
    }
    commands.entity(section).add_child(grid);
    commands.entity(parent).add_child(section);
}

pub(super) fn spawn_split_deferred_button(commands: &mut Commands, parent: Entity) {
    let split_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                column_gap: px(6),
                padding: UiRect::axes(px(8), px(5)),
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
                @{icons::icon(Icon::Hourglass, 12.0, colors::CMD_AWAIT)}
                --
                Text("Split Deferred Await (Wait Later)")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(split_btn);
}

pub(super) fn spawn_task_jump_button(
    commands: &mut Commands,
    parent: Entity,
    target_cmd_id: usize,
    icon: Icon,
    label: String,
) {
    let btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                column_gap: px(6),
                padding: UiRect::axes(px(8), px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::CMD_AWAIT.with_alpha(0.6))
            JumpToCommandBtn { cmd_id: {target_cmd_id} }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_jump_to_command_press)
            Children [
                @{icons::icon(icon, 12.0, colors::CMD_AWAIT)}
                --
                Text({label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(btn);
}

pub(super) fn spawn_invocation_extras(
    commands: &mut Commands,
    parent: Entity,
    cmd_id: usize,
    raw_inv: &BoundInvocation,
    project: &EditorProject,
    on_add_scene_title: fn(On<PointerPress>, ResMut<InspectorState>, ResMut<EditorProject>),
    on_remove_scene_title: fn(
        On<PointerPress>,
        Query<&RemoveSceneTitleBtn>,
        ResMut<InspectorState>,
        ResMut<EditorProject>,
    ),
) {
    let inv = resolve_invocation_with_project(raw_inv, project);
    if let Operation::ProjectFn(f) = &inv.operation {
        let target_path = f.definition_path.clone();
        let target_line = f.definition_line;
        let label = format!("Defined in {}:{}", f.definition_path, f.definition_line);
        let jump_btn = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                JumpToScriptLineBtn {
                    path: {target_path},
                    line: {target_line},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_jump_to_script_line_press)
                Children [
                    @{icons::icon(Icon::ExternalLink, 11.5, colors::CALL_CYAN)}
                    --
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(parent).add_child(jump_btn);
    }

    if let Operation::Story(StoryCommand::SceneTitles(ValueExpr::StringList(titles))) =
        &inv.operation
    {
        let bar = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(6),
                row_gap: px(4),
                ..default()
            })
            .id();
        let add_btn = commands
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
                AddSceneTitleBtn
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_add_scene_title)
                Children [
                    @{icons::icon(Icon::Plus, 11.0, colors::TEXT_PRIMARY)}
                    --
                    Text("Add Title")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(bar).add_child(add_btn);
        if !titles.is_empty() {
            let last_idx = titles.len() - 1;
            let rem_btn = commands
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
                    RemoveSceneTitleBtn({last_idx})
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_remove_scene_title)
                    Children [
                        @{icons::icon(Icon::Trash2, 11.0, colors::TEXT_MUTED)}
                        --
                        Text("Remove Last Title")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(bar).add_child(rem_btn);
        }
        commands.entity(parent).add_child(bar);
    }

    if inv.can_split_deferred() {
        spawn_split_deferred_button(commands, parent);
    } else if inv.binding.is_some()
        && let Some(doc) = project.active_doc()
        && let Some(info) = doc.task_analysis.info_for_cmd(cmd_id)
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
