#![cfg_attr(target_arch = "wasm32", allow(dead_code))]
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

#[cfg(not(target_arch = "wasm32"))]
use bevy::ui::UiSystems;
use bevy::{
    camera::{RenderTarget, visibility::RenderLayers},
    ecs::system::SystemParam,
    feathers::constants::fonts,
    picking::cursor::EntityCursor,
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextLayoutInfo},
    ui_widgets::Activate,
    window::{
        PrimaryWindow, RequestRedraw, SystemCursorIcon, WindowCloseRequested, WindowClosed,
        WindowCreated, WindowRef, WindowScaleFactorChanged,
    },
};
use hiraku_petals::{PetalsButtonVariant, PetalsToolButton};

use crate::i18n::tr;
use crate::icons::{self, Icon};
use crate::layout::{
    CenterBottomGraphSlot, CenterTopViewportSlot, EDITOR_RENDER_LAYER, EditorLayoutState,
    EditorRootNode, Tooltip, WorkbenchCharactersBody, WorkbenchRootNode, WorkbenchUiBody,
    WorkbenchWorkspaceTab,
};
use crate::model::EditorProject;
use crate::theme::{EditorPalette, ThemeManager, colors};
use crate::ui::{
    about_window::{AboutBackdrop, AboutFrame, AboutHeader, AboutWindowState},
    character_preview::CharactersWorkspaceRoot,
    file_dialog::{FileDialogBackdrop, FileDialogFrame, FileDialogHeader, FileDialogState},
    log_window::{FloatingLogWindow, LogWindowCloseButton, LogWindowHeader},
    node_graph::{NodeGraphHeader, NodeGraphPanelRoot},
    project_settings_panel::{
        ProjectSettingsBackdrop, ProjectSettingsFrame, ProjectSettingsHeader,
        ProjectSettingsPanelState,
    },
    start_screen::AppViewMode,
    ui_editor::UiEditorWorkspaceRoot,
    viewport::{GameViewportHeader, GameViewportPanelRoot, ViewportExpandButton},
    window_chrome::{
        MACOS_TRAFFIC_LIGHT_PADDING, WindowChromeTarget, WindowDragRegion,
        configure_secondary_editor_window, on_titlebar_drag_press, window_controls_scene_for,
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
    Preferences,
    About,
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
            Self::Preferences => "Preferences",
            Self::About => "About Hiraku Editor",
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
            Self::Preferences => (Icon::SlidersHorizontal, colors::GRAPH_NODE_SELECTED_BORDER),
            Self::About => (Icon::Info, colors::GRAPH_NODE_SELECTED_BORDER),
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
            Self::Preferences => (920, 660),
            Self::About => (660, 520),
        }
    }

    pub fn is_workbench_only(self) -> bool {
        !matches!(self, Self::FilePicker | Self::Preferences | Self::About)
    }

    /// Panels that already own a full-width top header bar transfer that header directly into
    /// the secondary OS window's chrome titlebar so only a single unified bar is shown.
    pub fn has_transferable_header(self) -> bool {
        matches!(self, Self::GameViewport | Self::NodeGraph | Self::EditorLog)
    }
}

/// Active native OS window, UI camera, and frameless chrome shell backing a detached panel.
#[derive(Clone, Copy, Debug)]
pub struct DetachedWindowInfo {
    pub window: Entity,
    pub camera: Entity,
    pub shell_root: Entity,
    pub panel_root: Entity,
    pub transferred_header: Option<Entity>,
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

/// Observer helper wired to any `@PetalsToolButton` carrying `DetachPanelButton(panel)`.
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

/// System set executed during `Update` by detachable dialog plugins (`ProjectSettingsPanelPlugin`,
/// `AboutWindowPlugin`, `FileDialogPlugin`) so `MultiWindowPlugin` spawns secondary OS windows
/// and detaches newly opened dialogs on the exact same frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct DialogOpenUpdateSet;

/// Computes `Node::display` for a detachable dialog backdrop (`Preferences`, `About`,
/// `FilePicker`).
///
/// On desktop (`not(wasm32)`) when `MultiWindowManager` is present and `--headless` is inactive,
/// keeps the backdrop `Display::None` whenever `!multi.is_detached(panel)` so it never flashes
/// inside the primary window before `detach_panel_now` moves it to the secondary OS window.
pub fn dialog_backdrop_display(
    open: bool,
    panel: DetachablePanel,
    multi: Option<&MultiWindowManager>,
    headless: bool,
) -> Display {
    if !open {
        return Display::None;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !headless
        && let Some(multi) = multi
        && !multi.is_detached(panel)
    {
        return Display::None;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (panel, multi, headless);
    Display::Flex
}

pub struct MultiWindowPlugin;

impl Plugin for MultiWindowPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MultiWindowManager>()
            .add_message::<ToggleDetachPanelRequest>()
            .add_message::<DockPanelRequest>();
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(
            Update,
            (
                handle_secondary_window_close_events,
                sync_file_picker_os_window,
                sync_preferences_and_about_os_windows,
                sync_editor_log_os_window,
                dock_workbench_panels_on_hub_return,
                process_detach_and_dock_requests,
                sync_detach_button_visuals,
                sync_secondary_window_camera_dpi,
            )
                .chain()
                .after(DialogOpenUpdateSet),
        )
        .add_systems(
            PostUpdate,
            sync_secondary_window_text_scale.after(UiSystems::PostLayout),
        );
    }
}

fn active_palette(theme: Option<&ThemeManager>) -> EditorPalette {
    theme
        .map(|t| t.active.clone())
        .unwrap_or_else(EditorPalette::dark)
}

fn spawn_secondary_window_shell(
    commands: &mut Commands,
    panel: DetachablePanel,
    title: String,
    width: u32,
    height: u32,
    palette: &EditorPalette,
) -> (Entity, Entity, Entity, Entity, Option<Entity>) {
    let win_entity = commands
        .spawn(configure_secondary_editor_window(title.clone(), (width, height)))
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

    let left_pad = if MACOS_TRAFFIC_LIGHT_PADDING > 0.0 {
        MACOS_TRAFFIC_LIGHT_PADDING + 8.0
    } else if panel.has_transferable_header() {
        6.0
    } else {
        12.0
    };

    let workspace_bg = palette.workspace_bg;
    let toolbar_bg = palette.toolbar_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;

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
            BackgroundColor(workspace_bg),
            UiTargetCamera(cam_entity),
        ))
        .id();

    let (titlebar, header_slot) = if panel.has_transferable_header() {
        let header_slot = commands
            .spawn((
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    ..default()
                },
                WindowDragRegion,
            ))
            .id();

        let controls = commands
            .spawn_scene(window_controls_scene_for(Some(win_entity), true))
            .id();

        let titlebar = commands
            .spawn((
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
                    ..default()
                },
                BackgroundColor(toolbar_bg),
                BorderColor::all(panel_border),
                WindowDragRegion,
                WindowChromeTarget(Some(win_entity)),
            ))
            .observe(on_titlebar_drag_press)
            .add_children(&[header_slot, controls])
            .id();

        (titlebar, Some(header_slot))
    } else {
        let (glyph, icon_color) = panel.chrome_icon_and_color();
        let show_dock_btn = panel.is_workbench_only();
        let dock_display = if show_dock_btn {
            Display::Flex
        } else {
            Display::None
        };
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
                BackgroundColor({toolbar_bg})
                BorderColor::all(panel_border)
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
                            font_size: FontSize::Px(13.0),
                        }
                        TextColor({text_primary})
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
                    Pickable::IGNORE
                    Children [
                        Node {
                            display: {dock_display},
                            align_items: AlignItems::Center,
                        }
                        Children [
                            @PetalsToolButton {
                                @caption: bsn! { @{icons::button_icon(Icon::ArrowDownLeft, 13.0)} },
                                @variant: PetalsButtonVariant::Plain,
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
        (titlebar, None)
    };

    let content_slot = commands
        .spawn(Node {
            width: percent(100),
            flex_grow: 1.0,
            flex_basis: px(0),
            min_width: px(0),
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

    (win_entity, cam_entity, shell_root, content_slot, header_slot)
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
    vp_header: Query<'w, 's, Entity, With<GameViewportHeader>>,
    vp_expand_btn: Query<'w, 's, Entity, With<ViewportExpandButton>>,
    graph_root: Query<'w, 's, Entity, With<NodeGraphPanelRoot>>,
    graph_header: Query<'w, 's, Entity, With<NodeGraphHeader>>,
    chars_root: Query<'w, 's, Entity, With<CharactersWorkspaceRoot>>,
    ui_root: Query<'w, 's, Entity, With<UiEditorWorkspaceRoot>>,
    log_root: Query<'w, 's, Entity, With<FloatingLogWindow>>,
    log_header: Query<'w, 's, Entity, With<LogWindowHeader>>,
    log_close_btn: Query<'w, 's, Entity, With<LogWindowCloseButton>>,
    file_backdrop: Query<'w, 's, Entity, With<FileDialogBackdrop>>,
    file_frame: Query<'w, 's, Entity, With<FileDialogFrame>>,
    file_header: Query<'w, 's, Entity, With<FileDialogHeader>>,
    pref_backdrop: Query<'w, 's, Entity, With<ProjectSettingsBackdrop>>,
    pref_frame: Query<'w, 's, Entity, With<ProjectSettingsFrame>>,
    pref_header: Query<'w, 's, Entity, With<ProjectSettingsHeader>>,
    about_backdrop: Query<'w, 's, Entity, With<AboutBackdrop>>,
    about_frame: Query<'w, 's, Entity, With<AboutFrame>>,
    about_header: Query<'w, 's, Entity, With<AboutHeader>>,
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
            DetachablePanel::Preferences => self.pref_backdrop.single().ok(),
            DetachablePanel::About => self.about_backdrop.single().ok(),
        }
    }

    fn panel_header(&self, panel: DetachablePanel) -> Option<Entity> {
        match panel {
            DetachablePanel::GameViewport => self.vp_header.single().ok(),
            DetachablePanel::NodeGraph => self.graph_header.single().ok(),
            DetachablePanel::EditorLog => self.log_header.single().ok(),
            _ => None,
        }
    }

    fn docked_parent(&self, panel: DetachablePanel) -> Option<Entity> {
        match panel {
            DetachablePanel::GameViewport => self.vp_slot.single().ok(),
            DetachablePanel::NodeGraph => self.graph_slot.single().ok(),
            DetachablePanel::Characters => self.chars_slot.single().ok(),
            DetachablePanel::UiEditor => self.ui_slot.single().ok(),
            DetachablePanel::EditorLog => self.workbench_root.single().ok(),
            DetachablePanel::FilePicker
            | DetachablePanel::Preferences
            | DetachablePanel::About => self.editor_root.single().ok(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn detach_panel_now(
    panel: DetachablePanel,
    title_override: Option<String>,
    palette: &EditorPalette,
    commands: &mut Commands,
    multi: &mut MultiWindowManager,
    roots: &PanelRootQueries,
    q_nodes: &mut Query<&mut Node>,
    q_bg: &mut Query<&mut BackgroundColor>,
    q_cursors: &mut Query<&mut EntityCursor>,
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
    let (win_entity, cam_entity, shell_root, content_slot, header_slot) =
        spawn_secondary_window_shell(commands, panel, title, w, h, palette);

    commands
        .entity(panel_root)
        .remove::<UiTargetCamera>()
        .insert(ChildOf(content_slot));

    let transferred_header = if let (Some(slot), Some(header_ent)) =
        (header_slot, roots.panel_header(panel))
    {
        commands
            .entity(header_ent)
            .remove::<UiTargetCamera>()
            .insert((ChildOf(slot), WindowDragRegion));
        if let Ok(mut hn) = q_nodes.get_mut(header_ent) {
            hn.height = percent(100);
            hn.padding = UiRect::horizontal(px(4));
            hn.border = UiRect::ZERO;
            hn.border_radius = BorderRadius::ZERO;
        }
        if let Ok(mut bg) = q_bg.get_mut(header_ent) {
            bg.0 = Color::NONE;
        }
        Some(header_ent)
    } else {
        None
    };

    match panel {
        DetachablePanel::GameViewport => {
            layout.viewport_maximized = false;
            if let Ok(mut n) = q_nodes.get_mut(panel_root) {
                n.border = UiRect::ZERO;
                n.border_radius = BorderRadius::ZERO;
            }
            if let Ok(exp_btn) = roots.vp_expand_btn.single()
                && let Ok(mut en) = q_nodes.get_mut(exp_btn)
            {
                en.display = Display::None;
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
            if let Ok(close_btn) = roots.log_close_btn.single()
                && let Ok(mut cn) = q_nodes.get_mut(close_btn)
            {
                cn.display = Display::None;
            }
            if let Some(header_ent) = transferred_header
                && let Ok(mut cursor) = q_cursors.get_mut(header_ent)
            {
                *cursor = EntityCursor::System(SystemCursorIcon::Default);
            }
        }
        DetachablePanel::FilePicker | DetachablePanel::Preferences | DetachablePanel::About => {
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
                bg.0 = palette.panel_bg;
            }
            let (frame_ent, hdr_ent) = match panel {
                DetachablePanel::FilePicker => {
                    (roots.file_frame.single().ok(), roots.file_header.single().ok())
                }
                DetachablePanel::Preferences => {
                    (roots.pref_frame.single().ok(), roots.pref_header.single().ok())
                }
                DetachablePanel::About => {
                    (roots.about_frame.single().ok(), roots.about_header.single().ok())
                }
                _ => (None, None),
            };
            if let Some(frame_ent) = frame_ent
                && let Ok(mut fn_node) = q_nodes.get_mut(frame_ent)
            {
                fn_node.width = percent(100);
                fn_node.max_width = percent(100);
                fn_node.height = percent(100);
                fn_node.max_height = percent(100);
                fn_node.border = UiRect::ZERO;
                fn_node.border_radius = BorderRadius::ZERO;
            }
            if let Some(hdr_ent) = hdr_ent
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
            transferred_header,
        },
    );
    redraw.write(RequestRedraw);
}

#[allow(clippy::too_many_arguments)]
fn dock_panel_now(
    panel: DetachablePanel,
    palette: &EditorPalette,
    commands: &mut Commands,
    multi: &mut MultiWindowManager,
    roots: &PanelRootQueries,
    q_nodes: &mut Query<&mut Node>,
    q_bg: &mut Query<&mut BackgroundColor>,
    q_cursors: &mut Query<&mut EntityCursor>,
    q_windows: &Query<Entity, With<Window>>,
    redraw: &mut MessageWriter<RequestRedraw>,
) {
    let Some(info) = multi.detached.remove(&panel) else {
        return;
    };

    // Move any transferred header back to index 0 of `panel_root` BEFORE despawning `shell_root`!
    if let Some(header_ent) = info.transferred_header {
        commands
            .entity(header_ent)
            .remove::<(UiTargetCamera, WindowDragRegion)>();
        commands
            .entity(info.panel_root)
            .insert_children(0, &[header_ent]);
        if let Ok(mut hn) = q_nodes.get_mut(header_ent) {
            hn.height = if panel == DetachablePanel::EditorLog {
                px(34)
            } else {
                px(30)
            };
            hn.padding = UiRect::horizontal(px(10));
            hn.border = UiRect::bottom(px(1));
            hn.border_radius = if panel == DetachablePanel::EditorLog {
                BorderRadius::top(px(7))
            } else {
                BorderRadius::ZERO
            };
        }
        if let Ok(mut bg) = q_bg.get_mut(header_ent) {
            bg.0 = palette.panel_header_bg;
        }
        if panel == DetachablePanel::EditorLog
            && let Ok(mut cursor) = q_cursors.get_mut(header_ent)
        {
            *cursor = EntityCursor::System(SystemCursorIcon::Grab);
        }
    }

    if let Some(parent) = roots.docked_parent(panel) {
        commands
            .entity(info.panel_root)
            .remove::<UiTargetCamera>()
            .insert(ChildOf(parent));
    } else {
        commands.entity(info.panel_root).remove::<ChildOf>();
    }

    match panel {
        DetachablePanel::GameViewport => {
            if let Ok(mut n) = q_nodes.get_mut(info.panel_root) {
                n.border = UiRect::all(px(1));
                n.border_radius = BorderRadius::all(px(6));
            }
            if let Ok(exp_btn) = roots.vp_expand_btn.single()
                && let Ok(mut en) = q_nodes.get_mut(exp_btn)
            {
                en.display = Display::Flex;
            }
        }
        DetachablePanel::NodeGraph => {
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
                n.top = Val::Auto;
                n.right = px(10);
                n.bottom = px(crate::ui::log_window::STATUS_BAR_HEIGHT + 4.0);
                n.width = px(560);
                n.height = px(340);
                n.border = UiRect::all(px(1));
                n.border_radius = BorderRadius::all(px(8));
            }
            if let Ok(close_btn) = roots.log_close_btn.single()
                && let Ok(mut cn) = q_nodes.get_mut(close_btn)
            {
                cn.display = Display::Flex;
            }
        }
        DetachablePanel::FilePicker | DetachablePanel::Preferences | DetachablePanel::About => {
            let (pad, w, h, frame_ent, hdr_ent) = match panel {
                DetachablePanel::FilePicker => (
                    16.0,
                    840.0,
                    560.0,
                    roots.file_frame.single().ok(),
                    roots.file_header.single().ok(),
                ),
                DetachablePanel::Preferences => (
                    18.0,
                    880.0,
                    620.0,
                    roots.pref_frame.single().ok(),
                    roots.pref_header.single().ok(),
                ),
                DetachablePanel::About => (
                    18.0,
                    640.0,
                    500.0,
                    roots.about_frame.single().ok(),
                    roots.about_header.single().ok(),
                ),
                _ => (16.0, 800.0, 560.0, None, None),
            };
            if let Ok(mut n) = q_nodes.get_mut(info.panel_root) {
                n.position_type = PositionType::Absolute;
                n.left = px(0);
                n.top = px(0);
                n.width = percent(100);
                n.height = percent(100);
                n.padding = UiRect::all(px(pad));
                n.display = Display::None;
            }
            if let Ok(mut bg) = q_bg.get_mut(info.panel_root) {
                bg.0 = Color::srgba(0.02, 0.025, 0.035, 0.72);
            }
            if let Some(frame_ent) = frame_ent
                && let Ok(mut fn_node) = q_nodes.get_mut(frame_ent)
            {
                fn_node.width = px(w);
                fn_node.max_width = percent(94);
                fn_node.height = px(h);
                fn_node.max_height = percent(90);
                fn_node.border = UiRect::all(px(1));
                fn_node.border_radius = BorderRadius::all(px(8));
            }
            if let Some(hdr_ent) = hdr_ent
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
#[allow(clippy::too_many_arguments)]
fn handle_secondary_window_close_events(
    mut close_req: MessageReader<WindowCloseRequested>,
    mut closed: MessageReader<WindowClosed>,
    theme: Option<Res<ThemeManager>>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    mut file_dialog: ResMut<FileDialogState>,
    mut pref_state: ResMut<ProjectSettingsPanelState>,
    mut about_state: ResMut<AboutWindowState>,
    mut project: ResMut<EditorProject>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    mut q_cursors: Query<&mut EntityCursor>,
    q_windows: Query<Entity, With<Window>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let palette = active_palette(theme.as_deref());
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
            DetachablePanel::Preferences => {
                pref_state.open = false;
                pref_state.dirty = true;
                project.show_project_settings = false;
            }
            DetachablePanel::About => {
                about_state.open = false;
                about_state.dirty = true;
            }
            DetachablePanel::EditorLog => {
                project.set_log_window_open(false);
            }
            _ => {}
        }
        dock_panel_now(
            panel,
            &palette,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &mut q_cursors,
            &q_windows,
            &mut redraw,
        );
    }
}

/// Automatically opens the in-app File Picker in its own dedicated native OS window in desktop
/// windowed mode, and closes/re-docks it when the dialog finishes or is cancelled.
#[allow(clippy::too_many_arguments)]
fn sync_file_picker_os_window(
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    theme: Option<Res<ThemeManager>>,
    file_dialog: Res<FileDialogState>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    mut q_cursors: Query<&mut EntityCursor>,
    q_win_entities: Query<Entity, With<Window>>,
    mut q_win_titles: Query<&mut Window, Without<PrimaryWindow>>,
    mut q_bar_titles: Query<(&SecondaryWindowTitleLabel, &mut Text)>,
    mut layout: ResMut<EditorLayoutState>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if headless.is_some() {
        // Headless render-to-texture mode has no OS windows; keep FileDialog as an in-canvas modal.
        return;
    }

    let palette = active_palette(theme.as_deref());
    let is_detached = multi.is_detached(DetachablePanel::FilePicker);
    if file_dialog.open && !is_detached {
        detach_panel_now(
            DetachablePanel::FilePicker,
            Some(file_dialog.title.clone()),
            &palette,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &mut q_cursors,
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
            &palette,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &mut q_cursors,
            &q_win_entities,
            &mut redraw,
        );
    }
}

/// Automatically opens `Preferences` and `About` in dedicated native secondary OS windows
/// on desktop (keeping them as centered in-window modals in `--headless` / `wasm32`).
#[allow(clippy::too_many_arguments)]
fn sync_preferences_and_about_os_windows(
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    theme: Option<Res<ThemeManager>>,
    pref_state: Res<ProjectSettingsPanelState>,
    about_state: Res<AboutWindowState>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    mut q_cursors: Query<&mut EntityCursor>,
    q_win_entities: Query<Entity, With<Window>>,
    mut q_win_titles: Query<&mut Window, Without<PrimaryWindow>>,
    mut q_bar_titles: Query<(&SecondaryWindowTitleLabel, &mut Text)>,
    mut layout: ResMut<EditorLayoutState>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if headless.is_some() {
        return;
    }

    let palette = active_palette(theme.as_deref());
    for (panel, is_open, title) in [
        (
            DetachablePanel::Preferences,
            pref_state.open,
            tr("preferences.title"),
        ),
        (DetachablePanel::About, about_state.open, tr("about.title")),
    ] {
        let is_detached = multi.is_detached(panel);
        if is_open && !is_detached {
            detach_panel_now(
                panel,
                Some(title),
                &palette,
                &mut commands,
                &mut multi,
                &roots,
                &mut q_nodes,
                &mut q_bg,
                &mut q_cursors,
                &mut layout,
                &mut workspace_tab,
                &mut redraw,
            );
        } else if is_open && is_detached {
            if let Some(win_ent) = multi.window_entity(panel)
                && let Ok(mut win) = q_win_titles.get_mut(win_ent)
                && win.title != title
            {
                win.title = title.clone();
            }
            for (lbl, mut text) in &mut q_bar_titles {
                if lbl.0 == panel && text.0 != title {
                    text.0 = title.clone();
                }
            }
        } else if !is_open && is_detached {
            dock_panel_now(
                panel,
                &palette,
                &mut commands,
                &mut multi,
                &roots,
                &mut q_nodes,
                &mut q_bg,
                &mut q_cursors,
                &q_win_entities,
                &mut redraw,
            );
        }
    }
}

/// Keeps a popped-out Editor Log OS window in sync with `project.log_window_open`.
#[allow(clippy::too_many_arguments)]
fn sync_editor_log_os_window(
    theme: Option<Res<ThemeManager>>,
    project: Res<EditorProject>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    mut q_cursors: Query<&mut EntityCursor>,
    q_windows: Query<Entity, With<Window>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !project.log_window_open && multi.is_detached(DetachablePanel::EditorLog) {
        let palette = active_palette(theme.as_deref());
        dock_panel_now(
            DetachablePanel::EditorLog,
            &palette,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &mut q_cursors,
            &q_windows,
            &mut redraw,
        );
    }
}

/// Automatically re-docks workbench-only panels when returning to the Hub Start Screen.
#[allow(clippy::too_many_arguments)]
fn dock_workbench_panels_on_hub_return(
    theme: Option<Res<ThemeManager>>,
    view_mode: Res<AppViewMode>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    mut q_cursors: Query<&mut EntityCursor>,
    q_windows: Query<Entity, With<Window>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *view_mode != AppViewMode::Hub {
        return;
    }
    let palette = active_palette(theme.as_deref());
    let panels: Vec<DetachablePanel> = multi
        .detached
        .keys()
        .copied()
        .filter(|p| p.is_workbench_only())
        .collect();
    for panel in panels {
        dock_panel_now(
            panel,
            &palette,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &mut q_cursors,
            &q_windows,
            &mut redraw,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn process_detach_and_dock_requests(
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    theme: Option<Res<ThemeManager>>,
    mut toggle_rx: MessageReader<ToggleDetachPanelRequest>,
    mut dock_rx: MessageReader<DockPanelRequest>,
    mut commands: Commands,
    mut multi: ResMut<MultiWindowManager>,
    mut project: ResMut<EditorProject>,
    roots: PanelRootQueries,
    mut q_nodes: Query<&mut Node>,
    mut q_bg: Query<&mut BackgroundColor>,
    mut q_cursors: Query<&mut EntityCursor>,
    q_windows: Query<Entity, With<Window>>,
    mut layout: ResMut<EditorLayoutState>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let palette = active_palette(theme.as_deref());
    for req in dock_rx.read() {
        dock_panel_now(
            req.0,
            &palette,
            &mut commands,
            &mut multi,
            &roots,
            &mut q_nodes,
            &mut q_bg,
            &mut q_cursors,
            &q_windows,
            &mut redraw,
        );
    }

    for req in toggle_rx.read() {
        let panel = req.0;
        if multi.is_detached(panel) {
            dock_panel_now(
                panel,
                &palette,
                &mut commands,
                &mut multi,
                &roots,
                &mut q_nodes,
                &mut q_bg,
                &mut q_cursors,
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
                &palette,
                &mut commands,
                &mut multi,
                &roots,
                &mut q_nodes,
                &mut q_bg,
                &mut q_cursors,
                &mut layout,
                &mut workspace_tab,
                &mut redraw,
            );
        }
    }
}

/// Ensures every detached secondary OS window's UI camera tracks the OS window's true HiDPI
/// `scale_factor` and `physical_size` immediately after creation or monitor-DPI changes.
///
/// Without this guard, a newly spawned secondary OS window renders its first frame at the
/// pre-winit default `scale_factor = 1.0`, and reactive desktop redraws can leave camera
/// `target_info` stale until a manual resize/interaction occurs.
fn sync_secondary_window_camera_dpi(
    multi: Res<MultiWindowManager>,
    mut created: MessageReader<WindowCreated>,
    mut rescaled: MessageReader<WindowScaleFactorChanged>,
    q_windows: Query<&Window>,
    mut q_cams: Query<(&Camera, &mut Projection)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if multi.detached.is_empty() {
        created.clear();
        rescaled.clear();
        return;
    }

    let mut flagged_windows: Vec<Entity> = Vec::new();
    for ev in created.read() {
        if multi.panel_for_window(ev.window).is_some() {
            flagged_windows.push(ev.window);
        }
    }
    for ev in rescaled.read() {
        if multi.panel_for_window(ev.window).is_some() && !flagged_windows.contains(&ev.window) {
            flagged_windows.push(ev.window);
        }
    }

    let mut needs_redraw = false;
    for info in multi.detached.values() {
        let Ok(win) = q_windows.get(info.window) else {
            continue;
        };
        let Ok((cam, mut proj)) = q_cams.get_mut(info.camera) else {
            continue;
        };
        let win_scale = win.resolution.scale_factor();
        let win_phys = win.resolution.physical_size();
        let scale_mismatch = cam
            .target_scaling_factor()
            .is_none_or(|cam_scale| (cam_scale - win_scale).abs() > 1e-3);
        let size_mismatch = cam
            .physical_viewport_size()
            .is_none_or(|cam_phys| cam_phys != win_phys);
        if scale_mismatch || size_mismatch || flagged_windows.contains(&info.window) {
            // Marking `Projection` changed causes `bevy_render::camera::camera_system` to refresh
            // `Camera::computed.target_info` from the live `WindowResolution` on this frame.
            proj.set_changed();
            needs_redraw = true;
        }
    }
    if needs_redraw {
        redraw.write(RequestRedraw);
    }
}

/// Guards against stale `1.0x`-rasterized `Text` or `EditableText` glyphs inside a HiDPI
/// secondary OS window (e.g. `2.0x` HiDPI display) by forcing re-measurement whenever a node's
/// `TextLayoutInfo.scale_factor` lags its `ComputedUiRenderTargetInfo.scale_factor()`.
#[allow(clippy::type_complexity)]
fn sync_secondary_window_text_scale(
    multi: Res<MultiWindowManager>,
    mut q_texts: Query<
        (
            &ComputedUiTargetCamera,
            &ComputedUiRenderTargetInfo,
            &TextLayoutInfo,
            &mut TextFont,
        ),
        (With<Text>, Without<EditableText>),
    >,
    mut q_inputs: Query<
        (
            &ComputedUiTargetCamera,
            &ComputedUiRenderTargetInfo,
            &TextLayoutInfo,
            &mut EditableText,
        ),
        With<EditableText>,
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if multi.detached.is_empty() {
        return;
    }
    let is_detached_cam = |cam: Option<Entity>| {
        cam.is_some_and(|c| multi.detached.values().any(|info| info.camera == c))
    };

    let mut refreshed = false;
    for (target_cam, target_info, layout_info, mut font) in &mut q_texts {
        if !is_detached_cam(target_cam.get()) {
            continue;
        }
        let expected = target_info.scale_factor();
        if expected > 0.0
            && layout_info.scale_factor > 0.0
            && (layout_info.scale_factor - expected).abs() > 1e-3
        {
            font.set_changed();
            refreshed = true;
        }
    }
    for (target_cam, target_info, layout_info, mut editable) in &mut q_inputs {
        if !is_detached_cam(target_cam.get()) {
            continue;
        }
        let expected = target_info.scale_factor();
        if expected > 0.0
            && layout_info.scale_factor > 0.0
            && (layout_info.scale_factor - expected).abs() > 1e-3
        {
            editable.set_changed();
            refreshed = true;
        }
    }
    if refreshed {
        redraw.write(RequestRedraw);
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
                transferred_header: None,
            },
        );
        assert!(mgr.is_detached(DetachablePanel::GameViewport));
        assert_eq!(mgr.panel_for_window(win_a), Some(DetachablePanel::GameViewport));
        assert_eq!(mgr.window_for_camera(cam_a), Some(win_a));
        assert!(mgr.is_editor_camera(Some(cam_a), primary_cam));
        assert!(DetachablePanel::GameViewport.is_workbench_only());
        assert!(!DetachablePanel::FilePicker.is_workbench_only());
        assert!(DetachablePanel::GameViewport.has_transferable_header());
        assert!(DetachablePanel::NodeGraph.has_transferable_header());
        assert!(DetachablePanel::EditorLog.has_transferable_header());
        assert!(!DetachablePanel::Characters.has_transferable_header());
        assert!(!DetachablePanel::UiEditor.has_transferable_header());
        assert!(!DetachablePanel::FilePicker.has_transferable_header());
    }

    #[test]
    fn detaching_and_redocking_transfers_panel_header_into_chrome_bar_and_restores_index_zero() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .init_resource::<MultiWindowManager>()
            .init_resource::<EditorLayoutState>()
            .init_resource::<WorkbenchWorkspaceTab>()
            .insert_resource(EditorProject::load_embedded_demo())
            .add_message::<ToggleDetachPanelRequest>()
            .add_message::<DockPanelRequest>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, process_detach_and_dock_requests);

        let world = app.world_mut();
        let slot = world.spawn((Node::default(), CenterTopViewportSlot)).id();
        let header = world
            .spawn((
                Node {
                    height: px(30),
                    border: UiRect::bottom(px(1)),
                    ..default()
                },
                GameViewportHeader,
                BackgroundColor(colors::PANEL_HEADER_BG),
            ))
            .id();
        let expand_btn = world
            .spawn((
                Node {
                    display: Display::Flex,
                    ..default()
                },
                ViewportExpandButton,
                ChildOf(header),
            ))
            .id();
        let body = world.spawn(Node::default()).id();
        let panel_root = world
            .spawn((
                Node::default(),
                GameViewportPanelRoot,
                ChildOf(slot),
            ))
            .add_children(&[header, body])
            .id();

        // Detach GameViewport -> header moves out of panel_root into window chrome bar.
        app.world_mut()
            .write_message(ToggleDetachPanelRequest(DetachablePanel::GameViewport));
        app.update();

        let info = *app
            .world()
            .resource::<MultiWindowManager>()
            .detached
            .get(&DetachablePanel::GameViewport)
            .expect("GameViewport should be detached");
        assert_eq!(info.transferred_header, Some(header));
        assert!(app.world().entity(header).contains::<WindowDragRegion>());
        assert_ne!(
            app.world().get::<ChildOf>(header).map(|c| c.parent()),
            Some(panel_root)
        );
        assert_eq!(
            app.world().get::<Node>(expand_btn).map(|n| n.display),
            Some(Display::None)
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(header).map(|b| b.0),
            Some(Color::NONE)
        );
        assert_eq!(
            app.world().get::<Children>(panel_root).map(|c| c.as_ref()),
            Some(&[body][..])
        );

        // Dock back -> header is restored to child index 0 BEFORE shell_root despawns.
        app.world_mut()
            .write_message(DockPanelRequest(DetachablePanel::GameViewport));
        app.update();

        assert!(
            !app.world()
                .resource::<MultiWindowManager>()
                .is_detached(DetachablePanel::GameViewport)
        );
        assert!(app.world().get_entity(header).is_ok());
        assert!(!app.world().entity(header).contains::<WindowDragRegion>());
        assert_eq!(
            app.world().get::<Children>(panel_root).map(|c| c.as_ref()),
            Some(&[header, body][..])
        );
        assert_eq!(
            app.world().get::<Node>(expand_btn).map(|n| n.display),
            Some(Display::Flex)
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(header).map(|b| b.0),
            Some(colors::PANEL_HEADER_BG)
        );
    }

    #[test]
    fn secondary_window_dpi_sync_detects_stale_camera_and_stale_text_scale() {
        use bevy::app::{HierarchyPropagatePlugin, PropagateSet};
        use bevy::camera::{ComputedCameraValues, RenderTargetInfo};
        use bevy::ui::{UiScale, update::propagate_ui_target_cameras};

        #[derive(Resource, Default)]
        struct ChangeSpy {
            proj_changed: usize,
            font_changed: usize,
        }

        fn spy_proj(q: Query<(), Changed<Projection>>, mut spy: ResMut<ChangeSpy>) {
            spy.proj_changed += q.iter().count();
        }
        fn spy_font(q: Query<(), Changed<TextFont>>, mut spy: ResMut<ChangeSpy>) {
            spy.font_changed += q.iter().count();
        }

        let mut app = App::new();
        app.init_resource::<MultiWindowManager>()
            .init_resource::<UiScale>()
            .init_resource::<ChangeSpy>()
            .add_message::<WindowCreated>()
            .add_message::<WindowScaleFactorChanged>()
            .add_message::<RequestRedraw>()
            .add_plugins((
                HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(PostUpdate),
                HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(PostUpdate),
            ))
            .add_systems(
                Update,
                (sync_secondary_window_camera_dpi, spy_proj).chain(),
            )
            .add_systems(
                PostUpdate,
                (
                    propagate_ui_target_cameras
                        .before(PropagateSet::<ComputedUiTargetCamera>::default())
                        .before(PropagateSet::<ComputedUiRenderTargetInfo>::default()),
                    (sync_secondary_window_text_scale, spy_font)
                        .chain()
                        .after(PropagateSet::<ComputedUiTargetCamera>::default())
                        .after(PropagateSet::<ComputedUiRenderTargetInfo>::default()),
                ),
            );

        let mut win = Window::default();
        win.resolution.set_physical_resolution(1840, 1320);
        win.resolution.set_scale_factor(2.0);
        let win_ent = app.world_mut().spawn(win).id();

        let cam_ent = app
            .world_mut()
            .spawn((
                Camera2d,
                Camera {
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: UVec2::new(920, 660),
                            scale_factor: 1.0,
                        }),
                        ..default()
                    },
                    ..default()
                },
            ))
            .id();

        let _text_ent = app
            .world_mut()
            .spawn((
                Node::default(),
                UiTargetCamera(cam_ent),
                Text::new("Theme"),
                TextFont::default(),
                TextLayoutInfo {
                    scale_factor: 1.0,
                    ..default()
                },
            ))
            .id();

        // Warm-up frame before detaching so initial `Added` change ticks settle.
        app.update();
        app.world_mut().resource_mut::<ChangeSpy>().proj_changed = 0;
        app.world_mut().resource_mut::<ChangeSpy>().font_changed = 0;

        app.world_mut().resource_mut::<MultiWindowManager>().detached.insert(
            DetachablePanel::Preferences,
            DetachedWindowInfo {
                window: win_ent,
                camera: cam_ent,
                shell_root: Entity::PLACEHOLDER,
                panel_root: Entity::PLACEHOLDER,
                transferred_header: None,
            },
        );

        // Phase 1: Camera target_info lags behind Window's 2.0x HiDPI resolution -> Projection
        // must be marked changed and RequestRedraw emitted.
        app.update();
        assert!(
            app.world().resource::<Messages<RequestRedraw>>().len() >= 1,
            "DPI mismatch between secondary Window and Camera must schedule a redraw"
        );
        assert!(
            app.world().resource::<ChangeSpy>().proj_changed >= 1,
            "sync_secondary_window_camera_dpi must mark Projection changed"
        );

        // Phase 2: Camera target_info catches up to 2.0x while TextLayoutInfo stays stuck at 1.0x.
        // `propagate_ui_target_cameras` propagates 2.0x to `text_ent`, and
        // `sync_secondary_window_text_scale` must mark `TextFont` changed to force re-rasterization.
        app.world_mut()
            .entity_mut(cam_ent)
            .get_mut::<Camera>()
            .unwrap()
            .computed
            .target_info = Some(RenderTargetInfo {
            physical_size: UVec2::new(1840, 1320),
            scale_factor: 2.0,
        });
        app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
        app.world_mut().resource_mut::<ChangeSpy>().font_changed = 0;
        app.update();
        app.update();

        assert!(
            app.world().resource::<Messages<RequestRedraw>>().len() >= 1,
            "Stale 1.0x TextLayoutInfo inside 2.0x secondary window must schedule a redraw"
        );
        assert!(
            app.world().resource::<ChangeSpy>().font_changed >= 1,
            "sync_secondary_window_text_scale must mark TextFont changed on stale 1.0x text"
        );
    }

    #[test]
    fn secondary_window_shell_uses_active_bright_theme_palette() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .init_resource::<MultiWindowManager>()
        .init_resource::<EditorLayoutState>()
        .init_resource::<WorkbenchWorkspaceTab>()
        .insert_resource(ThemeManager::new(crate::theme::ThemePreference::Bright))
        .insert_resource(EditorProject::load_embedded_demo())
        .add_message::<ToggleDetachPanelRequest>()
        .add_message::<DockPanelRequest>()
        .add_message::<RequestRedraw>()
        .add_systems(Update, process_detach_and_dock_requests);

        let bright = EditorPalette::bright();
        let world = app.world_mut();
        let root = world.spawn((Node::default(), EditorRootNode)).id();
        let pref = world
            .spawn((
                Node::default(),
                ProjectSettingsBackdrop,
                BackgroundColor(bright.panel_bg),
                ChildOf(root),
            ))
            .id();

        app.world_mut()
            .write_message(ToggleDetachPanelRequest(DetachablePanel::Preferences));
        app.update();

        let info = *app
            .world()
            .resource::<MultiWindowManager>()
            .detached
            .get(&DetachablePanel::Preferences)
            .expect("Preferences should detach");
        assert_eq!(
            app.world()
                .get::<BackgroundColor>(info.shell_root)
                .map(|b| b.0),
            Some(bright.workspace_bg)
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(pref).map(|b| b.0),
            Some(bright.panel_bg)
        );
    }

    #[test]
    fn opening_dialogs_with_project_open_detaches_same_frame_without_flash() {
        use crate::model::project::OpenProjectSettingsRequest;
        use crate::ui::about_window::{AboutWindowPlugin, OpenAboutWindowRequest};
        use crate::ui::file_dialog::{
            FileDialogMode, FileDialogPlugin, FileDialogPurpose, OpenFileDialogRequest,
        };
        use crate::ui::project_settings_panel::{
            ProjectSettingsPanelPlugin, project_settings_overlay_scene,
        };

        #[derive(Resource, Default)]
        struct MidFrameBackdropSpy {
            checked: bool,
            pref_in_editor_root_while_flex: bool,
            about_in_editor_root_while_flex: bool,
            file_in_editor_root_while_flex: bool,
        }

        fn inspect_mid_frame_backdrops(
            mut spy: ResMut<MidFrameBackdropSpy>,
            q_root: Query<Entity, With<EditorRootNode>>,
            q_pref: Query<(&Node, &ChildOf), With<ProjectSettingsBackdrop>>,
            q_about: Query<(&Node, &ChildOf), With<AboutBackdrop>>,
            q_file: Query<(&Node, &ChildOf), With<FileDialogBackdrop>>,
        ) {
            let Ok(editor_root) = q_root.single() else {
                return;
            };
            spy.checked = true;
            if let Ok((node, parent)) = q_pref.single()
                && parent.parent() == editor_root
                && node.display != Display::None
            {
                spy.pref_in_editor_root_while_flex = true;
            }
            if let Ok((node, parent)) = q_about.single()
                && parent.parent() == editor_root
                && node.display != Display::None
            {
                spy.about_in_editor_root_while_flex = true;
            }
            if let Ok((node, parent)) = q_file.single()
                && parent.parent() == editor_root
                && node.display != Display::None
            {
                spy.file_in_editor_root_while_flex = true;
            }
        }

        // Fallback checks for headless mode and standalone unit tests without MultiWindowManager.
        let mgr = MultiWindowManager::default();
        assert_eq!(
            dialog_backdrop_display(true, DetachablePanel::Preferences, None, false),
            Display::Flex
        );
        assert_eq!(
            dialog_backdrop_display(true, DetachablePanel::Preferences, Some(&mgr), true),
            Display::Flex
        );
        assert_eq!(
            dialog_backdrop_display(true, DetachablePanel::Preferences, Some(&mgr), false),
            Display::None
        );

        let mut app = App::new();
        // Register MultiWindowPlugin BEFORE ProjectSettingsPanelPlugin (matching lib.rs order).
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .insert_resource(AppViewMode::Workbench)
        .insert_resource(EditorProject::load_embedded_demo())
        .init_resource::<EditorLayoutState>()
        .init_resource::<WorkbenchWorkspaceTab>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<bevy::input_focus::InputFocus>()
        .init_resource::<bevy::picking::hover::HoverMap>()
        .init_resource::<MidFrameBackdropSpy>()
        .add_message::<bevy::input::mouse::MouseWheel>()
        .add_message::<WindowCloseRequested>()
        .add_message::<WindowClosed>()
        .add_message::<WindowCreated>()
        .add_message::<WindowScaleFactorChanged>()
        .add_message::<RequestRedraw>()
        .add_plugins((
            crate::ui::widgets::EditorWidgetsPlugin,
            AboutWindowPlugin,
            FileDialogPlugin,
            MultiWindowPlugin,
            ProjectSettingsPanelPlugin,
        ))
        .add_systems(
            Update,
            inspect_mid_frame_backdrops
                .after(DialogOpenUpdateSet)
                .before(handle_secondary_window_close_events),
        );

        // Spawn a 2.0x HiDPI PrimaryWindow.
        let mut primary_win =
            crate::ui::window_chrome::configure_editor_window("Hiraku Editor".into(), (1540, 920));
        primary_win
            .resolution
            .set_scale_factor_and_apply_to_physical_size(2.0);
        app.world_mut().spawn((primary_win, PrimaryWindow));

        // Mount EditorRootNode and the three detachable dialog scenes inside the primary window.
        let editor_root = app.world_mut().spawn((Node::default(), EditorRootNode)).id();
        let pref_backdrop = app
            .world_mut()
            .spawn_scene(project_settings_overlay_scene())
            .expect("spawn project settings overlay scene")
            .insert(ChildOf(editor_root))
            .id();
        let about_backdrop = app
            .world_mut()
            .spawn_scene(crate::ui::about_window::about_window_overlay_scene())
            .expect("spawn about overlay scene")
            .insert(ChildOf(editor_root))
            .id();
        let file_backdrop = app
            .world_mut()
            .spawn_scene(crate::ui::file_dialog::file_dialog_overlay_scene())
            .expect("spawn file dialog overlay scene")
            .insert(ChildOf(editor_root))
            .id();

        // Request opening Project Settings, About, and File Picker on the same frame.
        app.world_mut().write_message(OpenProjectSettingsRequest);
        app.world_mut().write_message(OpenAboutWindowRequest);
        app.world_mut().write_message(OpenFileDialogRequest {
            title: "Select Icon".into(),
            mode: FileDialogMode::OpenFile,
            initial_dir: None,
            filters: Vec::new(),
            purpose: FileDialogPurpose::AssetImportIcon,
        });

        // Single frame update: dialogs must rebuild, stay hidden while under EditorRootNode,
        // detach into secondary OS windows, and inherit 2.0x HiDPI resolution on Frame 0!
        app.update();

        let spy = app.world().resource::<MidFrameBackdropSpy>();
        assert!(spy.checked);
        assert!(
            !spy.pref_in_editor_root_while_flex,
            "Project Settings backdrop must never become Display::Flex while attached to EditorRootNode"
        );
        assert!(
            !spy.about_in_editor_root_while_flex,
            "About backdrop must never become Display::Flex while attached to EditorRootNode"
        );
        assert!(
            !spy.file_in_editor_root_while_flex,
            "File Dialog backdrop must never become Display::Flex while attached to EditorRootNode"
        );

        for (panel, backdrop_ent, expected_logical) in [
            (DetachablePanel::Preferences, pref_backdrop, (920u32, 660u32)),
            (DetachablePanel::About, about_backdrop, (660u32, 520u32)),
            (DetachablePanel::FilePicker, file_backdrop, (880u32, 580u32)),
        ] {
            let info = *app
                .world()
                .resource::<MultiWindowManager>()
                .detached
                .get(&panel)
                .unwrap_or_else(|| panic!("{panel:?} must detach on the opening frame"));

            // Reparented out of EditorRootNode and now visible inside secondary window shell.
            assert_ne!(
                app.world().get::<ChildOf>(backdrop_ent).map(|c| c.parent()),
                Some(editor_root),
                "{panel:?} must be reparented out of EditorRootNode on Frame 0"
            );
            assert_eq!(
                app.world().get::<Node>(backdrop_ent).map(|n| n.display),
                Some(Display::Flex),
                "{panel:?} must be Display::Flex inside secondary window shell on Frame 0"
            );

            let sec_win = app
                .world()
                .get::<Window>(info.window)
                .expect("secondary Window must exist");
            assert!(
                (sec_win.resolution.scale_factor() - 1.0).abs() < 1e-4,
                "{panel:?} secondary Window must stay at 1.0x until winit applies OS scale once"
            );
            assert_eq!(
                sec_win.resolution.physical_size(),
                UVec2::new(expected_logical.0, expected_logical.1),
                "{panel:?} secondary Window physical_size must stay logical until winit create_windows"
            );
            assert!(
                (sec_win.width() - expected_logical.0 as f32).abs() < 1e-3
                    && (sec_win.height() - expected_logical.1 as f32).abs() < 1e-3,
                "{panel:?} secondary Window logical size must match default_window_size"
            );
        }
    }

    #[test]
    fn secondary_window_does_not_double_scale_after_winit_create_windows() {
        #[derive(Resource, Default)]
        struct ProjChangeSpy(usize);

        fn spy_proj(q: Query<(), Changed<Projection>>, mut spy: ResMut<ProjChangeSpy>) {
            spy.0 += q.iter().count();
        }

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .init_resource::<MultiWindowManager>()
        .init_resource::<ProjChangeSpy>()
        .add_message::<WindowCreated>()
        .add_message::<WindowScaleFactorChanged>()
        .add_message::<RequestRedraw>()
        .add_systems(Update, (sync_secondary_window_camera_dpi, spy_proj).chain());

        let palette = EditorPalette::dark();
        let (width, height) = DetachablePanel::GameViewport.default_window_size();
        assert_eq!((width, height), (1280, 760));

        let (win_entity, cam_entity, shell_root, _content_slot, _header_slot) = {
            let mut commands = app.world_mut().commands();
            spawn_secondary_window_shell(
                &mut commands,
                DetachablePanel::GameViewport,
                "Game Preview".into(),
                width,
                height,
                &palette,
            )
        };
        app.world_mut().flush();

        let win_before = app.world().get::<Window>(win_entity).unwrap();
        assert_eq!(win_before.resolution.physical_size(), UVec2::new(1280, 760));
        assert!((win_before.resolution.scale_factor() - 1.0).abs() < 1e-4);
        assert_eq!(
            win_before.present_mode,
            bevy::window::PresentMode::AutoNoVsync
        );

        // Simulate `bevy_winit::system::create_windows` applying a 2.0x HiDPI scale factor.
        app.world_mut()
            .entity_mut(win_entity)
            .get_mut::<Window>()
            .unwrap()
            .resolution
            .set_scale_factor_and_apply_to_physical_size(2.0);

        let win_after = app.world().get::<Window>(win_entity).unwrap();
        assert_eq!(
            win_after.resolution.physical_size(),
            UVec2::new(2560, 1520),
            "2.0x HiDPI secondary window must be 2560x1520 physical, NOT double-scaled 5120x3040"
        );
        assert!((win_after.resolution.scale_factor() - 2.0).abs() < 1e-4);
        assert!((win_after.width() - 1280.0).abs() < 1e-3);
        assert!((win_after.height() - 760.0).abs() < 1e-3);

        // Verify `sync_secondary_window_camera_dpi` handles `WindowCreated` and a move to a
        // different-DPI monitor (`WindowScaleFactorChanged` -> 1.0x) cleanly.
        app.world_mut().resource_mut::<MultiWindowManager>().detached.insert(
            DetachablePanel::GameViewport,
            DetachedWindowInfo {
                window: win_entity,
                camera: cam_entity,
                shell_root,
                panel_root: Entity::PLACEHOLDER,
                transferred_header: None,
            },
        );
        app.update();
        app.world_mut().resource_mut::<ProjChangeSpy>().0 = 0;

        app.world_mut()
            .write_message(WindowCreated { window: win_entity });
        app.update();
        assert!(
            app.world().resource::<ProjChangeSpy>().0 >= 1,
            "WindowCreated must trigger camera Projection refresh"
        );

        // Now simulate opening/moving onto a 1.0x monitor after camera was pre-seeded at 2.0x.
        app.world_mut().resource_mut::<ProjChangeSpy>().0 = 0;
        {
            let mut w = app
                .world_mut()
                .entity_mut(win_entity)
                .into_mut::<Window>()
                .unwrap();
            w.resolution.set_physical_resolution(1280, 760);
            w.resolution.set_scale_factor(1.0);
        }
        app.world_mut().write_message(WindowScaleFactorChanged {
            window: win_entity,
            scale_factor: 1.0,
        });
        app.update();
        assert!(
            app.world().resource::<ProjChangeSpy>().0 >= 1,
            "Moving to a 1.0x monitor must trigger camera Projection refresh"
        );
    }
}
