use crate::icons::Icon;
use crate::model::authoring::{
    AuthoringIndex, KeyValidationError, ProfileValueKind, TypeResolution, validate_profile_key,
    validate_save_slot_key,
};
use crate::model::command_list::semantic::{
    AssignmentCommand, LiteralValue, ProfileCommand, ProfileFallback, ProfileRead, SaveSlotCommand,
    SaveSlotQueryKind, SemanticContext, SuspendPolicy, TypeSelection, ValueExpr, VariableCommand,
    parse_value, profile_kind_hks,
};
use crate::model::{CommandFields, CommandKind, EditorProject};
use crate::theme::command_accent;
use crate::ui::widgets::{
    BoolToggleStyle, InlineNoticeSpec, NoticeSeverity, PickerKind, PropertyControl, PropertyRow,
    PropertySection, PropertyState, QuickPickItem, SegmentOption, ValidationState,
};

use super::state::{InspectorField, InspectorHeaderMeta, InspectorState};

fn with_authoring_index<R>(project: &EditorProject, f: impl FnOnce(&AuthoringIndex) -> R) -> R {
    if !project.authoring_index.profile_keys.is_empty()
        || !project.authoring_index.save_slots.is_empty()
        || !project.authoring_index.functions.declarations.is_empty()
        || !project.authoring_index.ui_screens.is_empty()
        || project.documents.is_empty()
    {
        let mut fresh = project.authoring_index.clone();
        fresh.sync_project(project);
        f(&fresh)
    } else {
        let mut temp = AuthoringIndex::default();
        temp.sync_project(project);
        f(&temp)
    }
}

/// Discovers persistent profile keys across **both Story and UI `.hks` files** via the
/// AST-backed [`AuthoringIndex`], returning `(key, type_detail)`.
pub(super) fn collect_project_profile_keys(project: &EditorProject) -> Vec<(String, String)> {
    with_authoring_index(project, |idx| {
        idx.profile_keys
            .values()
            .map(|entry| {
                let ty = match &entry.inferred_type {
                    TypeResolution::Known(k) => profile_kind_hks(k),
                    TypeResolution::Ambiguous(set) => set
                        .iter()
                        .map(profile_kind_hks)
                        .collect::<Vec<_>>()
                        .join(" | "),
                    TypeResolution::Unknown => "Inferred".to_string(),
                };
                let detail = match entry.default_fallbacks_seen.iter().next() {
                    Some(fb) => format!("{ty} · default {fb}"),
                    None => ty,
                };
                (entry.key.clone(), detail)
            })
            .collect()
    })
}

/// Discovers save slot names across Story and UI `.hks` files via [`AuthoringIndex`].
pub(super) fn collect_project_save_slots(project: &EditorProject) -> Vec<(String, String)> {
    with_authoring_index(project, |idx| {
        idx.save_slots
            .values()
            .map(|entry| {
                let detail = format!("{} use(s)", entry.occurrences.len());
                (entry.key.clone(), detail)
            })
            .collect()
    })
}

pub(super) fn collect_script_variables(project: &EditorProject) -> Vec<(String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut module_aliases: Vec<(String, String)> = Vec::new();
    if let Some(doc) = project.active_doc() {
        for item in &doc.commands {
            match &item.fields {
                CommandFields::Variable {
                    global,
                    name,
                    mutable,
                    expr,
                    ..
                } if !name.trim().is_empty() => {
                    let n = name.trim().to_string();
                    let trimmed_expr = expr.trim();
                    if trimmed_expr.starts_with('@') {
                        module_aliases.push((n, trimmed_expr.to_string()));
                    } else if seen.insert(n.clone()) {
                        let detail = match (*global, *mutable) {
                            (true, true) => "global var",
                            (true, false) => "global let",
                            (false, true) => "local var",
                            (false, false) => "local let",
                        };
                        out.push((n, detail.into()));
                    }
                }
                CommandFields::Assign { target, .. } if !target.trim().is_empty() => {
                    let n = target.trim().to_string();
                    if seen.insert(n.clone()) {
                        out.push((n, "assigned".into()));
                    }
                }
                _ => {}
            }
        }
    }
    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
    for (path, doc) in &project.documents {
        if project.is_ui_script(path) {
            continue;
        }
        let Ok(prog) = hiraku_script::parse_program(&doc.source) else {
            continue;
        };
        let mod_ref = EditorProject::format_relative_script_target(active_script, path);
        let root_ref = format!("@root.{}", path.trim_end_matches(".hks").replace('/', "."));
        let matching_aliases: Vec<&str> = module_aliases
            .iter()
            .filter(|(_, target)| target == &mod_ref || target == &root_ref)
            .map(|(alias, _)| alias.as_str())
            .collect();
        for stmt in &prog.statements {
            if let hiraku_script::ast::Stmt::Global { name, mutable, .. } = stmt {
                let kind_lbl = if *mutable { "global var" } else { "global let" };
                for alias in &matching_aliases {
                    let qualified = format!("{alias}.{name}");
                    if seen.insert(qualified.clone()) {
                        out.push((qualified, format!("{kind_lbl} ({path})")));
                    }
                }
                if path == active_script && seen.insert(name.clone()) {
                    out.push((name.clone(), format!("{kind_lbl} ({path})")));
                } else if matching_aliases.is_empty() {
                    let direct = format!("{mod_ref}.{name}");
                    if seen.insert(direct.clone()) {
                        out.push((direct, format!("{kind_lbl} ({path})")));
                    }
                }
            }
        }
    }
    out
}

pub(super) fn parse_snippet_value(raw_expr: &str, project: &EditorProject) -> ValueExpr {
    let trimmed = raw_expr.trim();
    if trimmed.is_empty() {
        return ValueExpr::RawExpr(String::new());
    }
    let wrapped = format!("let __v = {trimmed}\n");
    if let Ok(prog) = hiraku_script::parse_program(&wrapped)
        && let Some(hiraku_script::ast::Stmt::Let { value, .. }) = prog.statements.first()
    {
        let active = project.active_tab.as_deref().unwrap_or("startup.hks");
        let mut idx = project.authoring_index.clone();
        idx.sync_project(project);
        let ctx = if project.is_ui_script(active) {
            SemanticContext::ui(active, Some(&idx))
        } else {
            SemanticContext::story(active, Some(&idx))
        };
        return parse_value(&wrapped, value, Some(&ctx));
    }
    ValueExpr::RawExpr(trimmed.to_string())
}

pub(super) fn classify_value_source_id(val: &ValueExpr) -> &'static str {
    match val {
        ValueExpr::ProfileRead(_) => "profile",
        ValueExpr::SaveSlotQuery { .. } => "slot",
        ValueExpr::Variable(_) => "variable",
        ValueExpr::ModuleRef(_) => "module",
        ValueExpr::InlineCall(_) => "function",
        ValueExpr::Literal(_) => "literal",
        _ => "fx",
    }
}

fn quick_items(
    items: impl IntoIterator<Item = (String, String)>,
    _current: &str,
    limit: usize,
) -> Vec<QuickPickItem> {
    items
        .into_iter()
        .take(limit)
        .map(|(value, label)| QuickPickItem {
            label,
            value,
            badge: None,
        })
        .collect()
}

fn profile_key_quick_picks(project: &EditorProject, current_key: &str) -> Vec<QuickPickItem> {
    let discovered = collect_project_profile_keys(project);
    if !discovered.is_empty() {
        return quick_items(
            discovered.into_iter().map(|(k, _)| (k.clone(), k)),
            current_key,
            6,
        );
    }
    quick_items(
        ["cleared", "route_a", "ending_1"]
            .into_iter()
            .map(|k| (k.to_string(), k.to_string())),
        current_key,
        6,
    )
}

fn save_slot_quick_picks(project: &EditorProject, current_slot: &str) -> Vec<QuickPickItem> {
    let mut seen = std::collections::BTreeSet::new();
    let mut list = Vec::new();
    for (slot, _) in collect_project_save_slots(project) {
        if seen.insert(slot.clone()) {
            list.push((slot.clone(), slot));
        }
    }
    for preset in ["continue", "quick", "auto", "slot_1", "slot_2"] {
        if seen.insert(preset.to_string()) {
            list.push((preset.to_string(), preset.to_string()));
        }
    }
    quick_items(list, current_slot, 6)
}

fn seg(id: &str, label: &str) -> SegmentOption {
    SegmentOption {
        id: id.to_string(),
        label: label.to_string(),
        ..Default::default()
    }
}

fn row(key: InspectorField, label: impl Into<String>, control: PropertyControl) -> PropertyRow<InspectorField> {
    PropertyRow {
        key,
        label: label.into(),
        control,
        state: PropertyState::default(),
        quick_picks: Vec::new(),
        notice: None,
    }
}

pub(super) fn format_key_validation_error(err: KeyValidationError, is_slot: bool) -> String {
    match err {
        KeyValidationError::Blank => {
            if is_slot {
                "Save slot key cannot be empty".into()
            } else {
                "Profile key cannot be blank".into()
            }
        }
        KeyValidationError::InvalidSlotCharacter => {
            "Save slot keys must use ASCII letters, digits, '_' or '-'".into()
        }
    }
}

fn profile_key_validation(raw_key: &str) -> ValidationState {
    match validate_profile_key(raw_key) {
        Ok(_) => ValidationState::Valid,
        Err(e) => ValidationState::Error(format_key_validation_error(e, false)),
    }
}

fn save_slot_validation(raw_slot: &str) -> ValidationState {
    match validate_save_slot_key(raw_slot) {
        Ok(_) => ValidationState::Valid,
        Err(e) => ValidationState::Error(format_key_validation_error(e, true)),
    }
}

fn append_structured_value_rows(
    rows: &mut Vec<PropertyRow<InspectorField>>,
    val: &ValueExpr,
    state: &InspectorState,
    project: &EditorProject,
    allow_module_tab: bool,
) {
    let natural_mode = classify_value_source_id(val);
    let active_mode = state
        .value_mode_override
        .as_deref()
        .unwrap_or(natural_mode);

    let mut mode_opts = vec![
        seg("literal", "Value"),
        seg("profile", "Profile"),
        seg("slot", "Save Slot"),
        seg("variable", "Var"),
        seg("function", "Fn"),
        seg("fx", "fx"),
    ];
    if allow_module_tab || active_mode == "module" {
        mode_opts.insert(4, seg("module", "Module"));
    }
    rows.push(row(
        InspectorField::ValueSourceKind,
        "Source",
        PropertyControl::SegmentedEnum {
            selected: active_mode.to_string(),
            options: mode_opts,
        },
    ));

    match active_mode {
        "profile" => {
            let default_read = ProfileRead::new(
                "cleared",
                TypeSelection::Explicit(ProfileValueKind::Bool),
                ProfileFallback::Literal(LiteralValue::Bool(false)),
            );
            let read = match val {
                ValueExpr::ProfileRead(r) => r,
                _ => &default_read,
            };
            let key_str = read
                .key
                .as_str_literal()
                .map(str::to_string)
                .unwrap_or_else(|| read.key.to_hks());
            let mut key_row = row(
                InspectorField::ProfileReadKey,
                "Profile Key",
                PropertyControl::Text {
                    value: key_str.clone(),
                    mono: true,
                    placeholder: "e.g. cleared or route/flag".into(),
                    autocomplete: None,
                },
            );
            if read.key.as_str_literal().is_some() {
                key_row.state.validation = profile_key_validation(&key_str);
            }
            key_row.quick_picks = profile_key_quick_picks(project, &key_str);
            rows.push(key_row);

            rows.push(row(
                InspectorField::ProfileReadKeyPicker,
                "Known Keys",
                PropertyControl::Picker {
                    current: key_str,
                    placeholder: "Pick discovered profile key...".into(),
                    kind: PickerKind::ProfileKey,
                },
            ));

            let (ty_sel, custom_ty) = match &read.ty {
                TypeSelection::Inferred => ("inferred", None),
                TypeSelection::Explicit(ProfileValueKind::Bool) => ("Bool", None),
                TypeSelection::Explicit(ProfileValueKind::Int) => ("Int", None),
                TypeSelection::Explicit(ProfileValueKind::Float) => ("Float", None),
                TypeSelection::Explicit(ProfileValueKind::String) => ("String", None),
                TypeSelection::Explicit(ProfileValueKind::Custom(c)) => ("custom", Some(c.clone())),
            };
            rows.push(row(
                InspectorField::ProfileReadType,
                "Value Type",
                PropertyControl::SegmentedEnum {
                    selected: ty_sel.into(),
                    options: vec![
                        seg("inferred", "Inferred"),
                        seg("Bool", "Bool"),
                        seg("Int", "Int"),
                        seg("Float", "Float"),
                        seg("String", "String"),
                        seg("custom", "Custom"),
                    ],
                },
            ));
            if let Some(custom) = custom_ty {
                rows.push(row(
                    InspectorField::ProfileReadCustomType,
                    "Type Name",
                    PropertyControl::Text {
                        value: custom,
                        mono: true,
                        placeholder: "CustomType".into(),
                        autocomplete: None,
                    },
                ));
            }

            let fb_mode = match &read.fallback {
                ProfileFallback::NoneOptional => "optional",
                ProfileFallback::Literal(_) => "default",
                ProfileFallback::Expr(_) => "expr",
            };
            rows.push(row(
                InspectorField::ProfileReadFallbackMode,
                "If Missing",
                PropertyControl::SegmentedEnum {
                    selected: fb_mode.into(),
                    options: vec![
                        seg("optional", "Optional (null)"),
                        seg("default", "Default"),
                        seg("expr", "fx"),
                    ],
                },
            ));

            match &read.fallback {
                ProfileFallback::NoneOptional => {}
                ProfileFallback::Literal(lit) => {
                    let effective_kind = match &read.ty {
                        TypeSelection::Explicit(k) => Some(k.clone()),
                        TypeSelection::Inferred => lit.kind(),
                    };
                    let ctrl = match (effective_kind.as_ref(), lit) {
                        (Some(ProfileValueKind::Bool), LiteralValue::Bool(b))
                        | (_, LiteralValue::Bool(b)) => PropertyControl::SegmentedEnum {
                            selected: if *b { "true" } else { "false" }.into(),
                            options: vec![seg("false", "False"), seg("true", "True")],
                        },
                        (Some(ProfileValueKind::Int), _) | (_, LiteralValue::Int(_)) => {
                            PropertyControl::Number {
                                raw_text: lit.to_hks(),
                                allow_float: false,
                                min: None,
                                max: None,
                                step: Some(1.0),
                            }
                        }
                        (Some(ProfileValueKind::Float), _) | (_, LiteralValue::Float(_)) => {
                            PropertyControl::Number {
                                raw_text: lit.to_hks(),
                                allow_float: true,
                                min: None,
                                max: None,
                                step: Some(0.1),
                            }
                        }
                        (_, LiteralValue::String(s)) => PropertyControl::Text {
                            value: s.clone(),
                            mono: false,
                            placeholder: "Default text...".into(),
                            autocomplete: None,
                        },
                        _ => PropertyControl::Text {
                            value: lit.to_hks(),
                            mono: true,
                            placeholder: "Fallback literal...".into(),
                            autocomplete: None,
                        },
                    };
                    rows.push(row(
                        InspectorField::ProfileReadFallbackValue,
                        "Default Value",
                        ctrl,
                    ));
                }
                ProfileFallback::Expr(expr) => {
                    rows.push(row(
                        InspectorField::ProfileReadFallbackValue,
                        "Fallback Expr",
                        PropertyControl::Text {
                            value: expr.to_hks(),
                            mono: true,
                            placeholder: "Fallback expression...".into(),
                            autocomplete: None,
                        },
                    ));
                }
            }
        }
        "slot" => {
            let (kind, slot_str, is_lit) = match val {
                ValueExpr::SaveSlotQuery { kind, slot } => match slot.as_str_literal() {
                    Some(s) => (*kind, s.to_string(), true),
                    None => (*kind, slot.to_hks(), false),
                },
                _ => (SaveSlotQueryKind::Exists, "continue".to_string(), true),
            };
            let kind_id = match kind {
                SaveSlotQueryKind::Exists => "exists",
                SaveSlotQueryKind::Thumbnail => "thumbnail",
                SaveSlotQueryKind::Problem => "problem",
            };
            rows.push(row(
                InspectorField::SaveSlotQueryKindField,
                "Slot Check",
                PropertyControl::SegmentedEnum {
                    selected: kind_id.into(),
                    options: vec![
                        seg("exists", "Exists"),
                        seg("thumbnail", "Thumbnail"),
                        seg("problem", "Problem"),
                    ],
                },
            ));
            let mut slot_row = row(
                InspectorField::SaveSlotQuerySlot,
                "Slot Key",
                PropertyControl::Text {
                    value: slot_str.clone(),
                    mono: true,
                    placeholder: "continue".into(),
                    autocomplete: None,
                },
            );
            if is_lit {
                slot_row.state.validation = save_slot_validation(&slot_str);
            }
            slot_row.quick_picks = save_slot_quick_picks(project, &slot_str);
            rows.push(slot_row);

            rows.push(row(
                InspectorField::SaveSlotQueryPicker,
                "Known Slots",
                PropertyControl::Picker {
                    current: slot_str,
                    placeholder: "Pick save slot...".into(),
                    kind: PickerKind::SaveSlot,
                },
            ));
        }
        "variable" => {
            let text = val.to_hks();
            let mut r = row(
                InspectorField::ValueExprInput,
                "Variable",
                PropertyControl::Text {
                    value: text.clone(),
                    mono: true,
                    placeholder: "variable_name".into(),
                    autocomplete: None,
                },
            );
            r.quick_picks = quick_items(
                collect_script_variables(project)
                    .into_iter()
                    .map(|(n, _)| (n.clone(), n)),
                text.trim(),
                6,
            );
            rows.push(r);
        }
        "module" => {
            let text = val.to_hks();
            let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
            let modules: Vec<(String, String)> = project
                .documents
                .keys()
                .filter(|p| !project.is_ui_script(p) && p.as_str() != active_script)
                .map(|p| {
                    let rel = EditorProject::format_relative_script_target(active_script, p);
                    (rel.clone(), rel)
                })
                .collect();
            let mut r = row(
                InspectorField::ValueExprInput,
                "Module Path",
                PropertyControl::Text {
                    value: text.clone(),
                    mono: true,
                    placeholder: "@root.common".into(),
                    autocomplete: None,
                },
            );
            r.quick_picks = quick_items(modules, text.trim(), 6);
            rows.push(r);
            rows.push(row(
                InspectorField::ValueModulePicker,
                "Pick Module",
                PropertyControl::Picker {
                    current: text,
                    placeholder: "Select script module...".into(),
                    kind: PickerKind::ScriptModule { include_ui: true },
                },
            ));
        }
        "function" => {
            let text = val.to_hks();
            rows.push(row(
                InspectorField::ValueFnPicker,
                "Function",
                PropertyControl::Picker {
                    current: text.clone(),
                    placeholder: "Select project function...".into(),
                    kind: PickerKind::ProjectFunction { return_filter: None },
                },
            ));
            rows.push(row(
                InspectorField::ValueExprInput,
                "Call Expr",
                PropertyControl::Text {
                    value: text,
                    mono: true,
                    placeholder: "helperFn()".into(),
                    autocomplete: None,
                },
            ));
        }
        "literal" => {
            let text = val.to_hks();
            let mut r = row(
                InspectorField::ValueExprInput,
                "Value",
                PropertyControl::Text {
                    value: text.clone(),
                    mono: true,
                    placeholder: "false, 0, \"text\"".into(),
                    autocomplete: None,
                },
            );
            r.quick_picks = quick_items(
                [
                    ("false", "false"),
                    ("true", "true"),
                    ("0", "0"),
                    ("1", "1"),
                    ("\"\"", "\"\""),
                ]
                .into_iter()
                .map(|(v, l)| (v.to_string(), l.to_string())),
                text.trim(),
                6,
            );
            rows.push(r);
        }
        _ => {
            let text = val.to_hks();
            rows.push(row(
                InspectorField::ValueExprInput,
                "Expression",
                PropertyControl::Text {
                    value: text,
                    mono: true,
                    placeholder: "HKS expression...".into(),
                    autocomplete: None,
                },
            ));
        }
    }
}

pub(super) fn build_variable_sections(
    global: bool,
    mutable: bool,
    name: &str,
    type_annotation: &str,
    expr: &str,
    sem: Option<&VariableCommand>,
    state: &InspectorState,
    project: &EditorProject,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let title = if expr.trim().starts_with('@') {
        "Module Import"
    } else if global {
        "Global Variable"
    } else {
        "Story Variable"
    };
    let header = InspectorHeaderMeta {
        title: title.to_string(),
        subtitle: (!name.trim().is_empty()).then(|| name.trim().to_string()),
        badge: Some(if mutable { "var" } else { "let" }.into()),
        icon: Icon::SlidersHorizontal,
        accent: command_accent(CommandKind::Variable),
    };

    if expr.contains('\n') {
        let mut r = row(
            InspectorField::RawCode,
            "Initializer",
            PropertyControl::ReadOnly {
                text: "Multi-line block expression — edit in the Script tab.".into(),
                mono: false,
            },
        );
        r.notice = Some(InlineNoticeSpec {
            severity: NoticeSeverity::Info,
            title: None,
            message: "Multi-line initializer preserved verbatim.".into(),
        });
        return (
            header,
            vec![PropertySection {
                id: "var_multiline",
                title: None,
                collapsible: None,
                rows: vec![r],
            }],
        );
    }

    let mut decl_rows = vec![
        row(
            InspectorField::VarGlobal,
            "Global Scope",
            PropertyControl::BoolToggle {
                checked: global,
                style: BoolToggleStyle::PillSwitch,
            },
        ),
        row(
            InspectorField::VarMutable,
            "Mutable (var)",
            PropertyControl::BoolToggle {
                checked: mutable,
                style: BoolToggleStyle::PillSwitch,
            },
        ),
        row(
            InspectorField::VarName,
            "Identifier",
            PropertyControl::Text {
                value: name.to_string(),
                mono: true,
                placeholder: "flag_name".into(),
                autocomplete: None,
            },
        ),
    ];
    if !type_annotation.trim().is_empty()
        || sem.and_then(|s| s.binding.annotation.as_ref()).is_some()
    {
        let ann = sem
            .and_then(|s| s.binding.annotation.clone())
            .unwrap_or_else(|| type_annotation.to_string());
        decl_rows.push(row(
            InspectorField::VarTypeAnnotation,
            "Type",
            PropertyControl::Text {
                value: ann,
                mono: true,
                placeholder: "Optional type (e.g. Bool?)".into(),
                autocomplete: None,
            },
        ));
    }

    let parsed_val = sem
        .and_then(|s| s.value.clone())
        .unwrap_or_else(|| parse_snippet_value(expr, project));
    let mut value_rows = Vec::new();
    append_structured_value_rows(&mut value_rows, &parsed_val, state, project, !global && !mutable);

    (
        header,
        vec![
            PropertySection {
                id: "var_binding",
                title: Some("Declaration".into()),
                collapsible: None,
                rows: decl_rows,
            },
            PropertySection {
                id: "var_value",
                title: Some("Initial Value".into()),
                collapsible: None,
                rows: value_rows,
            },
        ],
    )
}

pub(super) fn build_assignment_sections(
    target: &str,
    expr: &str,
    sem: Option<&AssignmentCommand>,
    state: &InspectorState,
    project: &EditorProject,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let header = InspectorHeaderMeta {
        title: "Assign Variable".into(),
        subtitle: (!target.trim().is_empty()).then(|| target.trim().to_string()),
        badge: None,
        icon: Icon::SlidersHorizontal,
        accent: command_accent(CommandKind::Variable),
    };

    if expr.contains('\n') {
        return (
            header,
            vec![PropertySection {
                id: "assign_multiline",
                title: None,
                collapsible: None,
                rows: vec![row(
                    InspectorField::RawCode,
                    "Assignment",
                    PropertyControl::ReadOnly {
                        text: "Multi-line assignment — edit in the Script tab.".into(),
                        mono: false,
                    },
                )],
            }],
        );
    }

    let assignable_vars: Vec<(String, String)> = collect_script_variables(project)
        .into_iter()
        .filter(|(_, detail)| {
            detail.contains("var") || detail.contains("global") || detail == "assigned"
        })
        .map(|(n, _)| (n.clone(), n))
        .collect();
    let mut target_row = row(
        InspectorField::AssignTarget,
        "Target",
        PropertyControl::Text {
            value: target.to_string(),
            mono: true,
            placeholder: "variable_name".into(),
            autocomplete: None,
        },
    );
    target_row.quick_picks = quick_items(assignable_vars, target.trim(), 6);

    let parsed_val = sem
        .map(|s| s.value.clone())
        .unwrap_or_else(|| parse_snippet_value(expr, project));
    let mut rows = vec![target_row];
    append_structured_value_rows(&mut rows, &parsed_val, state, project, false);

    (
        header,
        vec![PropertySection {
            id: "assign_main",
            title: None,
            collapsible: None,
            rows,
        }],
    )
}

pub(super) fn build_profile_write_sections(
    cmd: &ProfileCommand,
    project: &EditorProject,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let ProfileCommand::Write { key, value, ty } = cmd;
    let key_str = key
        .as_str_literal()
        .map(str::to_string)
        .unwrap_or_else(|| key.to_hks());
    let header = InspectorHeaderMeta {
        title: "Write Persistent Profile".into(),
        subtitle: (!key_str.is_empty()).then(|| key_str.clone()),
        badge: Some("Profile Store".into()),
        icon: Icon::Save,
        accent: command_accent(CommandKind::Storage),
    };

    let mut key_row = row(
        InspectorField::ProfileWriteKey,
        "Profile Key",
        PropertyControl::Text {
            value: key_str.clone(),
            mono: true,
            placeholder: "e.g. cleared or route/flag".into(),
            autocomplete: None,
        },
    );
    if key.as_str_literal().is_some() {
        key_row.state.validation = profile_key_validation(&key_str);
    }
    key_row.quick_picks = profile_key_quick_picks(project, &key_str);

    let picker_row = row(
        InspectorField::ProfileWriteKeyPicker,
        "Known Keys",
        PropertyControl::Picker {
            current: key_str,
            placeholder: "Pick discovered profile key...".into(),
            kind: PickerKind::ProfileKey,
        },
    );

    let (value_type_id, custom_ty) = match (ty, value) {
        (TypeSelection::Explicit(ProfileValueKind::Custom(c)), _) => ("custom", Some(c.clone())),
        (_, ValueExpr::Literal(LiteralValue::Bool(_)))
        | (TypeSelection::Explicit(ProfileValueKind::Bool), ValueExpr::Literal(_)) => {
            ("Bool", None)
        }
        (_, ValueExpr::Literal(LiteralValue::Int(_)))
        | (TypeSelection::Explicit(ProfileValueKind::Int), ValueExpr::Literal(_)) => ("Int", None),
        (_, ValueExpr::Literal(LiteralValue::Float(_)))
        | (TypeSelection::Explicit(ProfileValueKind::Float), ValueExpr::Literal(_)) => {
            ("Float", None)
        }
        (_, ValueExpr::Literal(LiteralValue::String(_)))
        | (TypeSelection::Explicit(ProfileValueKind::String), ValueExpr::Literal(_)) => {
            ("String", None)
        }
        _ => ("fx", None),
    };

    let mut type_opts = vec![
        seg("Bool", "Bool"),
        seg("Int", "Int"),
        seg("Float", "Float"),
        seg("String", "String"),
        seg("fx", "Var / fx"),
    ];
    if custom_ty.is_some() {
        type_opts.push(seg("custom", "Custom"));
    }

    let mut rows = vec![
        key_row,
        picker_row,
        row(
            InspectorField::ProfileWriteType,
            "Value Type",
            PropertyControl::SegmentedEnum {
                selected: value_type_id.into(),
                options: type_opts,
            },
        ),
    ];
    if let Some(custom) = custom_ty {
        rows.push(row(
            InspectorField::ProfileWriteCustomType,
            "Type Name",
            PropertyControl::Text {
                value: custom,
                mono: true,
                placeholder: "CustomType".into(),
                autocomplete: None,
            },
        ));
    }

    let val_row = match (value_type_id, value) {
        ("Bool", ValueExpr::Literal(LiteralValue::Bool(b))) => row(
            InspectorField::ProfileWriteValue,
            "Value",
            PropertyControl::SegmentedEnum {
                selected: if *b { "true" } else { "false" }.into(),
                options: vec![seg("false", "False"), seg("true", "True")],
            },
        ),
        ("Int", _) => row(
            InspectorField::ProfileWriteValue,
            "Value",
            PropertyControl::Number {
                raw_text: value.to_hks(),
                allow_float: false,
                min: None,
                max: None,
                step: Some(1.0),
            },
        ),
        ("Float", _) => row(
            InspectorField::ProfileWriteValue,
            "Value",
            PropertyControl::Number {
                raw_text: value.to_hks(),
                allow_float: true,
                min: None,
                max: None,
                step: Some(0.1),
            },
        ),
        ("String", ValueExpr::Literal(LiteralValue::String(s))) => row(
            InspectorField::ProfileWriteValue,
            "Value",
            PropertyControl::Text {
                value: s.clone(),
                mono: false,
                placeholder: "Persistent string value...".into(),
                autocomplete: None,
            },
        ),
        _ => {
            let expr_str = value.to_hks();
            let mut r = row(
                InspectorField::ProfileWriteValue,
                "Expression",
                PropertyControl::Text {
                    value: expr_str.clone(),
                    mono: true,
                    placeholder: "Variable or expression...".into(),
                    autocomplete: None,
                },
            );
            r.quick_picks = quick_items(
                collect_script_variables(project)
                    .into_iter()
                    .map(|(n, _)| (n.clone(), n)),
                expr_str.trim(),
                6,
            );
            r
        }
    };
    rows.push(val_row);

    (
        header,
        vec![PropertySection {
            id: "profile_write",
            title: None,
            collapsible: None,
            rows,
        }],
    )
}

pub(super) fn build_save_slot_sections(
    cmd: &SaveSlotCommand,
    project: &EditorProject,
) -> (InspectorHeaderMeta, Vec<PropertySection<InspectorField>>) {
    let (title, action_id, is_story_family) = match cmd {
        SaveSlotCommand::Save { .. } => ("Save Checkpoint Slot", "save", true),
        SaveSlotCommand::Load { .. } => ("Load Save Slot", "load", true),
        SaveSlotCommand::Delete { .. } => ("Delete Save Slot", "delete", true),
        SaveSlotCommand::Suspend(_) => ("Suspend Slot Policy", "suspend", true),
        SaveSlotCommand::SaveTitled { .. } => ("Save Titled Slot", "saveTitled", false),
        SaveSlotCommand::SetComment { .. } => ("Set Save Slot Comment", "setComment", false),
        SaveSlotCommand::Copy { .. } => ("Copy Save Slot", "copy", false),
        SaveSlotCommand::Move { .. } => ("Move Save Slot", "move", false),
    };
    let header = InspectorHeaderMeta {
        title: title.into(),
        subtitle: None,
        badge: Some("Save Slot".into()),
        icon: Icon::Save,
        accent: command_accent(CommandKind::Storage),
    };

    let mut rows = Vec::new();
    if is_story_family {
        rows.push(row(
            InspectorField::SaveSlotAction,
            "Operation",
            PropertyControl::SegmentedEnum {
                selected: action_id.into(),
                options: vec![
                    seg("save", "Save"),
                    seg("load", "Load"),
                    seg("delete", "Delete"),
                    seg("suspend", "Suspend Policy"),
                ],
            },
        ));
    }

    let push_slot_rows = |rows: &mut Vec<PropertyRow<InspectorField>>,
                          field: InspectorField,
                          label: &str,
                          slot_expr: &ValueExpr,
                          with_picker: bool| {
        let (slot_str, is_lit) = match slot_expr.as_str_literal() {
            Some(s) => (s.to_string(), true),
            None => (slot_expr.to_hks(), false),
        };
        let mut r = row(
            field,
            label,
            PropertyControl::Text {
                value: slot_str.clone(),
                mono: true,
                placeholder: "slot_1".into(),
                autocomplete: None,
            },
        );
        if is_lit {
            r.state.validation = save_slot_validation(&slot_str);
        }
        r.quick_picks = save_slot_quick_picks(project, &slot_str);
        rows.push(r);
        if with_picker {
            rows.push(row(
                InspectorField::SaveSlotPicker,
                "Known Slots",
                PropertyControl::Picker {
                    current: slot_str,
                    placeholder: "Pick save slot...".into(),
                    kind: PickerKind::SaveSlot,
                },
            ));
        }
    };

    match cmd {
        SaveSlotCommand::Save { slot }
        | SaveSlotCommand::Load { slot }
        | SaveSlotCommand::Delete { slot } => {
            push_slot_rows(&mut rows, InspectorField::SaveSlotName, "Slot Key", slot, true);
        }
        SaveSlotCommand::Suspend(policy) => {
            let is_disabled = matches!(policy, SuspendPolicy::Disabled);
            let mut mode_row = row(
                InspectorField::SuspendMode,
                "Checkpoint",
                PropertyControl::NullableToggle {
                    is_null_or_omitted: is_disabled,
                    active_label: "Set Suspend Slot".into(),
                    null_label: "Disable Suspend (null)".into(),
                },
            );
            if matches!(policy, SuspendPolicy::Omitted) {
                mode_row.notice = Some(InlineNoticeSpec {
                    severity: NoticeSeverity::Info,
                    title: None,
                    message: "Using engine default suspend slot (omitted argument).".into(),
                });
            }
            rows.push(mode_row);
            if let SuspendPolicy::Slot(slot) = policy {
                push_slot_rows(&mut rows, InspectorField::SaveSlotName, "Suspend Slot", slot, true);
            }
        }
        SaveSlotCommand::SaveTitled { slot, title } => {
            push_slot_rows(&mut rows, InspectorField::SaveSlotName, "Slot Key", slot, true);
            let title_text = title
                .as_str_literal()
                .map(str::to_string)
                .unwrap_or_else(|| title.to_hks());
            rows.push(row(
                InspectorField::SaveSlotExtraText,
                "Title",
                PropertyControl::Text {
                    value: title_text,
                    mono: title.as_str_literal().is_none(),
                    placeholder: "Checkpoint title...".into(),
                    autocomplete: None,
                },
            ));
        }
        SaveSlotCommand::SetComment { slot, comment } => {
            push_slot_rows(&mut rows, InspectorField::SaveSlotName, "Slot Key", slot, true);
            let comment_text = comment
                .as_str_literal()
                .map(str::to_string)
                .unwrap_or_else(|| comment.to_hks());
            rows.push(row(
                InspectorField::SaveSlotExtraText,
                "Comment",
                PropertyControl::Text {
                    value: comment_text,
                    mono: comment.as_str_literal().is_none(),
                    placeholder: "Slot comment...".into(),
                    autocomplete: None,
                },
            ));
        }
        SaveSlotCommand::Copy { from, to } | SaveSlotCommand::Move { from, to } => {
            push_slot_rows(&mut rows, InspectorField::SaveSlotName, "From Slot", from, true);
            push_slot_rows(&mut rows, InspectorField::SaveSlotTargetName, "To Slot", to, false);
        }
    }

    (
        header,
        vec![PropertySection {
            id: "save_slot",
            title: None,
            collapsible: None,
            rows,
        }],
    )
}
