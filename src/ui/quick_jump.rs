//! Global Quick Jump / Search Palette (`Cmd+P` / `Cmd+K` / `Cmd+Shift+F`)
//! and Safe Rename Script / Folder refactor modal.

use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersButton, FeathersTextInput, FeathersTextInputContainer,
        },
        display::caption,
        font_styles::InheritableFont,
    },
    input_focus::{FocusCause, InputFocus},
    picking::cursor::EntityCursor,
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui_widgets::Activate,
    window::SystemCursorIcon,
};

use crate::icons::{self, Icon};
use crate::model::{
    EditorProject, GraphScope,
    graph::display_script_name,
    project::GlobalSearchHit,
};
use crate::theme::colors;
use crate::ui::node_graph::{GraphCanvasView, GraphViewport};
use crate::ui::start_screen::AppViewMode;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameTarget {
    Script(String),
    Folder(String),
}

#[derive(Resource, Default)]
pub struct QuickJumpState {
    pub open: bool,
    pub query: String,
    pub hits: Vec<GlobalSearchHit>,
    pub selected: usize,
    pub pending_seed_focus: bool,
    pub revision: u64,
    last_built_revision: u64,
}

impl QuickJumpState {
    pub fn open_palette(&mut self, initial_query: String) {
        self.open = true;
        self.query = initial_query;
        self.selected = 0;
        self.pending_seed_focus = true;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.pending_seed_focus = false;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

#[derive(Resource, Default)]
pub struct RenameModalState {
    pub target: Option<RenameTarget>,
    pub draft_name: String,
    pub error: Option<String>,
    pub pending_seed_focus: bool,
    pub revision: u64,
}

impl RenameModalState {
    pub fn open_for_script(&mut self, path: String) {
        let stem = display_script_name(&path);
        self.target = Some(RenameTarget::Script(path));
        self.draft_name = stem;
        self.error = None;
        self.pending_seed_focus = true;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn open_for_folder(&mut self, folder: String) {
        self.draft_name = folder.clone();
        self.target = Some(RenameTarget::Folder(folder));
        self.error = None;
        self.pending_seed_focus = true;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn close(&mut self) {
        if self.target.is_some() {
            self.target = None;
            self.error = None;
            self.pending_seed_focus = false;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
struct QuickJumpModalRoot;

#[derive(Component, Default, Clone, Copy)]
struct QuickJumpInput;

#[derive(Component, Default, Clone, Copy)]
struct QuickJumpResultsList;

#[derive(Component, Clone, Copy, Default)]
struct QuickJumpResultRow {
    index: usize,
}

#[derive(Component, Default, Clone, Copy)]
struct RenameModalRoot;

#[derive(Component, Default, Clone, Copy)]
struct RenameModalTitle;

#[derive(Component, Default, Clone, Copy)]
struct RenameModalInput;

#[derive(Component, Default, Clone, Copy)]
struct RenameModalError;

pub struct QuickJumpPlugin;

impl Plugin for QuickJumpPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<QuickJumpState>()
            .init_resource::<RenameModalState>()
            .add_systems(
                Update,
                (
                    handle_quick_jump_shortcuts,
                    sync_quick_jump_modal,
                    sync_rename_modal,
                ),
            );
    }
}

pub fn quick_jump_and_rename_overlays_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
        }
        ZIndex(125)
        Pickable::IGNORE
        Children [
            // Quick Jump / Global Search Palette (`Cmd+P` / `Cmd+K` / `Cmd+Shift+F`)
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
                display: Display::None,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::FlexStart,
                padding: UiRect::top(px(74)),
            }
            QuickJumpModalRoot
            BackgroundColor({Color::srgba(0.03, 0.035, 0.045, 0.56)})
            Pickable::default()
            on(on_quick_jump_backdrop_press)
            Children [
                Node {
                    width: px(540),
                    max_height: px(440),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(12)),
                    row_gap: px(8),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({colors::PANEL_BG})
                BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.65))
                Pickable::default()
                on(on_modal_card_swallow)
                Children [
                    @FeathersTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(32),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                        padding: UiRect::horizontal(px(8)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(6)),
                    }
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        @{icons::icon(Icon::Search, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        @FeathersTextInput
                        QuickJumpInput
                        InheritableFont {
                            font: fonts::REGULAR,
                            font_size: FontSize::Px(13.0),
                        }
                        on(on_quick_jump_text_changed)
                    ]
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(2),
                        overflow: Overflow::clip_y(),
                    }
                    QuickJumpResultsList
                ]
            ]
            --
            // Safe Rename Script / Folder Modal
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
                display: Display::None,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
            }
            RenameModalRoot
            BackgroundColor({Color::srgba(0.03, 0.035, 0.045, 0.62)})
            Pickable::default()
            on(on_rename_backdrop_press)
            Children [
                Node {
                    width: px(390),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(16)),
                    row_gap: px(10),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({colors::PANEL_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Pickable::default()
                on(on_modal_card_swallow)
                Children [
                    Text("Rename Script")
                    RenameModalTitle
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(14.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Text("All story.goto / story.call references across the project will update automatically.")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    @FeathersTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(30),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.65))
                    Children [
                        @FeathersTextInput
                        RenameModalInput
                        InheritableFont {
                            font: fonts::MONO,
                            font_size: FontSize::Px(12.5),
                        }
                        on(on_rename_text_changed)
                    ]
                    --
                    Text("")
                    RenameModalError
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::ERROR_RED})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        justify_content: JustifyContent::FlexEnd,
                        column_gap: px(8),
                    }
                    Children [
                        @FeathersButton {
                            @caption: bsn! { @caption("Cancel") },
                            @variant: ButtonVariant::Plain,
                        }
                        on(on_rename_cancel_clicked)
                        --
                        @FeathersButton {
                            @caption: bsn! { @caption("Rename") },
                            @variant: ButtonVariant::Primary,
                        }
                        on(on_rename_confirm_clicked)
                    ]
                ]
            ]
        ]
    }
}

fn on_modal_card_swallow(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_quick_jump_backdrop_press(mut press: On<PointerPress>, mut qj: ResMut<QuickJumpState>) {
    if press.button == PointerButton::Primary {
        press.propagate(false);
        qj.close();
    }
}

fn on_rename_backdrop_press(mut press: On<PointerPress>, mut rm: ResMut<RenameModalState>) {
    if press.button == PointerButton::Primary {
        press.propagate(false);
        rm.close();
    }
}

fn on_quick_jump_text_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<QuickJumpInput>>,
    mut qj: ResMut<QuickJumpState>,
) {
    if !qj.open || qj.pending_seed_focus {
        return;
    }
    let val = q_input.value().to_string();
    if qj.query != val {
        qj.query = val;
        qj.selected = 0;
        qj.revision = qj.revision.wrapping_add(1);
    }
}

fn on_rename_text_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<RenameModalInput>>,
    mut rm: ResMut<RenameModalState>,
) {
    if rm.target.is_none() || rm.pending_seed_focus {
        return;
    }
    let val = q_input.value().to_string();
    if rm.draft_name != val {
        rm.draft_name = val;
        rm.error = None;
    }
}

fn on_rename_cancel_clicked(_: On<Activate>, mut rm: ResMut<RenameModalState>) {
    rm.close();
}

fn commit_rename(rm: &mut RenameModalState, project: &mut EditorProject) {
    let Some(target) = rm.target.clone() else {
        return;
    };
    let name = rm.draft_name.clone();
    let res = match target {
        RenameTarget::Script(old_path) => project.rename_script(&old_path, &name).map(|_| ()),
        RenameTarget::Folder(old_folder) => project.rename_folder(&old_folder, &name).map(|_| ()),
    };
    match res {
        Ok(()) => rm.close(),
        Err(err) => {
            rm.error = Some(err);
            rm.revision = rm.revision.wrapping_add(1);
        }
    }
}

fn on_rename_confirm_clicked(
    _: On<Activate>,
    mut rm: ResMut<RenameModalState>,
    mut project: ResMut<EditorProject>,
) {
    commit_rename(&mut rm, &mut project);
}

fn jump_to_hit(
    hit: &GlobalSearchHit,
    project: &mut EditorProject,
    view: &mut GraphCanvasView,
    q_vp: &Query<&ComputedNode, With<GraphViewport>>,
) {
    if let Some(line) = hit.line {
        project.jump_to_script_line(&hit.path, line);
    } else {
        project.open_script(&hit.path);
    }
    if project.graph_scope != GraphScope::Root {
        project.graph_scope = GraphScope::Root;
        project.bump_graph();
    }
    if let Some(node_id) = project.graph.node_for_script(&hit.path).map(ToString::to_string)
        && let Some(node_pos) = project.graph.node(&node_id).map(|n| n.position)
    {
        project.select_graph_node(Some(node_id));
        let vp_size = q_vp
            .single()
            .map(|c| c.size() * c.inverse_scale_factor())
            .unwrap_or(Vec2::new(720.0, 340.0));
        view.target_zoom = view.target_zoom.clamp(0.80, 1.08);
        let center_world = node_pos + Vec2::new(118.0, 64.0);
        view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_quick_jump_shortcuts(
    view_mode: Res<AppViewMode>,
    keys: Res<ButtonInput<KeyCode>>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut qj: ResMut<QuickJumpState>,
    mut rm: ResMut<RenameModalState>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
) {
    if *view_mode != AppViewMode::Workbench {
        qj.close();
        rm.close();
        return;
    }

    if rm.target.is_some() {
        if keys.just_pressed(KeyCode::Escape) {
            rm.close();
            return;
        }
        if keys.just_pressed(KeyCode::Enter) {
            commit_rename(&mut rm, &mut project);
            return;
        }
        return;
    }

    let cmd = keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);

    if cmd
        && (keys.just_pressed(KeyCode::KeyP)
            || keys.just_pressed(KeyCode::KeyK)
            || (shift && keys.just_pressed(KeyCode::KeyF)))
    {
        if qj.open {
            qj.close();
        } else {
            let initial = project.search_query.clone();
            qj.open_palette(initial);
        }
        return;
    }

    if !qj.open {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        qj.close();
        return;
    }
    if keys.just_pressed(KeyCode::ArrowDown) && !qj.hits.is_empty() {
        qj.selected = (qj.selected + 1) % qj.hits.len();
        qj.revision = qj.revision.wrapping_add(1);
        return;
    }
    if keys.just_pressed(KeyCode::ArrowUp) && !qj.hits.is_empty() {
        qj.selected = if qj.selected == 0 {
            qj.hits.len() - 1
        } else {
            qj.selected - 1
        };
        qj.revision = qj.revision.wrapping_add(1);
        return;
    }
    if keys.just_pressed(KeyCode::Enter)
        && let Some(hit) = qj.hits.get(qj.selected).cloned()
    {
        jump_to_hit(&hit, &mut project, &mut view, &q_vp);
        qj.close();
    }
}

fn sync_quick_jump_modal(
    mut commands: Commands,
    project: Res<EditorProject>,
    mut focus: ResMut<InputFocus>,
    mut qj: ResMut<QuickJumpState>,
    mut q_modal: Query<&mut Node, (With<QuickJumpModalRoot>, Without<QuickJumpResultsList>)>,
    mut q_input: Query<(Entity, &mut EditableText), With<QuickJumpInput>>,
    q_list: Query<Entity, With<QuickJumpResultsList>>,
) {
    if let Ok(mut style) = q_modal.single_mut() {
        let desired = if qj.open {
            Display::Flex
        } else {
            Display::None
        };
        if style.display != desired {
            style.display = desired;
        }
    }
    if qj.open && qj.pending_seed_focus {
        if let Ok((input_e, mut editable)) = q_input.single_mut() {
            editable.queue_edit(TextEdit::SelectAll);
            editable.queue_edit(TextEdit::Insert(qj.query.clone().into()));
            focus.set(input_e, FocusCause::Navigated);
            qj.pending_seed_focus = false;
        }
    }
    if qj.last_built_revision == qj.revision {
        return;
    }
    qj.last_built_revision = qj.revision;

    let Ok(list_entity) = q_list.single() else {
        return;
    };
    commands.entity(list_entity).despawn_children();
    if !qj.open {
        qj.hits.clear();
        return;
    }

    let hits = if qj.query.trim().is_empty() {
        project
            .documents
            .keys()
            .filter(|p| !project.is_ui_script(p))
            .take(12)
            .map(|p| GlobalSearchHit {
                path: p.clone(),
                command_index: None,
                line: None,
                preview: format!("Script  {p}"),
            })
            .collect()
    } else {
        project.search_project(&qj.query, 12)
    };
    qj.selected = qj.selected.min(hits.len().saturating_sub(1));
    qj.hits = hits;

    if qj.hits.is_empty() {
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(12)),
                    justify_content: JustifyContent::Center,
                }
                Children [
                    Text("No matching scripts or dialogue lines")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(list_entity).add_child(empty);
        return;
    }

    for (idx, hit) in qj.hits.iter().enumerate() {
        let is_selected = idx == qj.selected;
        let title = display_script_name(&hit.path);
        let subtitle = match hit.line {
            Some(l) => format!("{}:{}  {}", hit.path, l, truncate_hit(&hit.preview, 48)),
            None => hit.path.clone(),
        };
        let icon = if hit.line.is_some() {
            Icon::MessageSquare
        } else {
            Icon::FileText
        };
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(10),
                    padding: UiRect::axes(px(9), px(6)),
                    border_radius: BorderRadius::all(px(5)),
                }
                BackgroundColor({if is_selected { colors::ROW_SELECTED_BG } else { Color::NONE }})
                QuickJumpResultRow { index: {idx} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_jump_row_over)
                on(on_quick_jump_row_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(7),
                        flex_shrink: 0.0,
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(icon, 13.0, if is_selected { colors::GRAPH_NODE_SELECTED_BORDER } else { colors::TEXT_MUTED })}
                        --
                        Text({title})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(12.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Text({subtitle})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(list_entity).add_child(row);
    }
}

fn truncate_hit(s: &str, max_chars: usize) -> String {
    let single = s.replace('\n', " ");
    if single.chars().count() <= max_chars {
        single
    } else {
        let mut out: String = single.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn on_quick_jump_row_over(
    over: On<PointerOver>,
    rows: Query<&QuickJumpResultRow>,
    mut qj: ResMut<QuickJumpState>,
) {
    if let Ok(row) = rows.get(over.event_target())
        && qj.selected != row.index
    {
        qj.selected = row.index;
        qj.revision = qj.revision.wrapping_add(1);
    }
}

fn on_quick_jump_row_press(
    mut press: On<PointerPress>,
    rows: Query<&QuickJumpResultRow>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut qj: ResMut<QuickJumpState>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(row) = rows.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    if let Some(hit) = qj.hits.get(row.index).cloned() {
        jump_to_hit(&hit, &mut project, &mut view, &q_vp);
        qj.close();
    }
}

fn sync_rename_modal(
    mut focus: ResMut<InputFocus>,
    mut rm: ResMut<RenameModalState>,
    mut q_modal: Query<&mut Node, With<RenameModalRoot>>,
    mut q_title: Query<&mut Text, (With<RenameModalTitle>, Without<RenameModalError>)>,
    mut q_error: Query<&mut Text, (With<RenameModalError>, Without<RenameModalTitle>)>,
    mut q_input: Query<(Entity, &mut EditableText), With<RenameModalInput>>,
) {
    let open = rm.target.is_some();
    if let Ok(mut style) = q_modal.single_mut() {
        let desired = if open { Display::Flex } else { Display::None };
        if style.display != desired {
            style.display = desired;
        }
    }
    if !open {
        return;
    }
    if let Ok(mut title) = q_title.single_mut() {
        let desired = match &rm.target {
            Some(RenameTarget::Script(p)) => format!("Rename Script — {}", display_script_name(p)),
            Some(RenameTarget::Folder(f)) => format!("Rename Folder — {f}"),
            None => String::new(),
        };
        if title.0 != desired {
            title.0 = desired;
        }
    }
    if let Ok(mut err_text) = q_error.single_mut() {
        let desired = rm.error.clone().unwrap_or_default();
        if err_text.0 != desired {
            err_text.0 = desired;
        }
    }
    if rm.pending_seed_focus
        && let Ok((input_e, mut editable)) = q_input.single_mut()
    {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(rm.draft_name.clone().into()));
        editable.queue_edit(TextEdit::SelectAll);
        focus.set(input_e, FocusCause::Navigated);
        rm.pending_seed_focus = false;
    }
}
