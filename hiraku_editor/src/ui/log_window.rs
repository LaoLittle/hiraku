//! Floating, draggable Editor Log window toggled from the top-right Log button.
//!
//! Replaces the old inline "Ready" status label so status updates never shift the toolbar layout.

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
use crate::model::{EditorProject, LogLevel};
use crate::theme::colors;
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, MultiWindowManager,
    on_toggle_detach_panel_clicked,
};

const LOG_WINDOW_W: f32 = 540.0;
const LOG_WINDOW_H: f32 = 340.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LogFilter {
    #[default]
    All,
    IssuesOnly,
}

#[derive(Resource)]
struct LogWindowState {
    last_log_revision: u64,
    last_filter: LogFilter,
    filter: LogFilter,
    dragging: bool,
    position: Option<Vec2>,
}

impl Default for LogWindowState {
    fn default() -> Self {
        Self {
            last_log_revision: u64::MAX,
            last_filter: LogFilter::All,
            filter: LogFilter::All,
            dragging: false,
            position: None,
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct FloatingLogWindow;

#[derive(Component, Default, Clone, Copy)]
struct LogWindowHeader;

#[derive(Component, Default, Clone, Copy)]
struct LogWindowCountLabel;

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

pub struct LogWindowPlugin;

impl Plugin for LogWindowPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LogWindowState>().add_systems(
            Update,
            (
                handle_log_window_shortcuts,
                handle_log_window_drag_and_scroll,
                sync_log_window_ui,
            ),
        );
    }
}

pub fn log_window_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            right: px(12),
            top: px(46),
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
        BackgroundColor({colors::PANEL_BG.with_alpha(0.97)})
        BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.65))
        Pickable::default()
        on(on_window_absorb_press)
        Children [
            // Draggable header bar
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
            }
            LogWindowHeader
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            EntityCursor::System(SystemCursorIcon::Grab)
            on(on_header_press)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                }
                Children [
                    @{icons::icon(Icon::ScrollText, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                    --
                    Text("Editor Log")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: size::MEDIUM_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Node {
                        padding: UiRect::axes(px(6), px(1)),
                        border_radius: BorderRadius::all(px(10)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    Pickable::IGNORE
                    Children [
                        Text("0")
                        LogWindowCountLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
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
                    Tooltip("Close (Esc)")
                    on(on_close_log_window)
                ]
            ]
            --
            // Scrollable log list body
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

fn on_window_absorb_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_header_press(
    mut press: On<PointerPress>,
    mut state: ResMut<LogWindowState>,
) {
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    state.dragging = true;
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
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(link) = links.get(press.event_target()) {
        project.focus_playing(&link.path, link.line);
        press.propagate(false);
    }
}

fn handle_log_window_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), With<EditableText>>,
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
                *cursor = EntityCursor::System(SystemCursorIcon::Grab);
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
            let pos = state
                .position
                .get_or_insert_with(|| Vec2::new((win_w - LOG_WINDOW_W - 12.0).max(12.0), 46.0));
            *pos += mouse_delta;
            pos.x = pos.x.clamp(8.0, (win_w - LOG_WINDOW_W - 8.0).max(8.0));
            pos.y = pos.y.clamp(42.0, (win_h - LOG_WINDOW_H - 8.0).max(42.0));
            if let Ok(mut node) = q_win.single_mut() {
                node.right = Val::Auto;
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

fn sync_log_window_ui(
    project: Res<EditorProject>,
    mut state: ResMut<LogWindowState>,
    mut q_win: Query<&mut Node, With<FloatingLogWindow>>,
    mut q_count: Query<&mut Text, With<LogWindowCountLabel>>,
    mut q_filter_icon: Query<&mut TextColor, With<LogWindowFilterIcon>>,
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

    if let Ok(mut win_node) = q_win.single_mut() {
        win_node.display = if project.log_window_open {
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

    let filtered: Vec<_> = project
        .logs
        .iter()
        .rev()
        .filter(|entry| match state.filter {
            LogFilter::All => true,
            LogFilter::IssuesOnly => matches!(entry.level, LogLevel::Warn | LogLevel::Error),
        })
        .collect();

    if let Ok(mut count_text) = q_count.single_mut() {
        count_text.0 = filtered.len().to_string();
    }

    if !project.log_window_open {
        return;
    }

    let Ok(body_entity) = q_body.single() else {
        return;
    };
    commands.entity(body_entity).despawn_children();

    if filtered.is_empty() {
        let msg = match state.filter {
            LogFilter::All => "No log entries yet.",
            LogFilter::IssuesOnly => "No warnings or errors recorded.",
        };
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(16)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                }
                Children [
                    Text({msg.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(body_entity).add_child(empty);
        return;
    }

    for entry in filtered {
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
