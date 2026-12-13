//! Native multi-window management built on Bevy 0.20's multi-`Window` + `UiTargetCamera` pipeline.
//!
//! Supports:
//! - Popping out docked workbench panels (`GameViewport`, `NodeGraph`, `Characters`, `UiEditor`,
//!   `EditorLog`) into independent native OS windows for dual/multi-monitor workflows.
//! - Opening the themed in-app `FilePicker` in its own dedicated native OS window in desktop mode
//!   (while seamlessly falling back to an in-window modal overlay in `--headless` mode).
//! - Clean re-docking back into the primary workbench whenever a secondary OS window is closed,
//!   the user clicks Dock, or the app returns to the Hub Start Screen.
//! - Per-window cursor & camera resolution (`PanelWindowQuery`) so dragging, zooming, tooltips,
//!   and CJK font fallbacks work identically inside every secondary OS window.

use std::collections::HashMap;

use bevy::{
    camera::{RenderTarget, visibility::RenderLayers},
    ecs::system::SystemParam,
    feathers::{
        constants::fonts,
        controls::{ButtonVariant, FeathersToolButton},
    },
    prelude::*,
    text::FontSourceTemplate,
    ui_widgets::Activate,
    window::{PrimaryWindow, RequestRedraw, WindowCloseRequested, WindowClosed, WindowRef},
};

use crate::icons::{self, Icon};
use crate::layout::{
    CenterBottomGraphSlot, CenterTopViewportSlot, EDITOR_RENDER_LAYER, EditorLayoutState,
    EditorRootNode, Tooltip, WorkbenchCharactersBody, WorkbenchRootNode, WorkbenchUiBody,
    WorkbenchWorkspaceTab,
};
use crate::model::EditorProject;
use crate::theme::colors;
use crate::ui::{
    character_preview::CharactersWorkspaceRoot,
    file_dialog::{FileDialogBackdrop, FileDialogFrame, FileDialogHeader, FileDialogState},
    log_window::FloatingLogWindow,
    node_graph::NodeGraphPanelRoot,
    start_screen::AppViewMode,
    ui_editor::UiEditorWorkspaceRoot,
    viewport::GameViewportPanelRoot,
    window_chrome::{
        MACOS_TRAFFIC_LIGHT_PADDING, WindowChromeTarget, WindowDragRegion,
        configure_editor_window, on_titlebar_drag_press, window_controls_scene_for,
    },
};

/// Editor panels & dialogs that can run in their own independent native OS window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DetachablePanel {
    #[default]
    GameViewport,
    NodeGraph,
    Characters,
    UiEditor,
    EditorLog,
    FilePicker,
}

impl DetachablePanel {
    pub fn default_window_title(self) -> &'static str {
        match self {
            Self::GameViewport => "Game Preview",
            Self::NodeGraph => "Story Flow Graph",
            Self::Characters => "Characters",
            Self::UiEditor => "UI Editor",
            Self::EditorLog => "Editor Log",
            Self::FilePicker => "Select File",
        }
    }

    pub fn chrome_icon_and_color(self) -> (Icon, Color) {
        match self {
            Self::GameViewport => (Icon::MonitorPlay, colors::PLAY_GREEN),
            Self::NodeGraph => (Icon::Workflow, colors::GRAPH_NODE_SELECTED_BORDER),
            Self::Characters => (Icon::Sparkles, colors::CALL_CYAN),
            Self::UiEditor => (Icon::LayoutGrid, colors::GRAPH_NODE_SELECTED_BORDER),
            Self::EditorLog => (Icon::ScrollText, colors::GRAPH_NODE_SELECTED_BORDER),
            Self::FilePicker => (Icon::FolderOpen, colors::GRAPH_NODE_SELECTED_BORDER),
        }
    }

    pub fn default_window_size(self) -> (u32, u32) {
        match self {
            Self::GameViewport => (1280, 760),
            Self::NodeGraph => (1280, 800),
            Self::Characters => (1360, 840),
            Self::UiEditor => (1360, 840),
            Self::EditorLog => (640, 420),
            Self::FilePicker => (880, 580),
        }
    }

    pub fn is_workbench_only(self) -> bool {
        !matches!(self, Self::FilePicker)
    }
}

/// Active native OS window, UI camera, and frameless chrome shell backing a detached panel.
#[derive(Clone, Copy, Debug)]
pub struct DetachedWindowInfo {
    pub window: Entity,
    pub camera: Entity,
    pub shell_root: Entity,
    pub panel_root: Entity,
}

#[derive(Component, Clone, Copy, Debug, Default)]
struct SecondaryWindowTitleLabel(DetachablePanel);

/// Request to toggle (pop out or dock back) a panel's independent native OS window.
#[derive(Message, Clone, Copy, Debug)]
pub struct ToggleDetachPanelRequest(pub DetachablePanel);

/// Request to explicitly dock a panel back into the primary window.
#[derive(Message, Clone, Copy, Debug)]
pub struct DockPanelRequest(pub DetachablePanel);

/// Marker attached to pop-out / dock toggle buttons inside panel headers.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct DetachPanelButton(pub DetachablePanel);

/// Marker attached to the Lucide icon glyph inside a `DetachPanelButton`.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct DetachPanelIcon(pub DetachablePanel);

/// Placeholder shown inside `WorkbenchCharactersBody` / `WorkbenchUiBody` while that
/// workspace is popped out into a separate OS window.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct DetachedTabPlaceholder(pub DetachablePanel);

/// Tracks all currently detached native OS windows and their dedicated UI cameras.
#[derive(Resource, Default)]
pub struct MultiWindowManager {
    pub detached: HashMap<DetachablePanel, DetachedWindowInfo>,
}

impl MultiWindowManager {
    pub fn is_detached(&self, panel: DetachablePanel) -> bool {
        self.detached.contains_key(&panel)
    }

    pub fn window_entity(&self, panel: DetachablePanel) -> Option<Entity> {
        self.detached.get(&panel).map(|info| info.window)
    }

    pub fn camera_entity(&self, panel: DetachablePanel) -> Option<Entity> {
        self.detached.get(&panel).map(|info| info.camera)
    }

    pub fn panel_for_window(&self, window: Entity) -> Option<DetachablePanel> {
        self.detached
            .iter()
            .find_map(|(&panel, info)| (info.window == window).then_some(panel))
    }

    pub fn window_for_camera(&self, camera: Entity) -> Option<Entity> {
        self.detached
            .values()
            .find_map(|info| (info.camera == camera).then_some(info.window))
    }

    /// Returns `true` if `cam` is either the primary editor UI camera or any secondary OS window's
    /// editor UI camera.
    pub fn is_editor_camera(&self, cam: Option<Entity>, primary_cam: Entity) -> bool {
        let Some(cam) = cam else {
            return false;
        };
        cam == primary_cam || self.detached.values().any(|info| info.camera == cam)
    }

    /// Returns the camera of whichever editor OS window currently holds the pointer cursor
    /// (falling back to `primary_cam`).
    pub fn active_camera(
        &self,
        windows: &Query<(Entity, &Window)>,
        primary_cam: Entity,
    ) -> Entity {
        for info in self.detached.values() {
            if let Ok((_, win)) = windows.get(info.window)
                && (win.focused || win.cursor_position().is_some())
            {
                return info.camera;
            }
        }
        primary_cam
    }
}

/// Reusable `SystemParam` for querying window geometry and pointer coordinates across both the
/// primary window and any popped-out secondary OS windows.
#[derive(SystemParam)]
pub struct PanelWindowQuery<'w, 's> {
    pub windows: Query<'w, 's, (Entity, &'static Window)>,
    pub primary: Query<'w, 's, Entity, With<PrimaryWindow>>,
    pub multi: Res<'w, MultiWindowManager>,
}

impl<'w, 's> PanelWindowQuery<'w, 's> {
    pub fn primary_entity(&self) -> Option<Entity> {
        self.primary.single().ok()
    }

    pub fn window_entity_for(&self, panel: DetachablePanel) -> Option<Entity> {
        self.multi
            .window_entity(panel)
            .or_else(|| self.primary_entity())
    }

    pub fn window(&self, panel: DetachablePanel) -> Option<&Window> {
        let ent = self.window_entity_for(panel)?;
        self.windows.get(ent).ok().map(|(_, w)| w)
    }

    pub fn cursor(&self, panel: DetachablePanel) -> Option<Vec2> {
        self.window(panel).and_then(Window::cursor_position)
    }

    pub fn window_for_camera(
        &self,
        cam: Option<Entity>,
        primary_cam: Entity,
    ) -> Option<&Window> {
        let win_ent = cam
            .and_then(|c| {
                if c == primary_cam {
                    self.primary_entity()
                } else {
                    self.multi.window_for_camera(c)
                }
            })
            .or_else(|| self.primary_entity())?;
        self.windows.get(win_ent).ok().map(|(_, w)| w)
    }

    pub fn primary_window(&self) -> Option<&Window> {
        let ent = self.primary_entity()?;
        self.windows.get(ent).ok().map(|(_, w)| w)
    }
}

/// Observer helper wired to any `@FeathersToolButton` carrying `DetachPanelButton(panel)`.
pub fn on_toggle_detach_panel_clicked(
    activate: On<Activate>,
    q_btns: Query<&DetachPanelButton>,
    mut requests: MessageWriter<ToggleDetachPanelRequest>,
) {
    if let Ok(btn) = q_btns.get(activate.event_target()) {
        requests.write(ToggleDetachPanelRequest(btn.0));
    }
}

/// Observer helper wired to any `[Dock Back Here]` button carrying `DetachPanelButton(panel)`.
pub fn on_dock_panel_clicked(
    activate: On<Activate>,
    q_btns: Query<&DetachPanelButton>,
    mut requests: MessageWriter<DockPanelRequest>,
) {
    if let Ok(btn) = q_btns.get(activate.event_target()) {
        requests.write(DockPanelRequest(btn.0));
    }
}

pub struct MultiWindowPlugin;

impl Plugin for MultiWindowPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MultiWindowManager>()
            .add_message::<ToggleDetachPanelRequest>()
            .add_message::<DockPanelRequest>()
            .add_systems(
                Update,
                (
                    handle_secondary_window_close_events,
                    sync_file_picker_os_window,
                    sync_editor_log_os_window,
                    dock_workbench_panels_on_hub_return,
                    process_detach_and_dock_requests,
                    sync_detach_button_visuals,
                )
                    .chain(),
            );
    }
}

fn spawn_secondary_window_shell(
    commands: &mut Commands,
    panel: DetachablePanel,
    title: String,
    width: u32,
    height: u32,
) -> (Entity, Entity, Entity, Entity) {
    let win_entity = commands
        .spawn(configure_editor_window(title.clone(), (width, height)))
        .id();
    let cam_entity = commands
        .spawn((
            Camera2d,
            Camera {
                order: 10,
                ..default()
            },
            RenderTarget::Window(WindowRef::Entity(win_entity)),
            RenderLayers::layer(EDITOR_RENDER_LAYER),
        ))
        .id();

    let (glyph, icon_color) = panel.chrome_icon_and_color();
    let left_pad = if MACOS_TRAFFIC_LIGHT_PADDING > 0.0 {
        MACOS_TRAFFIC_LIGHT_PADDING + 8.0
    } else {
        12.0
    };
    let show_dock_btn = panel.is_workbench_only();
    let dock_display = if show_dock_btn {
        Display::Flex
    } else {
        Display::None
    };

    let shell_root = commands
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(colors::WORKSPACE_BG),
            UiTargetCamera(cam_entity),
        ))
        .id();

    let titlebar = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(38),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect {
                    left: px(left_pad),
                    right: px(8.0),
                    top: px(0.0),
                    bottom: px(0.0),
                },
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            WindowDragRegion
            WindowChromeTarget({Some(win_entity)})
            on(on_titlebar_drag_press)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                }
                Pickable::IGNORE
                Children [
                    @{icons::icon(glyph, 14.0, icon_color)}
                    --
                    Text({title})
                    SecondaryWindowTitleLabel(panel)
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(12.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
                --
                Node {
                    height: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    Node {
                        display: {dock_display},
                        align_items: AlignItems::Center,
                    }
                    Children [
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ArrowDownLeft, 13.0)} },
                            @variant: ButtonVariant::Plain,
                        }
                        DetachPanelButton(panel)
                        Tooltip("Dock Back to Main Window")
                        on(on_dock_panel_clicked)
                    ]
                    --
                    @window_controls_scene_for(Some(win_entity), show_dock_btn)
                ]
            ]
        })
        .id();

    let content_slot = commands
        .spawn(Node {
            width: percent(100),
            flex_grow: 1.0,
            flex_basis: px(0),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            overflow: Overflow::clip(),
            ..default()
        })
        .id();

    commands
        .entity(shell_root)
        .add_children(&[titlebar, content_slot]);

    (win_entity, cam_entity, shell_root, content_slot)
}

#[derive(SystemParam)]
struct PanelRootQueries<'w, 's> {
    editor_root: Query<'w, 's, Entity, With<EditorRootNode>>,
    workbench_root: Query<'w, 's, Entity, With<WorkbenchRootNode>>,
    vp_slot: Query<'w, 's, Entity, With<CenterTopViewportSlot>>,
    graph_slot: Query<'w, 's, Entity, With<CenterBottomGraphSlot>>,
    chars_slot: Query<'w, 's, Entity, With<WorkbenchCharactersBody>>,
    ui_slot: Query<'w, 's, Entity, With<WorkbenchUiBody>>,
    vp_root: Query<'w, 's, Entity, With<GameViewportPanelRoot>>,
    graph_root: Query<'w, 's, Entity, With<NodeGraphPanelRoot>>,
    chars_root: Query<'w, 's, Entity, With<CharactersWorkspaceRoot>>,
    ui_root: Query<'w, 's, Entity, With<UiEditorWorkspaceRoot>>,
    log_root: Query<'w, 's, Entity, With<FloatingLogWindow>>,
    file_backdrop: Query<'w, 's, Entity, With<FileDialogBackdrop>>,
    file_frame: Query<'w, 's, Entity, With<FileDialogFrame>>,
    file_header: Query<'w, 's, Entity, With<FileDialogHeader>>,
}

impl<'w, 's> PanelRootQueries<'w, 's> {
    fn panel_root(&self, panel: DetachablePanel) -> Option<Entity> {
        match panel {
            DetachablePanel::GameViewport => self.vp_root.single().ok(),
            DetachablePanel::NodeGraph => self.graph_root.single().ok(),
            DetachablePanel::Characters => self.chars_root.single().ok(),
            DetachablePanel::UiEditor => self.ui_root.single().ok(),
            DetachablePanel::EditorLog => self.log_root.single().ok(),
            DetachablePanel::FilePicker => self.file_backdrop.single().ok(),
        }
    }

    fn docked_parent(&self, panel: DetachablePanel) -> Option<Entity> {
        match panel {
            DetachablePanel::GameViewport => self.vp_slot.single().ok(),
            DetachablePanel::NodeGraph => self.graph_slot.single().ok(),
            DetachablePanel::Characters => self.chars_slot.single().ok(),
            DetachablePanel::UiEditor => self.ui_slot.single().ok(),
            DetachablePanel::EditorLog => self.workbench_root.single().ok(),
            DetachablePanel::FilePicker => self.editor_root.single().ok(),
        }
    }
}

fn detach_panel_now(
    panel: DetachablePanel,
    title_override: Option<String>,
    commands: &mut Commands,
    multi: &mut MultiWindowManager,
    roots: &PanelRootQueries,
    q_nodes: &mut Query<&mut Node>,
    q_bg: &mut Query<&mut BackgroundColor>,
    layout: &mut EditorLayoutState,
    workspace_tab: &mut WorkbenchWorkspaceTab,
    redraw: &mut MessageWriter<RequestRedraw>,
) {
    if multi.is_detached(panel) {
        return;
    }
    let Some(panel_root) = roots.panel_root(panel) else {
        return;
    };

    let (w, h) = panel.default_window_size();
    let title = title_override.unwrap_or_else(|| panel.default_window_title().to_string());
    let (win_entity, cam_entity, shell_root, content_slot) =
        spawn_secondary_window_shell(commands, panel, title, w, h);

    commands
        .entity(panel_root)
        .remove::<UiTargetCamera>()
        .insert(ChildOf(content_slot));

    match panel {
        DetachablePanel::GameViewport => {
            layout.viewport_maximized = false;
            if let Ok(mut n) = q_nodes.get_mut(panel_root) {
                n.border = UiRect::ZERO;
                n.border_radius = BorderRadius::ZERO;
            }
        }
        DetachablePanel::NodeGraph => {
            if let Ok(mut n) = q_nodes.get_mut(panel_root) {
                n.border = UiRect::ZERO;
                n.border_radius = BorderRadius::ZERO;
            }
        }
        DetachablePanel::Characters => {
            if *workspace_tab == WorkbenchWorkspaceTab::Characters {
                *workspace_tab = WorkbenchWorkspaceTab::Story;
            }
            if let Ok(mut n) = q_nodes.get_mut(panel_root) {
                n.padding = UiRect::all(px(6));
            }
        }
        DetachablePanel::UiEditor => {
            if *workspace_tab == WorkbenchWorkspaceTab::Ui {
                *workspace_tab = WorkbenchWorkspaceTab::Story;
            }
            if let Ok(mut n) = q_nodes.get_mut(panel_root) {
                n.padding = UiRect::all(px(6));
            }
        }
        DetachablePanel::EditorLog => {
            if let Ok(mut n) = q_nodes.get_mut(panel_root) {
                n.position_type = PositionType::Relative;
                n.left = Val::Auto;
                n.right = Val::Auto;
                n.top = Val::Auto;
                n.bottom = Val::Auto;
                n.width = percent(100);
                n.height = percent(100);
                n.display = Display::Flex;
                n.border = UiRect::ZERO;
                n.border_radius = BorderRadius::ZERO;
            }
        }
        DetachablePanel::FilePicker => {
            if let Ok(mut n) = q_nodes.get_mut(panel_root) {
                n.position_type = PositionType::Relative;
                n.left = Val::Auto;
                n.top = Val::Auto;
                n.width = percent(100);
                n.height = percent(100);
                n.padding = UiRect::ZERO;
                n.display = Display::Flex;
            }
            if let Ok(mut bg) = q_bg.get_mut(panel_root) {
                bg.0 = colors::PANEL_BG;
            }
            if let Ok(frame_ent) = roots.file_frame.single()
                && let Ok(mut fn_node) = q_nodes.get_mut(frame_ent)
            {
                fn_node.width = percent(100);
                fn_node.max_width = percent(100);
                fn_node.height = percent(100);
                fn_node.max_height = percent(100);
                fn_node.border = UiRect::ZERO;
                fn_node.border_radius = BorderRadius::ZERO;
            }
            if let Ok(hdr_ent) = roots.file_header.single()
                && let Ok(mut hdr_node) = q_nodes.get_mut(hdr_ent)
            {
                hdr_node.display = Display::None;
            }
        }
    }

    multi.detached.insert(
        panel,
        DetachedWindowInfo {
            window: win_entity,
            camera: cam_entity,
            shell_root,
            panel_root,
        },
    );
    redraw.write(RequestRedraw);
}

fn dock_panel_now(
    panel: DetachablePanel,
    commands: &mut Commands,
    multi: &mut MultiWindowManager,
    roots: &PanelRootQueries,
    q_nodes: &mut Query<&mut Node>,
    q_bg: &mut Query<&mut BackgroundColor>,
    q_windows: &Query<Entity, With<Window>>,
    redraw: &mut MessageWriter<RequestRedraw>,
) {
    let Some(info) = multi.detached.remove(&panel) else {
        return;
    };

    if let Some(parent) = roots.docked_parent(panel) {
        commands
            .entity(info.panel_root)
            .remove::<UiTargetCamera>()
            .insert(ChildOf(parent));
    } else {
        commands.entity(info.panel_root).remove::<ChildOf>();
    }

    match panel {
        DetachablePanel::GameViewport | DetachablePanel::NodeGraph => {
            if let Ok(mut n) = q_nodes.get_mut(info.panel_root) {
                n.border = UiRect::all(px(1));
                n.border_radius = BorderRadius::all(px(6));
            }
        }
        DetachablePanel::Characters | DetachablePanel::UiEditor => {
            if let Ok(mut n) = q_nodes.get_mut(info.panel_root) {
                n.padding = UiRect::ZERO;
            }
        }
        DetachablePanel::EditorLog => {
            if let Ok(mut n) = q_nodes.get_mut(info.panel_root) {
                n.position_type = PositionType::Absolute;
                n.left = Val::Auto;
                n.right = px(12);
                n.top = px(46);
                n.width = px(540);
                n.height = px(340);
                n.border = UiRect::all(px(1));
                n.border_radius = BorderRadius::all(px(8));
            }
        }
        DetachablePanel::FilePicker => {
            if let Ok(mut n) = q_nodes.get_mut(info.panel_root) {
                n.position_type = PositionType::Absolute;
                n.left = px(0);
                n.top = px(0);
                n.width = percent(100);
                n.height = percent(100);
                n.padding = UiRect::all(px(16));
                n.display = Display::None;
            }
            if let Ok(mut bg) = q_bg.get_mut(info.panel_root) {
                bg.0 = Color::srgba(0.02, 0.025, 0.035, 0.72);
            }
            if let Ok(frame_ent) = roots.file_frame.single()
                && let Ok(mut fn_node) = q_nodes.get_mut(frame_ent)
            {
                fn_node.width = px(840);
                fn_node.max_width = percent(94);
                fn_node.height = px(560);
                fn_node.max_height = percent(90);
                fn_node.border = UiRect::all(px(1));
                fn_node.border_radius = BorderRadius::all(px(8));
            }
            if let Ok(hdr_ent) = roots.file_header.single()
                && let Ok(mut hdr_node) = q_nodes.get_mut(hdr_ent)
            {
                hdr_node.display = Display::Flex;
            }
        }
    }

    commands.entity(info.shell_root).despawn();
    commands.entity(info.camera).despawn();
    if q_windows.contains(info.window) {
        commands.entity(info.window).despawn();
    }
    redraw.write(RequestRedraw);
}

/// Handles native OS close button clicks on any secondary window by cleanly re-docking the
/// panel back into the primary window (or cancelling File Picker / closing Editor Log).
fn handle_secondary_window_close_events(
    mut close_req: MessageReader<WindowCloseRequested>,
    mut closed: MessageReader<WindowClosed>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    mut file_dialog: ResMut<FileDialogState>,
    mut project: ResMut<EditorProject>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    q_windows: Query<Entity, With<Window>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut to_dock: Vec<DetachablePanel> = Vec::new();
    for ev in close_req.read() {
        if let Some(panel) = multi.panel_for_window(ev.window) {
            to_dock.push(panel);
        }
    }
    for ev in closed.read() {
        if let Some(panel) = multi.panel_for_window(ev.window)
            && !to_dock.contains(&panel)
        {
            to_dock.push(panel);
        }
    }
    // Belt-and-suspenders: if any tracked secondary window vanished unexpectedly, re-dock it.
    for (&panel, info) in &multi.detached {
        if !q_windows.contains(info.window) && !to_dock.contains(&panel) {
            to_dock.push(panel);
        }
    }

    for panel in to_dock {
        match panel {
            DetachablePanel::FilePicker => {
                file_dialog.open = false;
                file_dialog.purpose = None;
            }
            DetachablePanel::EditorLog => {
                project.set_log_window_open(false);
            }
            _ => {}
        }
        dock_panel_now(
            panel,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &q_windows,
            &mut redraw,
        );
    }
}

/// Automatically opens the in-app File Picker in its own dedicated native OS window in desktop
/// windowed mode, and closes/re-docks it when the dialog finishes or is cancelled.
fn sync_file_picker_os_window(
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    file_dialog: Res<FileDialogState>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    q_win_entities: Query<Entity, With<Window>>,
    mut q_win_titles: Query<&mut Window>,
    mut q_bar_titles: Query<(&SecondaryWindowTitleLabel, &mut Text)>,
    mut layout: ResMut<EditorLayoutState>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if headless.is_some() {
        // Headless render-to-texture mode has no OS windows; keep FileDialog as an in-canvas modal.
        return;
    }

    let is_detached = multi.is_detached(DetachablePanel::FilePicker);
    if file_dialog.open && !is_detached {
        detach_panel_now(
            DetachablePanel::FilePicker,
            Some(file_dialog.title.clone()),
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &mut layout,
            &mut workspace_tab,
            &mut redraw,
        );
    } else if file_dialog.open && is_detached {
        if let Some(win_ent) = multi.window_entity(DetachablePanel::FilePicker)
            && let Ok(mut win) = q_win_titles.get_mut(win_ent)
            && win.title != file_dialog.title
        {
            win.title = file_dialog.title.clone();
        }
        for (lbl, mut text) in &mut q_bar_titles {
            if lbl.0 == DetachablePanel::FilePicker && text.0 != file_dialog.title {
                text.0 = file_dialog.title.clone();
            }
        }
    } else if !file_dialog.open && is_detached {
        dock_panel_now(
            DetachablePanel::FilePicker,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &q_win_entities,
            &mut redraw,
        );
    }
}

/// Keeps a popped-out Editor Log OS window in sync with `project.log_window_open`.
fn sync_editor_log_os_window(
    project: Res<EditorProject>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    q_windows: Query<Entity, With<Window>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !project.log_window_open && multi.is_detached(DetachablePanel::EditorLog) {
        dock_panel_now(
            DetachablePanel::EditorLog,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &q_windows,
            &mut redraw,
        );
    }
}

/// Automatically re-docks workbench-only panels when returning to the Hub Start Screen.
fn dock_workbench_panels_on_hub_return(
    view_mode: Res<AppViewMode>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    q_windows: Query<Entity, With<Window>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *view_mode != AppViewMode::Hub {
        return;
    }
    let panels: Vec<DetachablePanel> = multi
        .detached
        .keys()
        .copied()
        .filter(|p| p.is_workbench_only())
        .collect();
    for panel in panels {
        dock_panel_now(
            panel,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &q_windows,
            &mut redraw,
        );
    }
}

fn process_detach_and_dock_requests(
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    mut toggle_rx: MessageReader<ToggleDetachPanelRequest>,
    mut dock_rx: MessageReader<DockPanelRequest>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    mut project: ResMut<EditorProject>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    q_windows: Query<Entity, With<Window>>,
    mut layout: ResMut<EditorLayoutState>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    for req in dock_rx.read() {
        dock_panel_now(
            req.0,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &q_windows,
            &mut redraw,
        );
    }

    for req in toggle_rx.read() {
        let panel = req.0;
        if multi.is_detached(panel) {
            dock_panel_now(
                panel,
                &mut commands,
                &mut multi,
                &roots,
                &mut q_nodes,
                &mut q_bg,
                &q_windows,
                &mut redraw,
            );
        } else if headless.is_some() {
            project.log_info(
                "Pop-out native OS windows are unavailable in --headless render-to-texture mode.",
            );
        } else {
            detach_panel_now(
                panel,
                None,
                &mut commands,
                &mut multi,
                &roots,
                &mut q_nodes,
                &mut q_bg,
                &mut layout,
                &mut workspace_tab,
                &mut redraw,
            );
        }
    }
}

/// Updates pop-out / dock button icons, tooltips, and detached-tab placeholders.
fn sync_detach_button_visuals(
    multi: Res<MultiWindowManager>,
    mut q_icons: Query<(&DetachPanelIcon, &mut Text)>,
    mut q_tips: Query<(&DetachPanelButton, &mut Tooltip)>,
    mut q_placeholders: Query<(&DetachedTabPlaceholder, &mut Node)>,
) {
    if !multi.is_changed() {
        return;
    }
    for (icon_marker, mut text) in &mut q_icons {
        let glyph = if multi.is_detached(icon_marker.0) {
            Icon::ArrowDownLeft
        } else {
            Icon::ExternalLink
        };
        let s = String::from(glyph.unicode());
        if text.0 != s {
            text.0 = s;
        }
    }
    for (btn, mut tip) in &mut q_tips {
        tip.0 = if multi.is_detached(btn.0) {
            "Dock Back to Main Window"
        } else {
            "Pop Out to Separate OS Window"
        };
    }
    for (placeholder, mut node) in &mut q_placeholders {
        let target = if multi.is_detached(placeholder.0) {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != target {
            node.display = target;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_window_manager_tracks_cameras_windows_and_panel_lookup() {
        let mut mgr = MultiWindowManager::default();
        let primary_cam = Entity::from_bits(10);
        let win_a = Entity::from_bits(20);
        let cam_a = Entity::from_bits(21);
        let shell_a = Entity::from_bits(23);
        let root_a = Entity::from_bits(22);

        assert!(!mgr.is_detached(DetachablePanel::GameViewport));
        assert!(mgr.is_editor_camera(Some(primary_cam), primary_cam));
        assert!(!mgr.is_editor_camera(Some(cam_a), primary_cam));

        mgr.detached.insert(
            DetachablePanel::GameViewport,
            DetachedWindowInfo {
                window: win_a,
                camera: cam_a,
                shell_root: shell_a,
                panel_root: root_a,
            },
        );
        assert!(mgr.is_detached(DetachablePanel::GameViewport));
        assert_eq!(mgr.panel_for_window(win_a), Some(DetachablePanel::GameViewport));
        assert_eq!(mgr.window_for_camera(cam_a), Some(win_a));
        assert!(mgr.is_editor_camera(Some(cam_a), primary_cam));
        assert!(DetachablePanel::GameViewport.is_workbench_only());
        assert!(!DetachablePanel::FilePicker.is_workbench_only());
    }
}
