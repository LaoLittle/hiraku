//! Top-level 3-column IDE layout constructed with Bevy 0.20 `bsn!` and `bevy_feathers`.
//!
//! Includes resizable split handles (inspired by `jackdaw_panels::split`), layout presets,
//! and automatic `UiTargetCamera` routing so Feathers popups/dialogs render on the editor's
//! primary window camera instead of Hiraku's offscreen `IsDefaultUiCamera`.

use bevy::{
    camera::visibility::RenderLayers,
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersButton, FeathersDialog, FeathersFloatingDialog,
            FeathersMenuPopup,
        },
        display::caption,
        theme::ThemeBackgroundColor,
        tokens,
    },
    input_focus::tab_navigation::TabGroup,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::FontSourceTemplate,
    ui_widgets::Activate,
    window::{PrimaryWindow, SystemCursorIcon},
};

#[cfg(not(target_arch = "wasm32"))]
use bevy::{text::FontSource, window::RequestRedraw};

#[cfg(not(target_arch = "wasm32"))]
use crate::icons::LucideIconGlyph;
use crate::icons::{self, Icon};
use crate::model::{AsyncDraftWorker, EditorProject, LayoutPreset};
use crate::theme::colors;
use crate::ui::{
    asset_browser, autocomplete, character_preview, command_list, file_dialog, inspector,
    log_window,
    multi_window::{
        DetachPanelButton, DetachablePanel, DetachedTabPlaceholder, MultiWindowManager,
        PanelWindowQuery, on_dock_panel_clicked,
    },
    node_graph, quick_jump,
    start_screen::{self, AppViewMode, HubRootNode, ReturnToHubRequest},
    toolbar, ui_editor, viewport,
};

pub const EDITOR_RENDER_LAYER: usize = 31;

/// Stores the primary window `Camera2d` used for all Editor UI.
#[derive(Resource, Clone, Copy, Debug)]
pub struct EditorCamera(pub Entity);

/// Top-level Blender-style workspace tab shared across the editor workbench.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkbenchWorkspaceTab {
    #[default]
    Story,
    Characters,
    Ui,
}

/// Resizable split pane geometry and layout presets.
#[derive(Resource, Clone, Debug)]
pub struct EditorLayoutState {
    pub left_width: f32,
    pub right_width: f32,
    pub viewport_ratio: f32,
    pub left_split_ratio: f32,
    pub viewport_maximized: bool,
    pub active_drag: Option<SplitHandle>,
}

impl Default for EditorLayoutState {
    fn default() -> Self {
        Self {
            left_width: 340.0,
            right_width: 330.0,
            viewport_ratio: 0.50,
            left_split_ratio: 0.62,
            viewport_maximized: false,
            active_drag: None,
        }
    }
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitHandle {
    Left,
    Right,
    CenterHorizontal,
    LeftHorizontal,
}

#[derive(Component, Default, Clone, Copy)]
pub struct EditorRootNode;

#[derive(Component, Default, Clone, Copy)]
pub struct WorkbenchRootNode;

#[derive(Component, Default, Clone, Copy)]
pub struct WorkbenchStoryBody;

#[derive(Component, Default, Clone, Copy)]
pub struct WorkbenchCharactersBody;

#[derive(Component, Default, Clone, Copy)]
pub struct WorkbenchUiBody;

#[derive(Component, Default, Clone, Copy)]
pub struct LeftColumnPane;

#[derive(Component, Default, Clone, Copy)]
pub struct LeftTopCommandSlot;

#[derive(Component, Default, Clone, Copy)]
pub struct LeftBottomAssetSlot;

#[derive(Component, Default, Clone, Copy)]
pub struct CenterColumnPane;

#[derive(Component, Default, Clone, Copy)]
pub struct RightColumnPane;

#[derive(Component, Default, Clone, Copy)]
pub struct CenterTopViewportSlot;

#[derive(Component, Default, Clone, Copy)]
pub struct CenterBottomGraphSlot;

#[derive(Component, Default, Clone, Copy)]
struct CenterBothDetachedPlaceholder;

/// Lightweight hover tooltip attached to icon-only buttons.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Tooltip(pub &'static str);

#[derive(Component, Default, Clone, Copy)]
struct FloatingTooltipOverlay;

#[derive(Component, Default, Clone, Copy)]
struct FloatingTooltipLabel;

#[derive(Component, Default, Clone, Copy)]
struct DraftRecoveryBanner;

#[derive(Component, Default, Clone, Copy)]
struct DraftRecoveryLabel;

#[derive(Component, Default, Clone, Copy)]
struct UnsavedLeaveModal;

#[derive(Component, Default, Clone, Copy)]
struct UnsavedLeaveSummary;

/// Background non-blocking worker writing debounced `temp/drafts/` snapshots off the UI thread.
#[derive(Resource, Default)]
pub struct DraftAutosaveWorkerRes(pub AsyncDraftWorker);

/// Tracks whether the user attempted to leave the Workbench with unsaved changes.
#[derive(Resource, Default)]
pub struct UnsavedLeaveGuard {
    pub pending_return_to_hub: bool,
}

pub struct EditorLayoutPlugin;

impl Plugin for EditorLayoutPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WorkbenchWorkspaceTab>()
            .init_resource::<EditorLayoutState>()
            .init_resource::<DraftAutosaveWorkerRes>()
            .init_resource::<UnsavedLeaveGuard>()
            .add_systems(Startup, setup_editor_shell)
            .add_systems(
                Update,
                (
                    sync_app_view_mode_visibility,
                    sync_workspace_tab_visibility,
                    attach_editor_ui_camera,
                    handle_split_handle_drag,
                    apply_layout_dimensions,
                    persist_editor_metadata_debounced,
                    tick_async_draft_autosave,
                    sync_draft_recovery_banner,
                    sync_unsaved_leave_modal,
                    update_hover_tooltip,
                ),
            );
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(Update, attach_editor_cjk_fallback_fonts);
    }
}

fn setup_editor_shell(
    mut commands: Commands,
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
) {
    let mut cam = commands.spawn((
        Camera2d,
        Camera {
            order: 10,
            ..default()
        },
        RenderLayers::layer(EDITOR_RENDER_LAYER),
    ));
    if let Some(rt) = headless {
        cam.insert(bevy::camera::RenderTarget::Image(rt.image.clone().into()));
    }
    let editor_camera = cam.id();
    commands.insert_resource(EditorCamera(editor_camera));

    commands.spawn_scene(editor_root_scene(editor_camera));
    commands.spawn_scene(floating_tooltip_root_scene(editor_camera));
}

fn floating_tooltip_root_scene(editor_camera: Entity) -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            display: Display::None,
            padding: UiRect::axes(px(7), px(3)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        UiTargetCamera(editor_camera)
        ZIndex(220)
        FloatingTooltipOverlay
        BackgroundColor({colors::WORKSPACE_BG.with_alpha(0.96)})
        BorderColor::all(colors::PANEL_BORDER)
        Pickable::IGNORE
        Children [
            Text("")
            FloatingTooltipLabel
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: size::COMPACT_FONT,
            }
            TextColor({colors::TEXT_PRIMARY})
            Pickable::IGNORE
        ]
    }
}

fn editor_root_scene(editor_camera: Entity) -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            overflow: Overflow::clip(),
        }
        EditorRootNode
        UiTargetCamera(editor_camera)
        TabGroup
        ThemeBackgroundColor(tokens::WINDOW_BG)
        Children [
            // Hiraku Hub Start Screen (visible when AppViewMode::Hub)
            @start_screen::start_screen_scene()
            --
            // Editor 3-column Workbench (visible when AppViewMode::Workbench)
            Node {
                width: percent(100),
                height: percent(100),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                overflow: Overflow::clip(),
            }
            WorkbenchRootNode
            Children [
                @toolbar::toolbar_scene()
                --
                // Non-blocking crash-recovery banner when `temp/drafts/` contains unsaved changes
                Node {
                    width: percent(100),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::axes(px(12), px(6)),
                    border: UiRect::bottom(px(1)),
                    column_gap: px(10),
                }
                DraftRecoveryBanner
                BackgroundColor({Color::srgba(0.22, 0.17, 0.08, 0.96)})
                BorderColor::all(colors::PAUSE_AMBER.with_alpha(0.55))
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                    }
                    Children [
                        @{icons::icon(Icon::History, 14.0, colors::PAUSE_AMBER)}
                        --
                        Text("Recovered unsaved drafts from temp/")
                        DraftRecoveryLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        @FeathersButton {
                            @caption: bsn! { @caption("Restore Drafts") },
                            @variant: ButtonVariant::Primary,
                        }
                        on(on_restore_drafts_clicked)
                        --
                        @FeathersButton {
                            @caption: bsn! { @caption("Discard") },
                            @variant: ButtonVariant::Normal,
                        }
                        on(on_discard_drafts_clicked)
                    ]
                ]
                --
                // Main 3-column Story workbench area (visible when WorkbenchWorkspaceTab::Story)
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    padding: UiRect::all(px(6)),
                    column_gap: px(0),
                    overflow: Overflow::clip(),
                }
                WorkbenchStoryBody
                BackgroundColor({colors::WORKSPACE_BG})
                Children [
                    // Left column: Top Command List + draggable splitter + Bottom docked Asset Browser
                    Node {
                        width: px(340),
                        min_width: px(220),
                        height: percent(100),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Stretch,
                        overflow: Overflow::clip(),
                    }
                    LeftColumnPane
                    Children [
                        Node {
                            width: percent(100),
                            height: percent(62),
                            min_height: px(140),
                            flex_shrink: 1.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            overflow: Overflow::clip(),
                        }
                        LeftTopCommandSlot
                        Children [
                            @command_list::command_list_panel_scene()
                        ]
                        --
                        @horizontal_splitter(SplitHandle::LeftHorizontal)
                        --
                        Node {
                            width: percent(100),
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_height: px(140),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            overflow: Overflow::clip(),
                        }
                        LeftBottomAssetSlot
                        Children [
                            @asset_browser::asset_browser_panel_scene()
                        ]
                    ]
                    --
                    // Left | Center vertical drag splitter
                    @vertical_splitter(SplitHandle::Left)
                    --
                    // Center column: Live Game Viewport (top) + Story Flow Graph (bottom)
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(280),
                        height: percent(100),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Stretch,
                    }
                    CenterColumnPane
                    Children [
                        Node {
                            width: percent(100),
                            height: percent(50),
                            min_height: px(160),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                        }
                        CenterTopViewportSlot
                        Children [
                            @viewport::viewport_panel_scene()
                        ]
                        --
                        @horizontal_splitter(SplitHandle::CenterHorizontal)
                        --
                        Node {
                            width: percent(100),
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_height: px(160),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                        }
                        CenterBottomGraphSlot
                        Children [
                            @node_graph::node_graph_panel_scene()
                        ]
                        --
                        Node {
                            width: percent(100),
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_height: px(0),
                            display: Display::None,
                            flex_direction: FlexDirection::Column,
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            row_gap: px(12),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(6)),
                        }
                        CenterBothDetachedPlaceholder
                        BackgroundColor({colors::PANEL_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @{icons::icon(Icon::ExternalLink, 24.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                            --
                            Text("Game Preview & Story Graph are open in separate OS windows")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(13.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            --
                            Node {
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                column_gap: px(8),
                            }
                            Children [
                                @FeathersButton {
                                    @caption: bsn! { @caption("Dock Game Preview") },
                                    @variant: ButtonVariant::Normal,
                                }
                                DetachPanelButton(DetachablePanel::GameViewport)
                                on(on_dock_panel_clicked)
                                --
                                @FeathersButton {
                                    @caption: bsn! { @caption("Dock Story Graph") },
                                    @variant: ButtonVariant::Normal,
                                }
                                DetachPanelButton(DetachablePanel::NodeGraph)
                                on(on_dock_panel_clicked)
                            ]
                        ]
                    ]
                    --
                    // Center | Right vertical drag splitter
                    @vertical_splitter(SplitHandle::Right)
                    --
                    // Right column: Context-sensitive Inspector
                    Node {
                        width: px(330),
                        min_width: px(240),
                        height: percent(100),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                    }
                    RightColumnPane
                    Children [
                        @inspector::inspector_panel_scene()
                    ]
                ]
                --
                // Full-window Characters workspace tab (visible when WorkbenchWorkspaceTab::Characters)
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    padding: UiRect::all(px(6)),
                    overflow: Overflow::clip(),
                }
                WorkbenchCharactersBody
                BackgroundColor({colors::WORKSPACE_BG})
                Children [
                    @character_preview::characters_workspace_scene()
                    --
                    @detached_tab_placeholder_scene(
                        DetachablePanel::Characters,
                        "Characters is open in a separate OS window",
                    )
                ]
                --
                // Full-window UI Editor workspace tab (visible when WorkbenchWorkspaceTab::Ui)
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    padding: UiRect::all(px(6)),
                    overflow: Overflow::clip(),
                }
                WorkbenchUiBody
                BackgroundColor({colors::WORKSPACE_BG})
                Children [
                    @ui_editor::ui_editor_workspace_scene()
                    --
                    @detached_tab_placeholder_scene(
                        DetachablePanel::UiEditor,
                        "UI Editor is open in a separate OS window",
                    )
                ]
                --
                @character_preview::texture_preview_lightbox_scene()
                --
                @log_window::log_window_overlay_scene()
                --
                @autocomplete::autocomplete_overlay_scene()
                --
                @inspector::inspector_dropdown_overlay_scene()
                --
                @quick_jump::quick_jump_and_rename_overlays_scene()
                --
                // Unsaved changes guard modal when leaving Workbench with dirty memory buffers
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
                ZIndex(110)
                UnsavedLeaveModal
                BackgroundColor({Color::srgba(0.03, 0.035, 0.045, 0.68)})
                Pickable::default()
                Children [
                    Node {
                        width: px(400),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(18)),
                        row_gap: px(12),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(10)),
                    }
                    BackgroundColor({colors::PANEL_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Text("Unsaved Changes")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(15.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        --
                        Text("You have unsaved edits in memory (backed up in temp/drafts/).")
                        UnsavedLeaveSummary
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            justify_content: JustifyContent::FlexEnd,
                            column_gap: px(8),
                            margin: UiRect::top(px(4)),
                        }
                        Children [
                            @FeathersButton {
                                @caption: bsn! { @caption("Cancel") },
                                @variant: ButtonVariant::Plain,
                            }
                            on(on_leave_cancel_clicked)
                            --
                            @FeathersButton {
                                @caption: bsn! { @caption("Discard & Leave") },
                                @variant: ButtonVariant::Normal,
                            }
                            on(on_leave_discard_clicked)
                            --
                            @FeathersButton {
                                @caption: bsn! { @caption("Save & Leave") },
                                @variant: ButtonVariant::Primary,
                            }
                            on(on_leave_save_clicked)
                        ]
                    ]
                ]
            ]
            --
            // Global in-app File & Directory Dialog (shared across Hub & Workbench)
            @file_dialog::file_dialog_overlay_scene()
        ]
    }
}

fn detached_tab_placeholder_scene(panel: DetachablePanel, message: &'static str) -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            row_gap: px(12),
        }
        DetachedTabPlaceholder(panel)
        Children [
            @{icons::icon(Icon::ExternalLink, 26.0, colors::GRAPH_NODE_SELECTED_BORDER)}
            --
            Text({message})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(13.5),
            }
            TextColor({colors::TEXT_PRIMARY})
            --
            @FeathersButton {
                @caption: bsn! { @caption("Dock Back Here") },
                @variant: ButtonVariant::Primary,
            }
            DetachPanelButton(panel)
            on(on_dock_panel_clicked)
        ]
    }
}

fn vertical_splitter(handle: SplitHandle) -> impl Scene {
    bsn! {
        Node {
            width: px(6),
            height: percent(100),
            flex_shrink: 0.0,
        }
        handle
        BackgroundColor({colors::SPLITTER_BG})
        EntityCursor::System(SystemCursorIcon::ColResize)
        on(on_splitter_press)
        on(on_splitter_over)
        on(on_splitter_out)
    }
}

fn horizontal_splitter(handle: SplitHandle) -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: px(6),
            flex_shrink: 0.0,
        }
        handle
        BackgroundColor({colors::SPLITTER_BG})
        EntityCursor::System(SystemCursorIcon::RowResize)
        on(on_splitter_press)
        on(on_splitter_over)
        on(on_splitter_out)
    }
}

fn on_splitter_press(
    mut press: On<PointerPress>,
    handles: Query<&SplitHandle>,
    mut layout: ResMut<EditorLayoutState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&handle) = handles.get(press.event_target()) {
        layout.active_drag = Some(handle);
        press.propagate(false);
    }
}

fn on_splitter_over(
    over: On<PointerOver>,
    mut bg: Query<&mut BackgroundColor, With<SplitHandle>>,
) {
    if let Ok(mut color) = bg.get_mut(over.event_target()) {
        color.0 = colors::SPLITTER_HOVER;
    }
}

fn on_splitter_out(
    out: On<PointerOut>,
    layout: Res<EditorLayoutState>,
    mut bg: Query<(&SplitHandle, &mut BackgroundColor)>,
) {
    if let Ok((&handle, mut color)) = bg.get_mut(out.event_target())
        && layout.active_drag != Some(handle)
    {
        color.0 = colors::SPLITTER_BG;
    }
}

fn handle_split_handle_drag(
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut layout: ResMut<EditorLayoutState>,
    mut project: ResMut<EditorProject>,
    mut handles: Query<(&SplitHandle, &mut BackgroundColor)>,
) {
    let Some(active) = layout.active_drag else {
        return;
    };
    if !mouse_buttons.pressed(MouseButton::Left) {
        layout.active_drag = None;
        project.session_dirty = true;
        for (_, mut color) in &mut handles {
            color.0 = colors::SPLITTER_BG;
        }
        return;
    }
    let Ok(window) = windows.single() else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    let w = window.width().max(640.0);
    let h = (window.height() - 46.0).max(360.0);

    match active {
        SplitHandle::Left => {
            layout.left_width = cursor.x.clamp(220.0, (w * 0.45).max(260.0));
        }
        SplitHandle::Right => {
            layout.right_width = (w - cursor.x).clamp(240.0, (w * 0.45).max(280.0));
        }
        SplitHandle::CenterHorizontal => {
            let local_y = (cursor.y - 46.0).clamp(160.0, (h - 160.0).max(160.0));
            layout.viewport_ratio = (local_y / h).clamp(0.22, 0.78);
        }
        SplitHandle::LeftHorizontal => {
            let local_y = (cursor.y - 46.0).clamp(140.0, (h - 140.0).max(140.0));
            layout.left_split_ratio = (local_y / h).clamp(0.25, 0.78);
        }
    }
}

fn apply_layout_dimensions(
    layout: Res<EditorLayoutState>,
    project: Res<EditorProject>,
    multi: Res<MultiWindowManager>,
    mut left: Query<
        &mut Node,
        (
            With<LeftColumnPane>,
            Without<RightColumnPane>,
            Without<CenterTopViewportSlot>,
            Without<CenterBottomGraphSlot>,
            Without<LeftTopCommandSlot>,
            Without<SplitHandle>,
            Without<CenterBothDetachedPlaceholder>,
        ),
    >,
    mut left_top: Query<
        &mut Node,
        (
            With<LeftTopCommandSlot>,
            Without<LeftColumnPane>,
            Without<RightColumnPane>,
            Without<CenterTopViewportSlot>,
            Without<CenterBottomGraphSlot>,
            Without<SplitHandle>,
            Without<CenterBothDetachedPlaceholder>,
        ),
    >,
    mut right: Query<
        &mut Node,
        (
            With<RightColumnPane>,
            Without<LeftColumnPane>,
            Without<CenterTopViewportSlot>,
            Without<CenterBottomGraphSlot>,
            Without<LeftTopCommandSlot>,
            Without<SplitHandle>,
            Without<CenterBothDetachedPlaceholder>,
        ),
    >,
    mut top: Query<
        &mut Node,
        (
            With<CenterTopViewportSlot>,
            Without<LeftColumnPane>,
            Without<RightColumnPane>,
            Without<CenterBottomGraphSlot>,
            Without<LeftTopCommandSlot>,
            Without<SplitHandle>,
            Without<CenterBothDetachedPlaceholder>,
        ),
    >,
    mut bottom: Query<
        &mut Node,
        (
            With<CenterBottomGraphSlot>,
            Without<LeftColumnPane>,
            Without<RightColumnPane>,
            Without<CenterTopViewportSlot>,
            Without<LeftTopCommandSlot>,
            Without<SplitHandle>,
            Without<CenterBothDetachedPlaceholder>,
        ),
    >,
    mut center_placeholder: Query<
        &mut Node,
        (
            With<CenterBothDetachedPlaceholder>,
            Without<LeftColumnPane>,
            Without<RightColumnPane>,
            Without<CenterTopViewportSlot>,
            Without<CenterBottomGraphSlot>,
            Without<LeftTopCommandSlot>,
            Without<SplitHandle>,
        ),
    >,
    mut splitters: Query<
        (&SplitHandle, &mut Node),
        (
            Without<LeftColumnPane>,
            Without<RightColumnPane>,
            Without<CenterTopViewportSlot>,
            Without<CenterBottomGraphSlot>,
            Without<LeftTopCommandSlot>,
            Without<CenterBothDetachedPlaceholder>,
        ),
    >,
) {
    let vp_detached = multi.is_detached(DetachablePanel::GameViewport);
    let graph_detached = multi.is_detached(DetachablePanel::NodeGraph);
    let maximized =
        !vp_detached && (layout.viewport_maximized || project.layout_preset == LayoutPreset::ViewportFocus);
    let graph_focus =
        !graph_detached && !layout.viewport_maximized && project.layout_preset == LayoutPreset::GraphFocus;

    if let Ok(mut node) = left.single_mut() {
        let d = if maximized { Display::None } else { Display::Flex };
        let w = px(layout.left_width);
        if node.display != d {
            node.display = d;
        }
        if node.width != w {
            node.width = w;
        }
    }
    if let Ok(mut node) = left_top.single_mut() {
        let h = percent(layout.left_split_ratio * 100.0);
        if node.height != h {
            node.height = h;
        }
    }
    if let Ok(mut node) = right.single_mut() {
        let d = if maximized { Display::None } else { Display::Flex };
        let w = px(layout.right_width);
        if node.display != d {
            node.display = d;
        }
        if node.width != w {
            node.width = w;
        }
    }
    if let Ok(mut node) = top.single_mut() {
        let d = if graph_focus || vp_detached {
            Display::None
        } else {
            Display::Flex
        };
        let h = if maximized || graph_detached {
            percent(100.0)
        } else {
            percent(layout.viewport_ratio * 100.0)
        };
        if node.display != d {
            node.display = d;
        }
        if node.height != h {
            node.height = h;
        }
    }
    if let Ok(mut node) = bottom.single_mut() {
        let d = if maximized || graph_detached {
            Display::None
        } else {
            Display::Flex
        };
        if node.display != d {
            node.display = d;
        }
    }
    if let Ok(mut node) = center_placeholder.single_mut() {
        let d = if vp_detached && graph_detached {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != d {
            node.display = d;
        }
    }
    for (handle, mut node) in &mut splitters {
        let d = match handle {
            SplitHandle::Left | SplitHandle::Right | SplitHandle::LeftHorizontal => {
                if maximized { Display::None } else { Display::Flex }
            }
            SplitHandle::CenterHorizontal => {
                if maximized || graph_focus || vp_detached || graph_detached {
                    Display::None
                } else {
                    Display::Flex
                }
            }
        };
        if node.display != d {
            node.display = d;
        }
    }
}

fn sync_workspace_tab_visibility(
    view_mode: Res<AppViewMode>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut q_story: Query<
        &mut Node,
        (
            With<WorkbenchStoryBody>,
            Without<WorkbenchCharactersBody>,
            Without<WorkbenchUiBody>,
        ),
    >,
    mut q_chars: Query<
        &mut Node,
        (
            With<WorkbenchCharactersBody>,
            Without<WorkbenchStoryBody>,
            Without<WorkbenchUiBody>,
        ),
    >,
    mut q_ui: Query<
        &mut Node,
        (
            With<WorkbenchUiBody>,
            Without<WorkbenchStoryBody>,
            Without<WorkbenchCharactersBody>,
        ),
    >,
) {
    if *view_mode == AppViewMode::Hub && *workspace_tab != WorkbenchWorkspaceTab::Story {
        *workspace_tab = WorkbenchWorkspaceTab::Story;
    }
    let story_disp = if *workspace_tab == WorkbenchWorkspaceTab::Story {
        Display::Flex
    } else {
        Display::None
    };
    let chars_disp = if *workspace_tab == WorkbenchWorkspaceTab::Characters {
        Display::Flex
    } else {
        Display::None
    };
    let ui_disp = if *workspace_tab == WorkbenchWorkspaceTab::Ui {
        Display::Flex
    } else {
        Display::None
    };
    if let Ok(mut node) = q_story.single_mut()
        && node.display != story_disp
    {
        node.display = story_disp;
    }
    if let Ok(mut node) = q_chars.single_mut()
        && node.display != chars_disp
    {
        node.display = chars_disp;
    }
    if let Ok(mut node) = q_ui.single_mut()
        && node.display != ui_disp
    {
        node.display = ui_disp;
    }
}

fn sync_app_view_mode_visibility(
    view_mode: Res<AppViewMode>,
    mut q_hub: Query<&mut Node, (With<HubRootNode>, Without<WorkbenchRootNode>)>,
    mut q_wb: Query<&mut Node, (With<WorkbenchRootNode>, Without<HubRootNode>)>,
) {
    let hub_disp = if *view_mode == AppViewMode::Hub {
        Display::Flex
    } else {
        Display::None
    };
    let wb_disp = if *view_mode == AppViewMode::Workbench {
        Display::Flex
    } else {
        Display::None
    };
    if let Ok(mut node) = q_hub.single_mut()
        && node.display != hub_disp
    {
        node.display = hub_disp;
    }
    if let Ok(mut node) = q_wb.single_mut()
        && node.display != wb_disp
    {
        node.display = wb_disp;
    }
}

/// Persists `project.hson` (dragged node graph positions & metadata) and `temp/workspace.hson`
/// after a short idle debounce so dragging nodes never thrashes disk I/O.
fn persist_editor_metadata_debounced(
    time: Res<Time>,
    view_mode: Res<AppViewMode>,
    layout: Res<EditorLayoutState>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut project: ResMut<EditorProject>,
    mut dirty_since: Local<Option<f32>>,
) {
    if *view_mode != AppViewMode::Workbench {
        *dirty_since = None;
        return;
    }
    if !project.session_dirty {
        *dirty_since = None;
        return;
    }
    let now = time.elapsed_secs();
    // Wait until any active mouse drag finishes before flushing to disk.
    if layout.active_drag.is_some() || mouse_buttons.pressed(MouseButton::Left) {
        *dirty_since = Some(now);
        return;
    }
    let start = *dirty_since.get_or_insert(now);
    if now - start >= 0.35 {
        project.persist_session_only(
            layout.left_width,
            layout.right_width,
            layout.viewport_ratio,
        );
        *dirty_since = None;
    }
}

/// Debounces unsaved in-memory edits by 2.0 seconds and ships a lightweight snapshot to the
/// background `AsyncDraftWorker` thread to write atomically into `temp/drafts/` (zero UI-thread I/O).
fn tick_async_draft_autosave(
    view_mode: Res<AppViewMode>,
    time: Res<Time>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    project: Res<EditorProject>,
    worker: Res<DraftAutosaveWorkerRes>,
    mut last_seen_rev: Local<u64>,
    mut last_flushed_rev: Local<u64>,
    mut dirty_since: Local<Option<f32>>,
) {
    if *view_mode != AppViewMode::Workbench {
        *dirty_since = None;
        return;
    }
    let rev = project.draft_revision;
    let now = time.elapsed_secs();
    if rev != *last_seen_rev {
        *last_seen_rev = rev;
        *dirty_since = Some(now);
    }
    if *last_flushed_rev == rev {
        *dirty_since = None;
        return;
    }
    if mouse_buttons.pressed(MouseButton::Left) {
        *dirty_since = Some(now);
        return;
    }
    let start = *dirty_since.get_or_insert(now);
    if now - start >= 2.0 {
        let drafts_dir = project.structure.drafts_dir();
        if project.has_unsaved_changes() {
            let snapshot = project.build_draft_snapshot();
            worker.0.enqueue_write(drafts_dir, snapshot);
        } else {
            worker.0.enqueue_clear(drafts_dir);
        }
        *last_flushed_rev = rev;
        *dirty_since = None;
    }
}

fn on_restore_drafts_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.apply_recovered_drafts();
}

fn on_discard_drafts_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.discard_recovered_drafts();
}

fn sync_draft_recovery_banner(
    project: Res<EditorProject>,
    mut q_banner: Query<&mut Node, With<DraftRecoveryBanner>>,
    mut q_label: Query<&mut Text, With<DraftRecoveryLabel>>,
) {
    let Ok(mut style) = q_banner.single_mut() else {
        return;
    };
    if let Some(snap) = &project.pending_recovery_drafts {
        if style.display != Display::Flex {
            style.display = Display::Flex;
        }
        if let Ok(mut label) = q_label.single_mut() {
            let count = snap.change_count();
            let desired = format!(
                "Recovered {count} unsaved change(s) from temp/drafts/ — restore them or discard?"
            );
            if label.0 != desired {
                label.0 = desired;
            }
        }
    } else if style.display != Display::None {
        style.display = Display::None;
    }
}

fn on_leave_cancel_clicked(_: On<Activate>, mut guard: ResMut<UnsavedLeaveGuard>) {
    guard.pending_return_to_hub = false;
}

fn on_leave_discard_clicked(
    _: On<Activate>,
    mut guard: ResMut<UnsavedLeaveGuard>,
    mut project: ResMut<EditorProject>,
    worker: Res<DraftAutosaveWorkerRes>,
    mut return_hub: MessageWriter<ReturnToHubRequest>,
) {
    guard.pending_return_to_hub = false;
    worker.0.enqueue_clear(project.structure.drafts_dir());
    project.pending_deletes.clear();
    project.metadata_dirty = false;
    for doc in project.documents.values_mut() {
        doc.dirty = false;
    }
    return_hub.write(ReturnToHubRequest);
}

fn on_leave_save_clicked(
    _: On<Activate>,
    layout: Res<EditorLayoutState>,
    mut guard: ResMut<UnsavedLeaveGuard>,
    mut project: ResMut<EditorProject>,
    mut return_hub: MessageWriter<ReturnToHubRequest>,
) {
    if let Err(err) = project.save_all_dirty() {
        project.log_error(err);
        project.bump();
        guard.pending_return_to_hub = false;
        return;
    }
    project.persist_metadata_and_session(
        layout.left_width,
        layout.right_width,
        layout.viewport_ratio,
    );
    guard.pending_return_to_hub = false;
    return_hub.write(ReturnToHubRequest);
}

fn sync_unsaved_leave_modal(
    guard: Res<UnsavedLeaveGuard>,
    project: Res<EditorProject>,
    mut q_modal: Query<&mut Node, With<UnsavedLeaveModal>>,
    mut q_summary: Query<&mut Text, With<UnsavedLeaveSummary>>,
) {
    let Ok(mut style) = q_modal.single_mut() else {
        return;
    };
    let desired = if guard.pending_return_to_hub {
        Display::Flex
    } else {
        Display::None
    };
    if style.display != desired {
        style.display = desired;
    }
    if guard.pending_return_to_hub
        && let Ok(mut text) = q_summary.single_mut()
    {
        let n = project.unsaved_change_count();
        let next = format!(
            "You have {n} unsaved change(s) in memory. Save them into project/ before returning to Projects?"
        );
        if text.0 != next {
            text.0 = next;
        }
    }
}

/// Ensures any Bevy Feathers popup/dialog spawned at UI root gets `UiTargetCamera`
/// targeting the currently active editor OS window instead of Hiraku's offscreen `IsDefaultUiCamera`.
fn attach_editor_ui_camera(
    editor_camera: Option<Res<EditorCamera>>,
    multi: Res<MultiWindowManager>,
    windows: Query<(Entity, &Window)>,
    popups: Query<
        Entity,
        (
            Or<(
                Added<FeathersMenuPopup>,
                Added<FeathersDialog>,
                Added<FeathersFloatingDialog>,
            )>,
            Without<UiTargetCamera>,
        ),
    >,
    mut commands: Commands,
) {
    let Some(camera) = editor_camera else {
        return;
    };
    let target_cam = multi.active_camera(&windows, camera.0);
    for entity in &popups {
        commands.entity(entity).insert(UiTargetCamera(target_cam));
    }
}

/// Appends `FontSource::system_ui()` as a fallback on every Editor UI `TextFont` across the
/// primary window and all popped-out secondary OS windows so Latin text keeps Bevy Feathers'
/// FiraSans/FiraMono while CJK script text renders crisply.
/// Skips `LucideIconGlyph` entities so Private Use Area icon codepoints stay strictly on Lucide.
/// Disabled on `wasm32` where `system_font_discovery` is unavailable.
#[cfg(not(target_arch = "wasm32"))]
fn attach_editor_cjk_fallback_fonts(
    editor_camera: Option<Res<EditorCamera>>,
    multi: Res<MultiWindowManager>,
    mut fonts: Query<
        (&ComputedUiTargetCamera, &mut TextFont),
        (
            Or<(Changed<TextFont>, Changed<ComputedUiTargetCamera>)>,
            Without<LucideIconGlyph>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(camera) = editor_camera else {
        return;
    };
    let mut updated = false;
    for (target_cam, mut text_font) in &mut fonts {
        if !multi.is_editor_camera(target_cam.get(), camera.0) {
            continue;
        }
        if matches!(text_font.font, FontSource::Handle(_)) {
            let primary = std::mem::take(&mut text_font.font);
            text_font.font = FontSource::List(vec![primary, FontSource::system_ui()]);
            updated = true;
        }
    }
    if updated {
        redraw.write(RequestRedraw);
    }
}

fn update_hover_tooltip(
    editor_camera: Option<Res<EditorCamera>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    tooltips: Query<(&Tooltip, Option<&ComputedUiTargetCamera>)>,
    panel_win: PanelWindowQuery,
    mut q_overlay: Query<(&mut Node, &mut UiTargetCamera), With<FloatingTooltipOverlay>>,
    mut q_label: Query<&mut Text, With<FloatingTooltipLabel>>,
) {
    let Some(primary_cam) = editor_camera.map(|c| c.0) else {
        return;
    };
    let Ok((mut node, mut overlay_cam)) = q_overlay.single_mut() else {
        return;
    };
    let hovered_tip = hover_map.values().find_map(|map| {
        map.keys().find_map(|&ent| {
            if let Ok((tip, cam)) = tooltips.get(ent) {
                return Some((tip.0, cam.and_then(|c| c.get())));
            }
            parents.iter_ancestors(ent).find_map(|anc| {
                tooltips
                    .get(anc)
                    .ok()
                    .map(|(t, cam)| (t.0, cam.and_then(|c| c.get())))
            })
        })
    });

    let Some((tip_text, hovered_cam)) = hovered_tip else {
        if node.display != Display::None {
            node.display = Display::None;
        }
        return;
    };
    let target_cam = hovered_cam.unwrap_or(primary_cam);
    if overlay_cam.0 != target_cam {
        overlay_cam.0 = target_cam;
    }
    let Some(window) = panel_win.window_for_camera(Some(target_cam), primary_cam) else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };

    if let Ok(mut label) = q_label.single_mut()
        && label.0 != tip_text
    {
        label.0 = tip_text.to_string();
    }

    let approx_w = (tip_text.len() as f32) * 6.5 + 16.0;
    let x = (cursor.x + 12.0).min((window.width() - approx_w - 8.0).max(8.0));
    let y = if cursor.y + 34.0 > window.height() {
        (cursor.y - 28.0).max(8.0)
    } else {
        cursor.y + 18.0
    };
    let dl = px(x);
    let dt = px(y);
    if node.display != Display::Flex {
        node.display = Display::Flex;
    }
    if node.left != dl {
        node.left = dl;
    }
    if node.top != dt {
        node.top = dt;
    }
}
