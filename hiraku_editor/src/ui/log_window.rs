//! IDE-style bottom status bar and Problems / Logs pop-up panel.
//!
//! - Bottom status bar sits along the bottom edge of the Workbench across all tabs,
//!   showing the active script on the left and dedicated Errors + Warnings (Problems)
//!   and Editor Logs buttons on the far right.
//! - Clicking either button opens/toggles the pop-up panel anchored above the bottom bar
//!   directly into Problems (listing errors & warnings with click-to-jump navigation)
//!   or Editor Logs.

use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{ButtonVariant, FeathersToolButton},
    },
    input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate},
    ui_widgets::Activate,
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};

use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::{BottomDrawerTab, EditorProject, LogLevel};
use crate::theme::colors;
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, MultiWindowManager,
    on_toggle_detach_panel_clicked,
};
use hiraku_engine::runtime_control::{RestartState, RuntimeControlStatus};

pub const STATUS_BAR_HEIGHT: f32 = 24.0;
const LOG_WINDOW_W: f32 = 560.0;
const LOG_WINDOW_H: f32 = 340.0;
const LOG_WINDOW_BOTTOM_MARGIN: f32 = STATUS_BAR_HEIGHT + 4.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LogFilter {
    #[default]
    All,
    IssuesOnly,
}

#[derive(Resource)]
struct LogWindowState {
    last_log_revision: u64,
    last_status_log_revision: u64,
    last_project_revision: u64,
    last_filter: LogFilter,
    filter: LogFilter,
    dragging: bool,
    position: Option<Vec2>,
    status_hovered: bool,
    log_btn_hovered: bool,
}

impl Default for LogWindowState {
    fn default() -> Self {
        Self {
            last_log_revision: u64::MAX,
            last_status_log_revision: u64::MAX,
            last_project_revision: u64::MAX,
            last_filter: LogFilter::All,
            filter: LogFilter::All,
            dragging: false,
            position: None,
            status_hovered: false,
            log_btn_hovered: false,
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct FloatingLogWindow;

#[derive(Component, Default, Clone, Copy)]
pub struct LogWindowHeader;

#[derive(Component, Default, Clone, Copy)]
pub struct LogWindowCloseButton;

#[derive(Component, Default, Clone, Copy)]
struct DrawerHeaderIcon;

#[derive(Component, Default, Clone, Copy)]
struct DrawerHeaderTitle;

#[derive(Component, Default, Clone, Copy)]
struct DrawerHeaderCount;

#[derive(Component, Default, Clone, Copy)]
struct ProblemsActionsGroup;

#[derive(Component, Default, Clone, Copy)]
struct LogsActionsGroup;

#[derive(Component, Default, Clone, Copy)]
struct LogWindowFilterIcon;

#[derive(Component, Default, Clone, Copy)]
struct LogWindowScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct LogWindowListBody;

#[derive(Component, Clone, Default)]
struct LogEntryLink {
    path: String,
    line: Option<usize>,
}

// Bottom IDE Status Bar markers
#[derive(Component, Default, Clone, Copy)]
pub struct EditorStatusBar;

#[derive(Component, Default, Clone, Copy)]
struct StatusBarLeftLabel;

#[derive(Component, Default, Clone, Copy)]
struct StatusBarProblemsButton;

#[derive(Component, Default, Clone, Copy)]
struct StatusBarErrorIcon;

#[derive(Component, Default, Clone, Copy)]
struct StatusBarErrorCount;

#[derive(Component, Default, Clone, Copy)]
struct StatusBarWarnIcon;

#[derive(Component, Default, Clone, Copy)]
struct StatusBarWarnCount;

#[derive(Component, Default, Clone, Copy)]
struct StatusBarLogButton;

#[derive(Component, Default, Clone, Copy)]
struct StatusBarLogDot;

pub struct LogWindowPlugin;

impl Plugin for LogWindowPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LogWindowState>().add_systems(
            Update,
            (
                handle_log_window_shortcuts,
                handle_log_window_drag_and_scroll,
                sync_status_bar_ui,
                sync_log_window_ui,
            )
                .chain(),
        );
    }
}

/// Compact IDE-style status bar docked along the very bottom of the Workbench.
pub fn status_bar_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: px(STATUS_BAR_HEIGHT),
            flex_shrink: 0.0,
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            padding: UiRect::horizontal(px(10)),
            column_gap: px(8),
            border: UiRect::top(px(1)),
        }
        EditorStatusBar
        BackgroundColor({colors::PANEL_HEADER_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Left: subtle active file path / context readout
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                min_width: px(0),
                flex_shrink: 1.0,
                overflow: Overflow::clip(),
            }
            Children [
                Text("")
                StatusBarLeftLabel
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
                TextLayout { linebreak: LineBreak::NoWrap }
                Pickable::IGNORE
            ]
            --
            // Right: Problems button (Errors + Warnings) + Logs button
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
                flex_shrink: 0.0,
            }
            Children [
                // Unified Errors + Warnings button (opens Problems tab)
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                    padding: UiRect::axes(px(7), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                    flex_shrink: 0.0,
                }
                StatusBarProblemsButton
                BackgroundColor({Color::NONE})
                BorderColor::all(Color::NONE)
                EntityCursor::System(SystemCursorIcon::Pointer)
                Tooltip("Problems")
                on(on_status_problems_over)
                on(on_status_problems_out)
                on(on_status_problems_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(Icon::CircleAlert, 11.5, colors::TEXT_MUTED)}
                        StatusBarErrorIcon
                        --
                        Text("0")
                        StatusBarErrorCount
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(Icon::TriangleAlert, 11.5, colors::TEXT_MUTED)}
                        StatusBarWarnIcon
                        --
                        Text("0")
                        StatusBarWarnCount
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                ]
                --
                // Log button right next to Problems (opens Logs tab)
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                    flex_shrink: 0.0,
                }
                StatusBarLogButton
                BackgroundColor({Color::NONE})
                BorderColor::all(Color::NONE)
                EntityCursor::System(SystemCursorIcon::Pointer)
                Tooltip("Editor Logs")
                on(on_status_log_over)
                on(on_status_log_out)
                on(on_status_log_press)
                Children [
                    @{icons::icon(Icon::ScrollText, 11.5, colors::TEXT_MUTED)}
                    --
                    Node {
                        width: px(5),
                        height: px(5),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    StatusBarLogDot
                    BackgroundColor({Color::NONE})
                    Pickable::IGNORE
                ]
            ]
        ]
    }
}

/// Pop-up Problems / Logs drawer anchored right above the bottom status bar.
pub fn log_window_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            right: px(10),
            bottom: px(LOG_WINDOW_BOTTOM_MARGIN),
            width: px(LOG_WINDOW_W),
            height: px(LOG_WINDOW_H),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(8)),
            overflow: Overflow::clip(),
        }
        ZIndex(80)
        FloatingLogWindow
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.65))
        Pickable::default()
        on(on_window_absorb_press)
        Children [
            // Draggable header bar with active view title and contextual actions
            Node {
                width: percent(100),
                height: px(34),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(8),
                border: UiRect::bottom(px(1)),
                border_radius: BorderRadius::top(px(7)),
            }
            LogWindowHeader
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            EntityCursor::System(SystemCursorIcon::Grab)
            on(on_header_press)
            Children [
                // Active view icon + title + item count badge
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Pickable::IGNORE
                Children [
                    @{icons::icon(Icon::CircleAlert, 13.0, colors::TEXT_MUTED)}
                    DrawerHeaderIcon
                    --
                    Text("Problems")
                    DrawerHeaderTitle
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border_radius: BorderRadius::all(px(9)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    Pickable::IGNORE
                    Children [
                        Text("0")
                        DrawerHeaderCount
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                ]
                --
                // Right action buttons
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(3),
                }
                Pickable::IGNORE
                Children [
                    // Problems-tab actions
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(3),
                    }
                    ProblemsActionsGroup
                    Children [
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::RefreshCw, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Re-run Diagnostics")
                        on(on_rerun_diagnostics)
                    ]
                    --
                    // Logs-tab actions
                    Node {
                        display: Display::None,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(3),
                    }
                    LogsActionsGroup
                    Children [
                        @FeathersToolButton {
                            @caption: bsn! {
                                @{icons::button_icon_colored(Icon::ListFilter, 13.0, colors::TEXT_MUTED)}
                                LogWindowFilterIcon
                            },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Toggle All / Issues Only")
                        on(on_toggle_filter)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::Trash2, 13.0)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Clear Logs")
                        on(on_clear_logs)
                    ]
                    --
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon(Icon::ExternalLink, 13.0)}
                            DetachPanelIcon(DetachablePanel::EditorLog)
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    DetachPanelButton(DetachablePanel::EditorLog)
                    Tooltip("Pop Out to Separate OS Window")
                    on(on_toggle_detach_panel_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    LogWindowCloseButton
                    Tooltip("Close (Esc)")
                    on(on_close_log_window)
                ]
            ]
            --
            // Scrollable Problems / Logs body
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
                padding: UiRect::all(px(8)),
            }
            LogWindowScrollArea
            ScrollPosition::default()
            Pickable::default()
            Children [
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                }
                LogWindowListBody
            ]
        ]
    }
}

fn on_status_problems_over(
    _: On<PointerOver>,
    mut state: ResMut<LogWindowState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    state.status_hovered = true;
    redraw.write(RequestRedraw);
}

fn on_status_problems_out(
    _: On<PointerOut>,
    mut state: ResMut<LogWindowState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    state.status_hovered = false;
    redraw.write(RequestRedraw);
}

fn on_status_problems_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    project.toggle_problems_drawer();
}

fn on_status_log_over(
    _: On<PointerOver>,
    mut state: ResMut<LogWindowState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    state.log_btn_hovered = true;
    redraw.write(RequestRedraw);
}

fn on_status_log_out(
    _: On<PointerOut>,
    mut state: ResMut<LogWindowState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    state.log_btn_hovered = false;
    redraw.write(RequestRedraw);
}

fn on_status_log_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    project.toggle_logs_drawer();
}

fn on_window_absorb_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_header_press(
    mut press: On<PointerPress>,
    multi_window: Res<MultiWindowManager>,
    mut state: ResMut<LogWindowState>,
) {
    if multi_window.is_detached(DetachablePanel::EditorLog) {
        return;
    }
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    state.dragging = true;
}

fn on_rerun_diagnostics(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.run_diagnostics();
}

fn on_toggle_filter(_: On<Activate>, mut state: ResMut<LogWindowState>) {
    state.filter = match state.filter {
        LogFilter::All => LogFilter::IssuesOnly,
        LogFilter::IssuesOnly => LogFilter::All,
    };
}

fn on_clear_logs(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.clear_logs();
}

fn on_close_log_window(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.set_log_window_open(false);
}

fn on_log_entry_press(
    mut press: On<PointerPress>,
    links: Query<&LogEntryLink>,
    workspace_tab: Option<Res<crate::layout::WorkbenchWorkspaceTab>>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<crate::ui::script_editor::ScriptEditorState>>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(link) = links.get(press.event_target()) {
        if workspace_tab.as_deref() == Some(&crate::layout::WorkbenchWorkspaceTab::Script)
            && let Some(se) = script_editor.as_deref_mut()
        {
            se.open_file(&project, &link.path, link.line);
        }
        project.focus_playing(&link.path, link.line);
        press.propagate(false);
    }
}

fn handle_log_window_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), Or<(With<EditableText>, With<crate::ui::script_editor::CodeEditorSurface>)>>,
    mut project: ResMut<EditorProject>,
) {
    if !project.log_window_open {
        return;
    }
    if focus.get().is_some_and(|e| editable.contains(e)) {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        project.set_log_window_open(false);
    }
}

fn handle_log_window_drag_and_scroll(
    project: Res<EditorProject>,
    multi_window: Res<MultiWindowManager>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<MouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut state: ResMut<LogWindowState>,
    mut q_win: Query<&mut Node, With<FloatingLogWindow>>,
    mut q_header: Query<&mut EntityCursor, With<LogWindowHeader>>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<LogWindowScrollArea>,
    >,
    q_body: Query<&ComputedNode, (With<LogWindowListBody>, Without<LogWindowScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut mouse_delta = Vec2::ZERO;
    for ev in motion.read() {
        mouse_delta += ev.delta;
    }

    if !project.log_window_open
        || !mouse_buttons.pressed(MouseButton::Left)
        || multi_window.is_detached(DetachablePanel::EditorLog)
    {
        if state.dragging {
            state.dragging = false;
            if let Ok(mut cursor) = q_header.single_mut() {
                *cursor = EntityCursor::System(
                    if multi_window.is_detached(DetachablePanel::EditorLog) {
                        SystemCursorIcon::Default
                    } else {
                        SystemCursorIcon::Grab
                    },
                );
            }
        }
    } else if state.dragging {
        if let Ok(mut cursor) = q_header.single_mut() {
            *cursor = EntityCursor::System(SystemCursorIcon::Grabbing);
        }
        if mouse_delta != Vec2::ZERO {
            let (win_w, win_h) = windows
                .single()
                .map(|w| (w.width(), w.height()))
                .unwrap_or((1540.0, 920.0));
            let default_pos = Vec2::new(
                (win_w - LOG_WINDOW_W - 10.0).max(8.0),
                (win_h - LOG_WINDOW_H - LOG_WINDOW_BOTTOM_MARGIN).max(42.0),
            );
            let pos = state.position.get_or_insert(default_pos);
            *pos += mouse_delta;
            pos.x = pos.x.clamp(8.0, (win_w - LOG_WINDOW_W - 8.0).max(8.0));
            pos.y = pos.y.clamp(
                42.0,
                (win_h - LOG_WINDOW_H - LOG_WINDOW_BOTTOM_MARGIN).max(42.0),
            );
            if let Ok(mut node) = q_win.single_mut() {
                node.right = Val::Auto;
                node.bottom = Val::Auto;
                node.left = px(pos.x);
                node.top = px(pos.y);
            }
        }
    }

    if !project.log_window_open {
        wheel.clear();
        return;
    }

    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == scroll_entity || parents.iter_ancestors(ent).any(|a| a == scroll_entity)
        })
    });
    if hovered {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 16.0).max(1.0);
        let content_h = q_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - viewport_h).max(0.0);
        let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next_y - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next_y;
            redraw.write(RequestRedraw);
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_status_bar_ui(
    project: Res<EditorProject>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut state: ResMut<LogWindowState>,
    mut q_left: Query<
        &mut Text,
        (
            With<StatusBarLeftLabel>,
            Without<StatusBarErrorCount>,
            Without<StatusBarWarnCount>,
        ),
    >,
    mut q_btn: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (
            With<StatusBarProblemsButton>,
            Without<StatusBarLogButton>,
            Without<StatusBarLogDot>,
        ),
    >,
    mut q_log_btn: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (
            With<StatusBarLogButton>,
            Without<StatusBarProblemsButton>,
            Without<StatusBarLogDot>,
        ),
    >,
    mut q_log_dot: Query<
        &mut BackgroundColor,
        (
            With<StatusBarLogDot>,
            Without<StatusBarProblemsButton>,
            Without<StatusBarLogButton>,
        ),
    >,
    mut q_err_icon: Query<
        &mut TextColor,
        (
            With<StatusBarErrorIcon>,
            Without<StatusBarErrorCount>,
            Without<StatusBarWarnIcon>,
            Without<StatusBarWarnCount>,
        ),
    >,
    mut q_err_cnt: Query<
        (&mut Text, &mut TextColor),
        (
            With<StatusBarErrorCount>,
            Without<StatusBarLeftLabel>,
            Without<StatusBarWarnCount>,
            Without<StatusBarErrorIcon>,
            Without<StatusBarWarnIcon>,
        ),
    >,
    mut q_warn_icon: Query<
        &mut TextColor,
        (
            With<StatusBarWarnIcon>,
            Without<StatusBarErrorIcon>,
            Without<StatusBarErrorCount>,
            Without<StatusBarWarnCount>,
        ),
    >,
    mut q_warn_cnt: Query<
        (&mut Text, &mut TextColor),
        (
            With<StatusBarWarnCount>,
            Without<StatusBarLeftLabel>,
            Without<StatusBarErrorCount>,
            Without<StatusBarErrorIcon>,
            Without<StatusBarWarnIcon>,
        ),
    >,
) {
    let errors = project.error_count();
    let warnings = project.warning_count();
    let problems_active =
        project.log_window_open && project.bottom_drawer_tab == BottomDrawerTab::Problems;
    let logs_active = project.log_window_open && project.bottom_drawer_tab == BottomDrawerTab::Logs;

    if let Ok((mut bg, mut border)) = q_btn.single_mut() {
        let next_bg = if problems_active {
            colors::TAB_ACTIVE_BG
        } else if state.status_hovered {
            colors::GRAPH_PORT_BG.with_alpha(0.75)
        } else {
            Color::NONE
        };
        let next_border = if problems_active {
            colors::TAB_ACTIVE_BORDER
        } else {
            Color::NONE
        };
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }
        let desired_border = BorderColor::all(next_border);
        if *border != desired_border {
            *border = desired_border;
        }
    }

    if let Ok((mut bg, mut border)) = q_log_btn.single_mut() {
        let next_bg = if logs_active {
            colors::TAB_ACTIVE_BG
        } else if state.log_btn_hovered {
            colors::GRAPH_PORT_BG.with_alpha(0.75)
        } else {
            Color::NONE
        };
        let next_border = if logs_active {
            colors::TAB_ACTIVE_BORDER
        } else {
            Color::NONE
        };
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }
        let desired_border = BorderColor::all(next_border);
        if *border != desired_border {
            *border = desired_border;
        }
    }

    if let Ok(mut dot_bg) = q_log_dot.single_mut() {
        let compile_failed =
            runtime_status.as_deref().map(|s| s.restart) == Some(RestartState::Failed);
        let color = if compile_failed || project.unread_errors > 0 || errors > 0 {
            colors::ERROR_RED
        } else if project.unread_warnings > 0 || warnings > 0 {
            colors::PAUSE_AMBER
        } else if logs_active {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::PLAY_GREEN.with_alpha(0.55)
        };
        if dot_bg.0 != color {
            dot_bg.0 = color;
        }
    }

    if state.last_project_revision == project.revision
        && state.last_status_log_revision == project.log_revision
    {
        return;
    }
    state.last_project_revision = project.revision;
    state.last_status_log_revision = project.log_revision;

    if let Ok(mut left_txt) = q_left.single_mut() {
        let desired = project
            .active_tab
            .as_deref()
            .unwrap_or(project.name.as_str())
            .to_string();
        if left_txt.0 != desired {
            left_txt.0 = desired;
        }
    }

    let err_color = if errors > 0 {
        colors::ERROR_RED
    } else {
        colors::TEXT_MUTED
    };
    let warn_color = if warnings > 0 {
        colors::PAUSE_AMBER
    } else {
        colors::TEXT_MUTED
    };

    if let Ok(mut icon_col) = q_err_icon.single_mut()
        && icon_col.0 != err_color
    {
        icon_col.0 = err_color;
    }
    if let Ok((mut cnt_txt, mut cnt_col)) = q_err_cnt.single_mut() {
        let desired = errors.to_string();
        if cnt_txt.0 != desired {
            cnt_txt.0 = desired;
        }
        if cnt_col.0 != err_color {
            cnt_col.0 = err_color;
        }
    }
    if let Ok(mut icon_col) = q_warn_icon.single_mut()
        && icon_col.0 != warn_color
    {
        icon_col.0 = warn_color;
    }
    if let Ok((mut cnt_txt, mut cnt_col)) = q_warn_cnt.single_mut() {
        let desired = warnings.to_string();
        if cnt_txt.0 != desired {
            cnt_txt.0 = desired;
        }
        if cnt_col.0 != warn_color {
            cnt_col.0 = warn_color;
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_log_window_ui(
    project: Res<EditorProject>,
    mut state: ResMut<LogWindowState>,
    mut q_win: Query<
        &mut Node,
        (
            With<FloatingLogWindow>,
            Without<ProblemsActionsGroup>,
            Without<LogsActionsGroup>,
        ),
    >,
    mut q_header_icon: Query<
        (&mut Text, &mut TextColor),
        (
            With<DrawerHeaderIcon>,
            Without<DrawerHeaderTitle>,
            Without<DrawerHeaderCount>,
            Without<LogWindowFilterIcon>,
        ),
    >,
    mut q_header_title: Query<
        &mut Text,
        (
            With<DrawerHeaderTitle>,
            Without<DrawerHeaderIcon>,
            Without<DrawerHeaderCount>,
        ),
    >,
    mut q_header_count: Query<
        &mut Text,
        (
            With<DrawerHeaderCount>,
            Without<DrawerHeaderIcon>,
            Without<DrawerHeaderTitle>,
        ),
    >,
    mut q_prob_actions: Query<
        &mut Node,
        (
            With<ProblemsActionsGroup>,
            Without<FloatingLogWindow>,
            Without<LogsActionsGroup>,
        ),
    >,
    mut q_logs_actions: Query<
        &mut Node,
        (
            With<LogsActionsGroup>,
            Without<FloatingLogWindow>,
            Without<ProblemsActionsGroup>,
        ),
    >,
    mut q_filter_icon: Query<
        &mut TextColor,
        (With<LogWindowFilterIcon>, Without<DrawerHeaderIcon>),
    >,
    mut q_scroll: Query<&mut ScrollPosition, With<LogWindowScrollArea>>,
    q_body: Query<Entity, With<LogWindowListBody>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if state.last_log_revision == project.log_revision && state.last_filter == state.filter {
        return;
    }
    redraw.write(RequestRedraw);
    state.last_log_revision = project.log_revision;
    state.last_filter = state.filter;

    let active_tab = project.bottom_drawer_tab;

    if let Ok(mut win_node) = q_win.single_mut() {
        win_node.display = if project.log_window_open {
            Display::Flex
        } else {
            Display::None
        };
    }

    if let Ok(mut n) = q_prob_actions.single_mut() {
        n.display = if active_tab == BottomDrawerTab::Problems {
            Display::Flex
        } else {
            Display::None
        };
    }
    if let Ok(mut n) = q_logs_actions.single_mut() {
        n.display = if active_tab == BottomDrawerTab::Logs {
            Display::Flex
        } else {
            Display::None
        };
    }

    if let Ok(mut filter_color) = q_filter_icon.single_mut() {
        filter_color.0 = match state.filter {
            LogFilter::All => colors::TEXT_MUTED,
            LogFilter::IssuesOnly => colors::PAUSE_AMBER,
        };
    }

    let total_problems = project.error_count() + project.warning_count();
    let filtered_logs: Vec<_> = project
        .logs
        .iter()
        .rev()
        .filter(|entry| match state.filter {
            LogFilter::All => true,
            LogFilter::IssuesOnly => matches!(entry.level, LogLevel::Warn | LogLevel::Error),
        })
        .collect();

    if let Ok((mut icon_txt, mut icon_col)) = q_header_icon.single_mut() {
        let (glyph, col) = match active_tab {
            BottomDrawerTab::Problems => {
                let col = if project.error_count() > 0 {
                    colors::ERROR_RED
                } else if project.warning_count() > 0 {
                    colors::PAUSE_AMBER
                } else {
                    colors::TEXT_MUTED
                };
                (Icon::CircleAlert, col)
            }
            BottomDrawerTab::Logs => (Icon::ScrollText, colors::GRAPH_NODE_SELECTED_BORDER),
        };
        icon_txt.0 = String::from(glyph.unicode());
        icon_col.0 = col;
    }
    if let Ok(mut title_txt) = q_header_title.single_mut() {
        title_txt.0 = match active_tab {
            BottomDrawerTab::Problems => "Problems".to_string(),
            BottomDrawerTab::Logs => "Editor Logs".to_string(),
        };
    }
    if let Ok(mut count_txt) = q_header_count.single_mut() {
        count_txt.0 = match active_tab {
            BottomDrawerTab::Problems => total_problems.to_string(),
            BottomDrawerTab::Logs => filtered_logs.len().to_string(),
        };
    }

    if !project.log_window_open {
        return;
    }

    if let Ok(mut sp) = q_scroll.single_mut() {
        sp.y = 0.0;
    }

    let Ok(body_entity) = q_body.single() else {
        return;
    };
    commands.entity(body_entity).despawn_children();

    match active_tab {
        BottomDrawerTab::Problems => {
            if project.diagnostics.is_empty() && project.warnings.is_empty() {
                spawn_empty_state(
                    &mut commands,
                    body_entity,
                    Some((Icon::CircleCheck, colors::PLAY_GREEN)),
                    "No problems detected.",
                );
                return;
            }

            for diag in &project.diagnostics {
                spawn_problem_row(&mut commands, body_entity, diag, true);
            }
            for warn in &project.warnings {
                spawn_problem_row(&mut commands, body_entity, warn, false);
            }
        }
        BottomDrawerTab::Logs => {
            if filtered_logs.is_empty() {
                let msg = match state.filter {
                    LogFilter::All => "No log entries yet.",
                    LogFilter::IssuesOnly => "No warnings or errors recorded.",
                };
                spawn_empty_state(&mut commands, body_entity, None, msg);
                return;
            }

            for entry in filtered_logs {
                let (glyph, accent, row_bg) = match entry.level {
                    LogLevel::Info => (
                        Icon::Info,
                        colors::TEXT_MUTED,
                        colors::GRAPH_PORT_BG.with_alpha(0.55),
                    ),
                    LogLevel::Warn => (
                        Icon::TriangleAlert,
                        colors::PAUSE_AMBER,
                        Color::srgba(0.45, 0.34, 0.08, 0.25),
                    ),
                    LogLevel::Error => (
                        Icon::CircleAlert,
                        colors::ERROR_RED,
                        Color::srgba(0.46, 0.12, 0.12, 0.32),
                    ),
                };
                let ts = entry.timestamp.clone();
                let msg = entry.message.clone();
                let has_link = entry.source_path.is_some();
                let border_color = if matches!(entry.level, LogLevel::Error) {
                    colors::ERROR_RED.with_alpha(0.45)
                } else {
                    colors::PANEL_BORDER.with_alpha(0.6)
                };
                let msg_color = if matches!(entry.level, LogLevel::Info) {
                    colors::TEXT_PRIMARY
                } else {
                    accent
                };

                let mut row_cmd = commands.spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::FlexStart,
                        column_gap: px(7),
                        padding: UiRect::axes(px(8), px(5)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({row_bg})
                    BorderColor::all(border_color)
                    Children [
                        Node {
                            margin: UiRect::top(px(1)),
                            flex_shrink: 0.0,
                        }
                        Children [
                            @{icons::icon(glyph, 12.5, accent)}
                        ]
                        --
                        Text({ts})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                        }
                        Children [
                            Text({msg})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({msg_color})
                            TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
                        ]
                    ]
                });
                if has_link && let Some(path) = entry.source_path.clone() {
                    row_cmd.insert((
                        LogEntryLink {
                            path,
                            line: entry.source_line,
                        },
                        EntityCursor::System(SystemCursorIcon::Pointer),
                    ));
                    row_cmd.observe(on_log_entry_press);
                }
                let row_id = row_cmd.id();
                commands.entity(body_entity).add_child(row_id);
            }
        }
    }
}

fn spawn_empty_state(
    commands: &mut Commands,
    parent: Entity,
    badge: Option<(Icon, Color)>,
    msg: &str,
) {
    let text_owned = msg.to_string();
    let row = commands
        .spawn((
            Node {
                width: percent(100),
                padding: UiRect::all(px(18)),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                column_gap: px(6),
                ..default()
            },
        ))
        .id();
    if let Some((glyph, col)) = badge {
        let icon_ent = commands.spawn_scene(icons::icon(glyph, 13.0, col)).id();
        commands.entity(row).add_child(icon_ent);
    }
    let txt_ent = commands
        .spawn_scene(bsn! {
            Text({text_owned})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: size::COMPACT_FONT,
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id();
    commands.entity(row).add_child(txt_ent);
    commands.entity(parent).add_child(row);
}

fn spawn_problem_row(
    commands: &mut Commands,
    parent: Entity,
    diag: &crate::model::EditorDiagnostic,
    is_error: bool,
) {
    let (glyph, accent, row_bg, border_color) = if is_error {
        (
            Icon::CircleAlert,
            colors::ERROR_RED,
            Color::srgba(0.46, 0.12, 0.12, 0.30),
            colors::ERROR_RED.with_alpha(0.42),
        )
    } else {
        (
            Icon::TriangleAlert,
            colors::PAUSE_AMBER,
            Color::srgba(0.45, 0.34, 0.08, 0.24),
            colors::PAUSE_AMBER.with_alpha(0.38),
        )
    };
    let loc = diag.display_location();
    let msg = diag.message.clone();
    let mut row_cmd = commands.spawn_scene(bsn! {
        Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::FlexStart,
            column_gap: px(7),
            padding: UiRect::axes(px(8), px(5)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor({row_bg})
        BorderColor::all(border_color)
        Children [
            Node {
                margin: UiRect::top(px(1)),
                flex_shrink: 0.0,
            }
            Children [
                @{icons::icon(glyph, 12.5, accent)}
            ]
            --
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(2),
            }
            Children [
                Text({msg})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
                --
                Text({loc})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
                TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
            ]
        ]
    });
    if !diag.path.is_empty() {
        row_cmd.insert((
            LogEntryLink {
                path: diag.path.clone(),
                line: diag.line,
            },
            EntityCursor::System(SystemCursorIcon::Pointer),
        ));
        row_cmd.observe(on_log_entry_press);
    }
    let row_id = row_cmd.id();
    commands.entity(parent).add_child(row_id);
}
