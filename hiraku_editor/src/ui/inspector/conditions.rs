use bevy::feathers::constants::fonts;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::ui_widgets::ScrollArea;
use bevy::window::{RequestRedraw, SystemCursorIcon};

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::authoring::ProfileValueKind;
use crate::model::command_list::semantic::{
    LiteralValue, Operation, ProfileFallback, ProfileRead, SaveSlotQueryKind, SystemCommand,
    TypeSelection, ValueExpr,
};
use crate::model::{
    CommandFields, ConditionAtom, ConditionCombinator, ConditionNode, ConditionOp, EditorProject,
    collect_project_functions, parse_condition_tree, serialize_condition_tree,
};
use crate::theme::{colors, command_accent};
use crate::ui::widgets::{DialogCloseRequested, DialogHost, DialogShell, FieldSync, TextFieldCommitted};

use super::apply::validate_hks_expr_draft;
use super::condition_drag::on_condition_drag_handle_press;
use super::persistence::{
    collect_project_profile_keys, collect_project_save_slots, collect_script_variables,
    parse_snippet_value,
};
use super::pickers::on_dropdown_trigger_press;
use super::state::{
    CloseConditionPopoutBtn, ConditionActionBtn, ConditionAtomInputBinding, ConditionDraftCache,
    ConditionDragGhost, ConditionDragGhostText, ConditionDragHandle, ConditionDragState,
    ConditionDropGroupHighlight, ConditionDropLine, ConditionDropNode, ConditionLivePreviewText,
    ConditionPopoutBody, ConditionPopoutModalRoot, ConditionPopoutScrollArea, ConditionSourceKind,
    ConditionSourceKindBtn, DropdownTarget, DropdownTrigger, InspectorSourcePreview,
    InspectorState, ToggleConditionPopoutBtn, ToggleRawConditionModeBtn,
};

/// Wide pop-out Condition Rule Builder modal (`DialogShell`) + floating drag-and-drop overlay.
pub fn condition_popout_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
            display: Display::Flex,
        }
        Pickable::IGNORE
        Children [
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
                display: Display::None,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: UiRect::all(px(24)),
            }
            ZIndex(120)
            ConditionPopoutModalRoot
            DialogShell {
                host: DialogHost::InWindow,
                open: false,
                close_on_backdrop: true,
                close_on_escape: true,
            }
            BackgroundColor({Color::srgba(0.0, 0.0, 0.0, 0.52)})
            Pickable::default()
            on(on_condition_popout_backdrop_press)
            on(on_condition_popout_dialog_close_requested)
            Children [
                Node {
                    width: px(660),
                    max_width: percent(92),
                    max_height: percent(84),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(8)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({colors::PANEL_BG})
                BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.65))
                Pickable::default()
                on(swallow_popout_panel_press)
                Children [
                    Node {
                        width: percent(100),
                        height: px(38),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::horizontal(px(14)),
                        border: UiRect::bottom(px(1)),
                    }
                    BackgroundColor({colors::PANEL_HEADER_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(8),
                        }
                        Children [
                            @{icons::icon(Icon::GitFork, 14.0, command_accent(crate::model::CommandKind::ControlFlow))}
                            --
                            Text("Condition Rule Builder")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(13.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                        ]
                        --
                        Node {
                            width: px(24),
                            height: px(24),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(px(4)),
                        }
                        CloseConditionPopoutBtn
                        Tooltip("Close (Esc)")
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_close_condition_popout_press)
                        Children [
                            @{icons::icon(Icon::X, 14.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    ]
                    --
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_shrink: 1.0,
                        min_height: px(160),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(12)),
                        overflow: Overflow {
                            x: OverflowAxis::Clip,
                            y: OverflowAxis::Scroll,
                        },
                    }
                    ConditionPopoutScrollArea
                    ScrollArea
                    ScrollPosition::default()
                    Pickable::default()
                    Children [
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(8),
                        }
                        ConditionPopoutBody
                    ]
                ]
            ]
            --
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: px(120),
                height: px(2.5),
                display: Display::None,
                border_radius: BorderRadius::all(px(2)),
            }
            ZIndex(145)
            ConditionDropLine
            BackgroundColor({Color::srgb(0.32, 0.62, 1.0)})
            Pickable::IGNORE
            --
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: px(120),
                height: px(40),
                display: Display::None,
                border: UiRect::all(px(2)),
                border_radius: BorderRadius::all(px(5)),
            }
            ZIndex(144)
            ConditionDropGroupHighlight
            BackgroundColor({Color::srgba(0.32, 0.62, 1.0, 0.12)})
            BorderColor::all(Color::srgb(0.32, 0.62, 1.0))
            Pickable::IGNORE
            --
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                max_width: px(280),
                padding: UiRect::axes(px(9), px(5)),
                display: Display::None,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            ZIndex(146)
            ConditionDragGhost
            BackgroundColor({Color::srgba(0.11, 0.14, 0.19, 0.94)})
            BorderColor::all(Color::srgb(0.38, 0.64, 1.0))
            Pickable::IGNORE
            Children [
                @{icons::icon(Icon::GripVertical, 11.0, Color::srgb(0.45, 0.72, 1.0))}
                --
                Text("")
                ConditionDragGhostText
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        ]
    }
}

fn parse_condition_tree_or_raw(condition: &str) -> crate::model::ConditionTree {
    parse_condition_tree(condition).unwrap_or_else(|| crate::model::ConditionTree {
        root: ConditionNode::Raw(condition.trim().to_string()),
    })
}

pub(super) fn resolve_condition_tree(
    cache: Option<&ConditionDraftCache>,
    project: &EditorProject,
    condition: &str,
) -> crate::model::ConditionTree {
    if let Some(cached) = cache
        && cached.script == project.active_tab
        && cached.cmd_idx == project.selected_command
        && cached.synced_hks.trim() == condition.trim()
    {
        return cached.tree.clone();
    }
    parse_condition_tree_or_raw(condition)
}

pub(super) fn active_condition_tree(
    state: &InspectorState,
    project: &EditorProject,
    condition: &str,
) -> crate::model::ConditionTree {
    resolve_condition_tree(state.condition_draft.as_ref(), project, condition)
}

pub(super) fn commit_condition_tree_edit(
    state: &mut InspectorState,
    project: &mut EditorProject,
    tree: crate::model::ConditionTree,
    rebuild_ui: bool,
) -> String {
    let next_cond = serialize_condition_tree(&tree);
    let mut hks_changed = false;
    if let Some(draft) = state.draft.as_mut()
        && let CommandFields::If { condition, .. } | CommandFields::While { condition } = draft
        && *condition != next_cond
    {
        *condition = next_cond.clone();
        hks_changed = true;
    }
    state.condition_draft = Some(ConditionDraftCache {
        script: project.active_tab.clone(),
        cmd_idx: project.selected_command,
        synced_hks: next_cond.clone(),
        tree,
    });
    if rebuild_ui {
        state.condition_draft_revision = state.condition_draft_revision.wrapping_add(1);
    }
    if hks_changed && let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    next_cond
}

fn classify_atom_source_kind(atom: &ConditionAtom) -> ConditionSourceKind {
    match atom.lhs_value() {
        ValueExpr::ProfileRead(_) => ConditionSourceKind::Profile,
        ValueExpr::SaveSlotQuery { .. } => ConditionSourceKind::SaveSlot,
        ValueExpr::InlineCall(op) if matches!(*op, Operation::System(SystemCommand::ScreenEffects)) => {
            ConditionSourceKind::DisplayPref
        }
        ValueExpr::InlineCall(_) => ConditionSourceKind::ProjectFn,
        ValueExpr::Variable(_) => ConditionSourceKind::Variable,
        ValueExpr::RawExpr(raw) => {
            let trimmed = raw.trim();
            if trimmed.starts_with("profile.read") {
                ConditionSourceKind::Profile
            } else if trimmed.starts_with("storage.exists")
                || trimmed.starts_with("storage.thumbnail")
                || trimmed.starts_with("storage.problem")
            {
                ConditionSourceKind::SaveSlot
            } else if trimmed.starts_with("display.") {
                ConditionSourceKind::DisplayPref
            } else if trimmed.ends_with(')') && !trimmed.contains(' ') {
                ConditionSourceKind::ProjectFn
            } else {
                ConditionSourceKind::RawFx
            }
        }
        _ => ConditionSourceKind::RawFx,
    }
}

fn on_toggle_raw_condition_mode(mut press: On<PointerPress>, mut state: ResMut<InspectorState>) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.raw_condition_mode = !state.raw_condition_mode;
    press.propagate(false);
}

fn on_toggle_condition_popout_press(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.condition_popout_open = !state.condition_popout_open;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_close_condition_popout_press(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut drag: ResMut<ConditionDragState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.condition_popout_open = false;
    drag.active = None;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_condition_popout_backdrop_press(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut drag: ResMut<ConditionDragState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.condition_popout_open = false;
    drag.active = None;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_condition_popout_dialog_close_requested(
    ev: On<DialogCloseRequested>,
    mut state: ResMut<InspectorState>,
    mut drag: ResMut<ConditionDragState>,
    mut q_shell: Query<(&mut DialogShell, &mut Node), With<ConditionPopoutModalRoot>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    state.condition_popout_open = false;
    drag.active = None;
    if let Ok((mut shell, mut node)) = q_shell.get_mut(ev.entity) {
        shell.open = false;
        node.display = Display::None;
    }
    redraw.write(RequestRedraw);
}

fn swallow_popout_panel_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_condition_source_kind_press(
    mut press: On<PointerPress>,
    q_btns: Query<&ConditionSourceKindBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    project.sync_authoring_index();

    let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
        CommandFields::If { condition, .. } | CommandFields::While { condition } => {
            Some(condition.clone())
        }
        _ => None,
    }) else {
        return;
    };
    let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
    let Some(ConditionNode::Atom(atom)) = tree.node_mut(&btn.path) else {
        return;
    };

    match btn.kind {
        ConditionSourceKind::Variable => {
            let first = collect_script_variables(&project)
                .into_iter()
                .next()
                .map(|(n, _)| n)
                .unwrap_or_else(|| "flag".into());
            atom.set_lhs_value(ValueExpr::Variable(first));
        }
        ConditionSourceKind::Profile => {
            let first_key = collect_project_profile_keys(&project)
                .into_iter()
                .next()
                .map(|(k, _)| k)
                .unwrap_or_else(|| "cleared".into());
            atom.set_lhs_value(ValueExpr::ProfileRead(ProfileRead::new(
                &first_key,
                TypeSelection::Explicit(ProfileValueKind::Bool),
                ProfileFallback::Literal(LiteralValue::Bool(false)),
            )));
            atom.op = ConditionOp::Truthy;
        }
        ConditionSourceKind::SaveSlot => {
            let first_slot = collect_project_save_slots(&project)
                .into_iter()
                .next()
                .map(|(s, _)| s)
                .unwrap_or_else(|| "continue".into());
            atom.set_lhs_value(ValueExpr::SaveSlotQuery {
                kind: SaveSlotQueryKind::Exists,
                slot: Box::new(ValueExpr::string(&first_slot)),
            });
            atom.op = ConditionOp::Truthy;
        }
        ConditionSourceKind::DisplayPref => {
            atom.set_lhs_value(ValueExpr::InlineCall(Box::new(Operation::System(
                SystemCommand::ScreenEffects,
            ))));
            atom.op = ConditionOp::Truthy;
        }
        ConditionSourceKind::ProjectFn => {
            let call = collect_project_functions(&project, project.active_tab.as_deref())
                .into_iter()
                .find(|s| s.return_type != "Unit")
                .map(|s| format!("{}()", s.call_name))
                .unwrap_or_else(|| "helperFn()".into());
            atom.set_lhs_value(parse_snippet_value(&call, &project));
            atom.op = ConditionOp::Truthy;
        }
        ConditionSourceKind::RawFx => {
            atom.set_lhs_value(ValueExpr::RawExpr(atom.lhs.clone()));
        }
    }
    commit_condition_tree_edit(&mut state, &mut project, tree, true);
}

fn on_condition_atom_text_committed(
    ev: On<TextFieldCommitted>,
    q_bind: Query<&ConditionAtomInputBinding>,
    mut q_cond_preview: Query<
        &mut Text,
        (
            With<ConditionLivePreviewText>,
            Without<InspectorSourcePreview>,
        ),
    >,
    mut q_src_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    let Ok(bind) = q_bind.get(ev.entity) else {
        return;
    };
    if validate_hks_expr_draft(&ev.value).is_err() {
        return;
    }
    let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
        CommandFields::If { condition, .. } | CommandFields::While { condition } => {
            Some(condition.clone())
        }
        _ => None,
    }) else {
        return;
    };
    let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
    let Some(node) = tree.node_mut(&bind.path) else {
        return;
    };
    match node {
        ConditionNode::Atom(atom) => {
            let parsed = parse_snippet_value(&ev.value, &project);
            if bind.is_rhs {
                atom.set_rhs_value(Some(parsed));
            } else {
                atom.set_lhs_value(parsed);
            }
        }
        ConditionNode::Raw(raw_expr) => {
            if bind.path.is_empty()
                && let Some( CommandFields::If { condition, .. } | CommandFields::While { condition }) =
                    state.draft.as_mut()
                && *condition != ev.value
            {
                *condition = ev.value.clone();
                if let Some(updated) = state.draft.clone()
                    && project.apply_inspector_edit_and_save(updated)
                {
                    state.last_revision = project.revision;
                    state.last_popout_revision = project.revision;
                    if let Ok(mut src_p) = q_src_preview.single_mut()
                        && let Some(item) = project.selected_command_item()
                    {
                        src_p.0 = super::panel::truncate_multiline(&item.raw_source, 8, 480);
                    }
                }
                return;
            }
            *raw_expr = ev.value.clone();
        }
        ConditionNode::Group { .. } => return,
    }
    let next_cond = commit_condition_tree_edit(&mut state, &mut project, tree, false);
    state.last_revision = project.revision;
    state.last_popout_revision = project.revision;
    for mut p in &mut q_cond_preview {
        p.0 = next_cond.clone();
    }
    if let Ok(mut src_p) = q_src_preview.single_mut()
        && let Some(item) = project.selected_command_item()
    {
        src_p.0 = super::panel::truncate_multiline(&item.raw_source, 8, 480);
    }
}

pub(super) fn on_condition_action_press(
    mut press: On<PointerPress>,
    q_btns: Query<&ConditionActionBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(action) = q_btns.get(press.event_target()).cloned() else {
        return;
    };
    let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
        CommandFields::If { condition, .. } | CommandFields::While { condition } => {
            Some(condition.clone())
        }
        _ => None,
    }) else {
        return;
    };
    let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
    match action {
        ConditionActionBtn::ToggleCombinator(path) => {
            tree.toggle_combinator(&path);
        }
        ConditionActionBtn::ToggleNegate(path) => {
            tree.toggle_negated(&path);
        }
        ConditionActionBtn::AddAtom {
            parent_path,
            promote_combinator,
        } => {
            tree.add_child(
                &parent_path,
                ConditionNode::Atom(ConditionAtom::default()),
                promote_combinator,
            );
        }
        ConditionActionBtn::AddGroup {
            parent_path,
            combinator,
        } => {
            let group = ConditionNode::Group {
                combinator,
                negated: false,
                children: Vec::new(),
            };
            let promote_comb = combinator.toggle();
            tree.add_child(&parent_path, group, promote_comb);
        }
        ConditionActionBtn::RemoveNode(path) => {
            tree.remove_node(&path);
        }
    }
    commit_condition_tree_edit(&mut state, &mut project, tree, true);
    press.propagate(false);
}

pub(super) fn sync_condition_popout_dialog_shell(
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    drag: Res<ConditionDragState>,
    mut state: ResMut<InspectorState>,
    mut q_shell: Query<&mut DialogShell, With<ConditionPopoutModalRoot>>,
) {
    let in_story = workspace_tab
        .as_deref()
        .copied()
        .unwrap_or(WorkbenchWorkspaceTab::Story)
        == WorkbenchWorkspaceTab::Story;
    let has_cond = in_story
        && matches!(
            state.draft,
            Some(CommandFields::If { .. } | CommandFields::While { .. })
        );
    if !has_cond && state.condition_popout_open {
        state.condition_popout_open = false;
    }
    if let Ok(mut shell) = q_shell.single_mut() {
        shell.open = state.condition_popout_open && has_cond;
        shell.close_on_escape = drag.active.is_none();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_condition_popout_on_change(
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    project: Res<EditorProject>,
    mut state: ResMut<InspectorState>,
    q_shell: Query<&DialogShell, With<ConditionPopoutModalRoot>>,
    mut q_scroll: Query<&mut ScrollPosition, With<ConditionPopoutScrollArea>>,
    q_body: Query<Entity, With<ConditionPopoutBody>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    let in_story = workspace_tab
        .as_deref()
        .copied()
        .unwrap_or(WorkbenchWorkspaceTab::Story)
        == WorkbenchWorkspaceTab::Story;
    let should_show = in_story
        && state.condition_popout_open
        && q_shell.single().map(|s| s.open).unwrap_or(true);
    let condition_opt = should_show.then(|| match state.draft.as_ref() {
        Some(CommandFields::If { condition, .. } | CommandFields::While { condition }) => {
            Some(condition.clone())
        }
        _ => None,
    }).flatten();

    let visibility_changed = state.last_condition_popout_open != condition_opt.is_some();
    state.last_condition_popout_open = condition_opt.is_some();

    let Some(condition) = condition_opt else {
        if visibility_changed && let Ok(body_ent) = q_body.single() {
            commands.entity(body_ent).despawn_children();
        }
        return;
    };

    let needs_rebuild = visibility_changed
        || state.last_popout_revision != project.revision
        || state.last_popout_raw_mode != state.raw_condition_mode
        || state.last_popout_selected_cmd != project.selected_command
        || state.last_popout_draft_revision != state.condition_draft_revision;
    if !needs_rebuild {
        return;
    }

    if visibility_changed && let Ok(mut scroll_pos) = q_scroll.single_mut() {
        scroll_pos.y = 0.0;
    }

    state.last_popout_revision = project.revision;
    state.last_popout_raw_mode = state.raw_condition_mode;
    state.last_popout_selected_cmd = project.selected_command;
    state.last_popout_draft_revision = state.condition_draft_revision;
    redraw.write(RequestRedraw);

    let Ok(body_ent) = q_body.single() else {
        return;
    };
    commands.entity(body_ent).despawn_children();
    let cond_tree = active_condition_tree(&state, &project, &condition);
    spawn_condition_editor_into(
        &mut commands,
        body_ent,
        &condition,
        &cond_tree,
        state.raw_condition_mode,
        true,
    );
}

fn combinator_accent(combinator: ConditionCombinator) -> Color {
    match combinator {
        ConditionCombinator::All => Color::srgb(0.32, 0.58, 0.96),
        ConditionCombinator::Any => Color::srgb(0.68, 0.45, 0.96),
    }
}

fn condition_node_drag_label(node: &ConditionNode) -> String {
    let raw = match node {
        ConditionNode::Atom(a) => {
            let neg = if a.negated { "!" } else { "" };
            if a.op.takes_rhs() {
                format!("{neg}{} {} {}", a.lhs.trim(), a.op.label(), a.rhs.trim())
            } else {
                format!("{neg}{} {}", a.lhs.trim(), a.op.label())
            }
        }
        ConditionNode::Group {
            combinator,
            negated,
            children,
        } => {
            let neg = if *negated { "NOT " } else { "" };
            format!(
                "{neg}{} ({} rules)",
                combinator.short_label(),
                children.len()
            )
        }
        ConditionNode::Raw(expr) => expr.trim().to_string(),
    };
    if raw.chars().count() > 36 {
        let cut: String = raw.chars().take(35).collect();
        format!("{cut}…")
    } else {
        raw
    }
}

fn queue_condition_text_input(
    commands: &mut Commands,
    parent: Entity,
    initial: String,
    placeholder: &'static str,
    path: Vec<usize>,
    is_rhs: bool,
) {
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        let input =
            crate::ui::widgets::spawn_text_field(world, parent, &initial, placeholder, true);
        world
            .entity_mut(input)
            .insert((
                ConditionAtomInputBinding { path, is_rhs },
                FieldSync {
                    last_committed: initial,
                    pending_seed: None,
                },
            ))
            .observe(on_condition_atom_text_committed);
    });
}

pub(super) fn spawn_condition_editor_into(
    commands: &mut Commands,
    parent: Entity,
    condition: &str,
    tree: &crate::model::ConditionTree,
    raw_mode: bool,
    wide_layout: bool,
) {
    let serialized_preview = serialize_condition_tree(tree);

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(7),
                padding: UiRect::all(px(if wide_layout { 10 } else { 7 })),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
        })
        .id();

    let header = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                column_gap: px(6),
            }
            Children [
                Text("Condition")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
            ]
        })
        .id();

    let right_controls = commands
        .spawn_scene(bsn! {
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
        })
        .id();

    if !wide_layout {
        let popout_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                ToggleConditionPopoutBtn
                Tooltip("Open Wide Condition Builder")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_toggle_condition_popout_press)
                Children [
                    @{icons::icon(Icon::Maximize2, 10.5, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(right_controls).add_child(popout_btn);
    }

    let fx_btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(6), px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({if raw_mode { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
            BorderColor::all(if raw_mode { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
            ToggleRawConditionModeBtn
            Tooltip("Toggle Visual Condition Builder / Raw Expression (fx)")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_toggle_raw_condition_mode)
            Children [
                Text("fx")
                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                TextColor({if raw_mode { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(right_controls).add_child(fx_btn);
    commands.entity(header).add_child(right_controls);
    commands.entity(card).add_child(header);

    if raw_mode {
        let raw_slot = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                ..default()
            })
            .id();
        queue_condition_text_input(
            commands,
            raw_slot,
            condition.to_string(),
            "Condition expression...",
            Vec::new(),
            false,
        );
        commands.entity(card).add_child(raw_slot);
        commands.entity(parent).add_child(card);
        return;
    }

    spawn_condition_node(commands, card, &tree.root, &[], wide_layout, 0);

    if !tree.root.is_group() {
        let footer = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                    row_gap: px(4),
                    margin: UiRect::top(px(1)),
                }
            })
            .id();

        let and_accent = combinator_accent(ConditionCombinator::All);
        let or_accent = combinator_accent(ConditionCombinator::Any);

        let add_and_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({and_accent.with_alpha(0.14)})
                BorderColor::all(and_accent.with_alpha(0.5))
                ConditionActionBtn::AddAtom {
                    parent_path: {Vec::new()},
                    promote_combinator: {ConditionCombinator::All},
                }
                Tooltip("Combine with another rule using AND")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_condition_action_press)
                Children [
                    Text("+ AND")
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(footer).add_child(add_and_btn);

        let add_or_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({or_accent.with_alpha(0.14)})
                BorderColor::all(or_accent.with_alpha(0.5))
                ConditionActionBtn::AddAtom {
                    parent_path: {Vec::new()},
                    promote_combinator: {ConditionCombinator::Any},
                }
                Tooltip("Combine with another rule using OR")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_condition_action_press)
                Children [
                    Text("+ OR")
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(footer).add_child(add_or_btn);

        let add_group_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                ConditionActionBtn::AddGroup {
                    parent_path: {Vec::new()},
                    combinator: {ConditionCombinator::Any},
                }
                Tooltip("Add a nested OR group")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_condition_action_press)
                Children [
                    Text("+ Group")
                    TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.0) }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(footer).add_child(add_group_btn);
        commands.entity(card).add_child(footer);
    }

    let preview_bar = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::FlexStart,
                column_gap: px(6),
                padding: UiRect::axes(px(7), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::srgb(0.08, 0.09, 0.11)})
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.55))
            Children [
                Text("hks")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                }
                Children [
                    Text({serialized_preview})
                    ConditionLivePreviewText
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_PRIMARY.with_alpha(0.88)})
                ]
            ]
        })
        .id();
    commands.entity(card).add_child(preview_bar);

    commands.entity(parent).add_child(card);
}

fn spawn_condition_node(
    commands: &mut Commands,
    parent: Entity,
    node: &ConditionNode,
    path: &[usize],
    wide_layout: bool,
    depth: usize,
) {
    match node {
        ConditionNode::Group {
            combinator,
            negated,
            children,
        } => {
            let accent = combinator_accent(*combinator);
            let can_drag_or_delete = !path.is_empty();
            let drag_label = condition_node_drag_label(node);

            let group_box = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(5),
                        padding: UiRect {
                            left: px(7),
                            right: px(6),
                            top: px(6),
                            bottom: px(6),
                        },
                        border: UiRect {
                            left: px(2.5),
                            right: px(1.0),
                            top: px(1.0),
                            bottom: px(1.0),
                        },
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BackgroundColor({accent.with_alpha(if depth % 2 == 0 { 0.055 } else { 0.085 })})
                    ConditionDropNode {
                        path: {path.to_vec()},
                        is_group: true,
                        in_popout: {wide_layout},
                    }
                })
                .insert(BorderColor {
                    left: accent.with_alpha(0.9),
                    top: colors::PANEL_BORDER.with_alpha(0.75),
                    right: colors::PANEL_BORDER.with_alpha(0.75),
                    bottom: colors::PANEL_BORDER.with_alpha(0.75),
                })
                .id();

            let header = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(4),
                    }
                })
                .id();

            let left_grp = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                })
                .id();

            if can_drag_or_delete {
                let grip = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: px(14),
                            height: px(20),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                        }
                        ConditionDragHandle {
                            path: {path.to_vec()},
                            label: {drag_label},
                            is_group: true,
                            in_popout: {wide_layout},
                        }
                        Tooltip("Drag group to reorder or reparent")
                        EntityCursor::System(SystemCursorIcon::Grab)
                        on(on_condition_drag_handle_press)
                        Children [
                            @{icons::icon(Icon::GripVertical, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(left_grp).add_child(grip);
            }

            let comb_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(3),
                    }
                    BackgroundColor({accent.with_alpha(0.22)})
                    BorderColor::all(accent.with_alpha(0.75))
                    ConditionActionBtn::ToggleCombinator({path.to_vec()})
                    Tooltip("Click to toggle AND / OR container")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_condition_action_press)
                    Children [
                        Text({combinator.short_label().to_string()})
                        TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.0) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                        --
                        @{icons::icon(Icon::ChevronDown, 9.5, colors::TEXT_PRIMARY.with_alpha(0.8))}
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(left_grp).add_child(comb_btn);

            let neg_active = *negated;
            let not_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if neg_active { colors::PAUSE_AMBER.with_alpha(0.24) } else { Color::NONE }})
                    BorderColor::all(if neg_active { colors::PAUSE_AMBER } else { colors::PANEL_BORDER })
                    ConditionActionBtn::ToggleNegate({path.to_vec()})
                    Tooltip("Negate this entire container: !( ... )")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_condition_action_press)
                    Children [
                        Text("NOT")
                        TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(9.5) }
                        TextColor({if neg_active { colors::PAUSE_AMBER } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(left_grp).add_child(not_btn);
            commands.entity(header).add_child(left_grp);

            let right_grp = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(3),
                    }
                })
                .id();

            let add_rule_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    ConditionActionBtn::AddAtom {
                        parent_path: {path.to_vec()},
                        promote_combinator: {*combinator},
                    }
                    Tooltip("Add rule inside this container")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_condition_action_press)
                    Children [
                        Text("+ Rule")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(right_grp).add_child(add_rule_btn);

            let add_subgroup_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    ConditionActionBtn::AddGroup {
                        parent_path: {path.to_vec()},
                        combinator: {combinator.toggle()},
                    }
                    Tooltip("Add nested container")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_condition_action_press)
                    Children [
                        Text("+ Group")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(right_grp).add_child(add_subgroup_btn);

            if can_drag_or_delete {
                let del_btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(3), px(2)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                        }
                        ConditionActionBtn::RemoveNode({path.to_vec()})
                        Tooltip("Remove group")
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_condition_action_press)
                        Children [
                            @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(right_grp).add_child(del_btn);
            }

            commands.entity(header).add_child(right_grp);
            commands.entity(group_box).add_child(header);

            let children_col = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(5),
                        padding: UiRect::left(px(2)),
                    }
                })
                .id();

            if children.is_empty() {
                let empty_hint = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            padding: UiRect::axes(px(8), px(7)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::GRAPH_BG.with_alpha(0.45)})
                        BorderColor::all(accent.with_alpha(0.32))
                        Pickable::IGNORE
                        Children [
                            Text("Drop rules here or click + Rule")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(children_col).add_child(empty_hint);
            } else {
                for (idx, child) in children.iter().enumerate() {
                    let mut child_path = path.to_vec();
                    child_path.push(idx);
                    spawn_condition_node(
                        commands,
                        children_col,
                        child,
                        &child_path,
                        wide_layout,
                        depth + 1,
                    );
                }
            }
            commands.entity(group_box).add_child(children_col);
            commands.entity(parent).add_child(group_box);
        }
        ConditionNode::Atom(atom) => {
            spawn_condition_atom_card(commands, parent, atom, path, wide_layout);
        }
        ConditionNode::Raw(raw_expr) => {
            let can_drag_or_delete = !path.is_empty();
            let drag_label = condition_node_drag_label(node);

            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        padding: UiRect::all(px(5)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::PANEL_BG.with_alpha(0.85)})
                    BorderColor::all(colors::PANEL_BORDER)
                    ConditionDropNode {
                        path: {path.to_vec()},
                        is_group: false,
                        in_popout: {wide_layout},
                    }
                })
                .id();

            if can_drag_or_delete {
                let grip = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: px(14),
                            height: px(20),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                        }
                        ConditionDragHandle {
                            path: {path.to_vec()},
                            label: {drag_label},
                            is_group: false,
                            in_popout: {wide_layout},
                        }
                        EntityCursor::System(SystemCursorIcon::Grab)
                        on(on_condition_drag_handle_press)
                        Children [
                            @{icons::icon(Icon::GripVertical, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(row).add_child(grip);
            }

            queue_condition_text_input(
                commands,
                row,
                raw_expr.clone(),
                "Expression...",
                path.to_vec(),
                false,
            );

            if can_drag_or_delete {
                let del_btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(3), px(2)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                        }
                        ConditionActionBtn::RemoveNode({path.to_vec()})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_condition_action_press)
                        Children [
                            @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(row).add_child(del_btn);
            }
            commands.entity(parent).add_child(row);
        }
    }
}

fn spawn_condition_atom_card(
    commands: &mut Commands,
    parent: Entity,
    atom: &ConditionAtom,
    path: &[usize],
    wide_layout: bool,
) {
    let can_drag_or_delete = !path.is_empty();
    let drag_label = condition_node_drag_label(&ConditionNode::Atom(atom.clone()));
    let active_source_kind = classify_atom_source_kind(atom);

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(6)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::PANEL_BG.with_alpha(0.92)})
            BorderColor::all(colors::PANEL_BORDER)
            ConditionDropNode {
                path: {path.to_vec()},
                is_group: false,
                in_popout: {wide_layout},
            }
        })
        .id();

    // Top bar: drag grip + Semantic Source Kind chips + [NOT] + [×]
    let top_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                column_gap: px(4),
            }
        })
        .id();

    let source_chips = commands
        .spawn_scene(bsn! {
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: px(3),
                row_gap: px(3),
            }
        })
        .id();

    if can_drag_or_delete {
        let grip = commands
            .spawn_scene(bsn! {
                Node {
                    width: px(14),
                    height: px(18),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                }
                ConditionDragHandle {
                    path: {path.to_vec()},
                    label: {drag_label},
                    is_group: false,
                    in_popout: {wide_layout},
                }
                Tooltip("Drag rule to reorder or move into group")
                EntityCursor::System(SystemCursorIcon::Grab)
                on(on_condition_drag_handle_press)
                Children [
                    @{icons::icon(Icon::GripVertical, 11.0, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(source_chips).add_child(grip);
    }

    for kind in ConditionSourceKind::ALL {
        let active = kind == active_source_kind;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(1.5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                ConditionSourceKindBtn {
                    path: {path.to_vec()},
                    kind: {kind},
                }
                Tooltip({kind.tooltip()})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_condition_source_kind_press)
                Children [
                    Text({kind.short_label()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(source_chips).add_child(chip);
    }
    commands.entity(top_row).add_child(source_chips);

    let right_actions = commands
        .spawn_scene(bsn! {
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(3),
            }
        })
        .id();

    let neg_active = atom.negated;
    let not_btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(5), px(1.5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({if neg_active { colors::PAUSE_AMBER.with_alpha(0.24) } else { Color::NONE }})
            BorderColor::all(if neg_active { colors::PAUSE_AMBER } else { colors::PANEL_BORDER })
            ConditionActionBtn::ToggleNegate({path.to_vec()})
            Tooltip("Negate this rule (!)")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_condition_action_press)
            Children [
                Text("NOT")
                TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(9.0) }
                TextColor({if neg_active { colors::PAUSE_AMBER } else { colors::TEXT_MUTED }})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(right_actions).add_child(not_btn);

    if can_drag_or_delete {
        let del_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(3), px(1.5)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                }
                ConditionActionBtn::RemoveNode({path.to_vec()})
                Tooltip("Remove rule")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_condition_action_press)
                Children [
                    @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(right_actions).add_child(del_btn);
    }

    commands.entity(top_row).add_child(right_actions);
    commands.entity(card).add_child(top_row);

    // LHS + Operator + optional RHS row
    let expr_dir = if wide_layout {
        FlexDirection::Row
    } else {
        FlexDirection::Column
    };
    let expr_align = if wide_layout {
        AlignItems::Center
    } else {
        AlignItems::Stretch
    };
    let expr_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: {expr_dir},
                align_items: {expr_align},
                column_gap: px(4),
                row_gap: px(4),
            }
        })
        .id();

    let lhs_group = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(3),
            }
        })
        .id();
    queue_condition_text_input(
        commands,
        lhs_group,
        atom.lhs.clone(),
        "Variable or check...",
        path.to_vec(),
        false,
    );
    let lhs_pick = commands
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
                target: {DropdownTarget::ConditionLhs { path: path.to_vec() }},
            }
            Tooltip("Pick variable, profile flag, or save slot")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_dropdown_trigger_press)
            Children [
                @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_PRIMARY)}
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(lhs_group).add_child(lhs_pick);
    commands.entity(expr_row).add_child(lhs_group);

    let rhs_grow: f32 = if atom.op.takes_rhs() { 1.0 } else { 0.0 };
    let rhs_row = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: {rhs_grow},
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(3),
            }
        })
        .id();
    let op_btn = commands
        .spawn_scene(bsn! {
            Node {
                height: px(25),
                padding: UiRect::horizontal(px(7)),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(3),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            DropdownTrigger {
                target: {DropdownTarget::ConditionOp { path: path.to_vec() }},
            }
            Tooltip("Comparison operator")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_dropdown_trigger_press)
            Children [
                Text({atom.op.label().to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
                --
                @{icons::icon(Icon::ChevronDown, 10.0, colors::TEXT_MUTED)}
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(rhs_row).add_child(op_btn);

    if atom.op.takes_rhs() {
        queue_condition_text_input(
            commands,
            rhs_row,
            atom.rhs.clone(),
            "Compare value...",
            path.to_vec(),
            true,
        );
        let rhs_pick = commands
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
                    target: {DropdownTarget::ConditionRhs { path: path.to_vec() }},
                }
                Tooltip("Pick value or variable")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_dropdown_trigger_press)
                Children [
                    @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_PRIMARY)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(rhs_row).add_child(rhs_pick);
    }

    commands.entity(expr_row).add_child(rhs_row);
    commands.entity(card).add_child(expr_row);
    commands.entity(parent).add_child(card);
}
