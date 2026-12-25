//! Top-level 3-column IDE layout constructed with Bevy 0.20 `bsn!` and `bevy_feathers`.
//!
//! Includes resizable split handles (inspired by `jackdaw_panels::split`), layout presets,
//! and automatic `UiTargetCamera` routing so Feathers popups/dialogs render on the editor's
//! primary window camera instead of Hiraku's offscreen `IsDefaultUiCamera`.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use bevy::{
    camera::visibility::RenderLayers,
    feathers::{
        constants::{fonts, size},
        controls::{FeathersDialog, FeathersFloatingDialog, FeathersMenuPopup},
    },
    input_focus::tab_navigation::TabGroup,
    math::FloatOrd,
    picking::{cursor::EntityCursor, events::PointerClick, hover::HoverMap},
    prelude::*,
    text::FontSourceTemplate,
    ui_widgets::Activate,
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};
use hiraku_petals::{
    PetalsButton, PetalsButtonVariant, SurfaceToken, WidgetStyle, petals_caption,
};

#[cfg(not(target_arch = "wasm32"))]
use bevy::{
    text::FontSource,
    winit::{EventLoopProxyWrapper, WinitUserEvent},
};

#[cfg(not(target_arch = "wasm32"))]
use crate::icons::LucideIconGlyph;
use crate::icons::{self, Icon};
use crate::model::{AsyncDraftWorker, EditorProject};
use crate::theme::colors;
use crate::ui::{
    about_window, asset_browser, autocomplete, character_preview, command_list, file_dialog,
    inspector, log_window,
    multi_window::{
        DetachPanelButton, DetachablePanel, DetachedTabPlaceholder, DialogOpenUpdateSet,
        MultiWindowManager, PanelWindowQuery, on_dock_panel_clicked,
    },
    node_graph, project_settings_panel, quick_jump, script_editor,
    start_screen::{self, AppViewMode, HubRootNode, ReturnToHubRequest},
    toolbar, ui_editor, viewport,
    widgets::{
        DialogCloseReason, DialogCloseRequested, DialogHost, DialogShell, sync_dialog_shells,
    },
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
    Script,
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
pub struct WorkbenchScriptBody;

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

/// Unified hover delay before any editor tooltip becomes visible.
pub const TOOLTIP_HOVER_DELAY: Duration = Duration::from_secs(1);

/// Lightweight hover tooltip attached to icon-only buttons and widgets.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Tooltip(pub &'static str);

#[derive(Component, Default, Clone, Copy)]
struct FloatingTooltipOverlay;

#[derive(Component, Default, Clone, Copy)]
struct FloatingTooltipLabel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HoveredTooltipTarget {
    entity: Entity,
    text: &'static str,
    started_at: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TooltipDelayDecision {
    /// Hide the tooltip immediately (nothing hovered, cursor missing, or pointer held).
    Hide,
    /// Hovering a valid tooltip widget; keep hidden until `TOOLTIP_HOVER_DELAY` elapses.
    Waiting { remaining: Duration },
    /// Dwell delay has elapsed; show the tooltip overlay.
    Show,
}

/// Tracks the currently hovered `Tooltip` target and its real-time dwell start so all
/// tooltips across the editor consistently wait [`TOOLTIP_HOVER_DELAY`] (1.0s) before appearing.
#[derive(Resource, Default, Debug)]
struct TooltipHoverState {
    active: Option<HoveredTooltipTarget>,
}

impl TooltipHoverState {
    fn update(
        &mut self,
        hovered: Option<(Entity, &'static str)>,
        now: Duration,
        pointer_pressed: bool,
        pointer_clicked: bool,
    ) -> TooltipDelayDecision {
        if pointer_pressed {
            self.active = None;
            return TooltipDelayDecision::Hide;
        }

        let Some((entity, text)) = hovered.filter(|(_, text)| !text.is_empty()) else {
            self.active = None;
            return TooltipDelayDecision::Hide;
        };

        if pointer_clicked {
            self.active = Some(HoveredTooltipTarget {
                entity,
                text,
                started_at: now,
            });
            return TooltipDelayDecision::Waiting {
                remaining: TOOLTIP_HOVER_DELAY,
            };
        }

        match self.active {
            Some(current) if current.entity == entity && current.text == text => {
                let elapsed = now.saturating_sub(current.started_at);
                if elapsed >= TOOLTIP_HOVER_DELAY {
                    TooltipDelayDecision::Show
                } else {
                    TooltipDelayDecision::Waiting {
                        remaining: TOOLTIP_HOVER_DELAY - elapsed,
                    }
                }
            }
            _ => {
                self.active = Some(HoveredTooltipTarget {
                    entity,
                    text,
                    started_at: now,
                });
                TooltipDelayDecision::Waiting {
                    remaining: TOOLTIP_HOVER_DELAY,
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct TooltipWakeThread {
    shared: Arc<(Mutex<Option<std::time::Instant>>, Condvar)>,
    armed_until: Option<std::time::Instant>,
}

#[cfg(not(target_arch = "wasm32"))]
impl TooltipWakeThread {
    fn get_or_spawn<'a>(
        slot: &'a mut Option<Self>,
        proxy: &EventLoopProxyWrapper,
    ) -> &'a mut Self {
        slot.get_or_insert_with(|| {
            let shared: Arc<(Mutex<Option<std::time::Instant>>, Condvar)> =
                Arc::new((Mutex::new(None), Condvar::new()));
            let bg_shared = Arc::clone(&shared);
            let bg_proxy = (**proxy).clone();
            let _ = std::thread::Builder::new()
                .name("hiraku-editor-tooltip-waker".into())
                .spawn(move || {
                    let (lock, cvar) = &*bg_shared;
                    let mut guard = match lock.lock() {
                        Ok(g) => g,
                        Err(e) => e.into_inner(),
                    };
                    loop {
                        let Some(deadline) = *guard else {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(e) => e.into_inner(),
                            };
                            continue;
                        };
                        let now = std::time::Instant::now();
                        if now >= deadline {
                            *guard = None;
                            drop(guard);
                            let _ = bg_proxy.send_event(WinitUserEvent::WakeUp);
                            guard = match lock.lock() {
                                Ok(g) => g,
                                Err(e) => e.into_inner(),
                            };
                        } else {
                            let wait = deadline.saturating_duration_since(now);
                            let (next_guard, _) = match cvar.wait_timeout(guard, wait) {
                                Ok(res) => res,
                                Err(e) => e.into_inner(),
                            };
                            guard = next_guard;
                        }
                    }
                });
            Self {
                shared,
                armed_until: None,
            }
        })
    }

    fn schedule(&mut self, remaining: Duration) {
        let now = std::time::Instant::now();
        // Add a 2ms cushion so `Time<Real>` reliably reaches `>= TOOLTIP_HOVER_DELAY` on wakeup.
        let target = now + remaining + Duration::from_millis(2);
        if let Some(prev) = self.armed_until
            && now < prev
        {
            let diff = prev
                .saturating_duration_since(target)
                .max(target.saturating_duration_since(prev));
            if diff <= Duration::from_millis(16) {
                return;
            }
        }
        self.armed_until = Some(target);
        let (lock, cvar) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        *guard = Some(target);
        cvar.notify_one();
    }

    fn cancel(&mut self) {
        if self.armed_until.take().is_none() {
            return;
        }
        let (lock, cvar) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        if guard.take().is_some() {
            cvar.notify_one();
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
struct DraftRecoveryBanner;

#[derive(Component, Default, Clone, Copy)]
struct DraftRecoveryLabel;

#[derive(Component, Default, Clone, Copy)]
struct UnsavedLeaveModal;

const UNSAVED_LEAVE_DIALOG_SHELL: DialogShell = DialogShell {
    host: DialogHost::InWindow,
    open: false,
    close_on_backdrop: true,
    close_on_escape: true,
};

#[derive(Component, Default, Clone, Copy)]
struct UnsavedLeaveSummary;

/// Background non-blocking worker writing debounced `temp/drafts/` snapshots off the UI thread.
#[derive(Resource, Default)]
pub struct DraftAutosaveWorkerRes(pub AsyncDraftWorker);

/// Destination the user attempted to navigate to while the Workbench held unsaved changes.
#[derive(Clone, Debug)]
pub enum PendingLeaveDestination {
    /// Return to the Hiraku Hub start screen (replaces the project with the silent standby).
    ReturnToHub,
    /// Replace the active project with another project directory.
    OpenProject(start_screen::OpenProjectRequest),
}

/// Tracks the pending Save / Discard / Cancel decision when the user attempts to leave the
/// Workbench (Back to Projects, Open Project Directory, or any other project replacement) with
/// unsaved `.hks` / `.hson` edits. The requested destination is retained until saving succeeds
/// or the user explicitly discards the changes.
#[derive(Resource, Default)]
pub struct UnsavedLeaveGuard {
    pub pending: Option<PendingLeaveDestination>,
    /// Last failed save attempt (shown in the prompt; the prompt stays open and nothing is lost).
    pub last_error: Option<String>,
}

impl UnsavedLeaveGuard {
    pub fn is_open(&self) -> bool {
        self.pending.is_some()
    }

    pub fn open_for(&mut self, destination: PendingLeaveDestination) {
        self.pending = Some(destination);
        self.last_error = None;
    }

    pub fn cancel(&mut self) {
        self.pending = None;
        self.last_error = None;
    }
}

/// Flushes debounced `.hks` typing and dirty `.hson` buffers into `EditorProject`, then reports
/// whether the project or any editor buffer still holds unsaved changes.
pub fn flush_and_detect_unsaved_changes(
    project: &mut EditorProject,
    script_editor: Option<&mut script_editor::ScriptEditorState>,
) -> bool {
    let mut dirty_buffers = false;
    if let Some(se) = script_editor {
        se.flush_pending_edits(project);
        if let Err(err) = se.flush_dirty_hson_to_project(project) {
            project.log_error(err);
            project.bump();
        }
        dirty_buffers = se.has_dirty_hson_buffers();
    }
    project.has_unsaved_changes() || dirty_buffers
}

/// Routes a project replacement through the unsaved-change guard.
///
/// Returns `Some(destination)` when navigation may proceed immediately (nothing unsaved);
/// otherwise opens the Save / Discard / Cancel prompt retaining `destination` and returns `None`.
pub fn guard_workbench_leave(
    project: &mut EditorProject,
    script_editor: Option<&mut script_editor::ScriptEditorState>,
    guard: &mut UnsavedLeaveGuard,
    destination: PendingLeaveDestination,
) -> Option<PendingLeaveDestination> {
    if flush_and_detect_unsaved_changes(project, script_editor) {
        guard.open_for(destination);
        None
    } else {
        Some(destination)
    }
}

/// Emits the navigation message for an authorized leave destination.
pub fn dispatch_leave_destination(
    destination: PendingLeaveDestination,
    return_hub: &mut MessageWriter<ReturnToHubRequest>,
    open_project: &mut MessageWriter<start_screen::OpenProjectRequest>,
) {
    match destination {
        PendingLeaveDestination::ReturnToHub => {
            return_hub.write(ReturnToHubRequest);
        }
        PendingLeaveDestination::OpenProject(req) => {
            open_project.write(req);
        }
    }
}

/// **Save**: flushes pending `.hks` / `.hson` typing, saves every dirty document, and returns the
/// retained destination ONLY when everything saved successfully. On failure the prompt stays open,
/// all dirty buffers stay intact, and the error is surfaced (logs drawer + prompt summary).
pub fn perform_leave_save(
    layout: &EditorLayoutState,
    guard: &mut UnsavedLeaveGuard,
    project: &mut EditorProject,
    mut script_editor: Option<&mut script_editor::ScriptEditorState>,
) -> Result<Option<PendingLeaveDestination>, String> {
    let result = (|| -> Result<(), String> {
        if let Some(se) = script_editor.as_deref_mut() {
            se.flush_pending_edits(project);
            se.flush_dirty_hson_to_project(project)?;
            se.save_dirty_hson_buffers(project)?;
        }
        if project.has_unsaved_changes() {
            project.save_all_dirty()?;
        }
        if script_editor
            .as_deref()
            .is_some_and(script_editor::ScriptEditorState::has_dirty_hson_buffers)
        {
            return Err("Some editor buffers still have unsaved changes after saving".to_string());
        }
        Ok(())
    })();
    if let Err(err) = result {
        let msg = format!("Save failed; staying in the current project: {err}");
        project.log_error(msg.clone());
        project.open_logs_drawer();
        project.bump();
        guard.last_error = Some(err.clone());
        return Err(err);
    }
    if let Some(se) = script_editor.as_deref_mut() {
        se.sync_all_hson_saved_state_from_project(project);
    }
    project.persist_metadata_and_session(
        layout.left_width,
        layout.right_width,
        layout.viewport_ratio,
    );
    guard.last_error = None;
    Ok(guard.pending.take())
}

/// **Discard**: explicitly authorized discard of every unsaved change; returns the retained
/// destination so navigation proceeds.
pub fn perform_leave_discard(
    guard: &mut UnsavedLeaveGuard,
    project: &mut EditorProject,
    script_editor: Option<&mut script_editor::ScriptEditorState>,
    worker: Option<&AsyncDraftWorker>,
) -> Option<PendingLeaveDestination> {
    let destination = guard.pending.take();
    guard.last_error = None;
    destination.as_ref()?;
    if let Some(worker) = worker {
        worker.enqueue_clear(project.structure.drafts_dir());
    }
    project.pending_deletes.clear();
    project.metadata_dirty = false;
    for doc in project.documents.values_mut() {
        doc.dirty = false;
    }
    for hdoc in project.hson_documents.values_mut() {
        hdoc.dirty = false;
    }
    if let Some(se) = script_editor {
        se.discard_all_dirty_buffers();
    }
    destination
}

pub struct EditorLayoutPlugin;

impl Plugin for EditorLayoutPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WorkbenchWorkspaceTab>()
            .init_resource::<EditorLayoutState>()
            .init_resource::<DraftAutosaveWorkerRes>()
            .init_resource::<UnsavedLeaveGuard>()
            .init_resource::<TooltipHoverState>()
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
                    update_hover_tooltip,
                ),
            )
            .add_systems(
                Update,
                sync_unsaved_leave_modal
                    .in_set(DialogOpenUpdateSet)
                    .before(sync_dialog_shells),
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
        WidgetStyle::surface(SurfaceToken::Workbench)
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
                        @PetalsButton {
                            @caption: bsn! { @petals_caption("Restore Drafts") },
                            @variant: PetalsButtonVariant::Primary,
                        }
                        on(on_restore_drafts_clicked)
                        --
                        @PetalsButton {
                            @caption: bsn! { @petals_caption("Discard") },
                            @variant: PetalsButtonVariant::Normal,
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
                                @PetalsButton {
                                    @caption: bsn! { @petals_caption("Dock Game Preview") },
                                    @variant: PetalsButtonVariant::Normal,
                                }
                                DetachPanelButton(DetachablePanel::GameViewport)
                                on(on_dock_panel_clicked)
                                --
                                @PetalsButton {
                                    @caption: bsn! { @petals_caption("Dock Story Graph") },
                                    @variant: PetalsButtonVariant::Normal,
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
                // Full-window Script Code Editor workspace tab (visible when WorkbenchWorkspaceTab::Script)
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
                WorkbenchScriptBody
                BackgroundColor({colors::WORKSPACE_BG})
                Children [
                    @script_editor::script_workspace_scene()
                ]
                --
                @log_window::status_bar_scene()
                --
                @character_preview::texture_preview_lightbox_scene()
                --
                @log_window::log_window_overlay_scene()
                --
                @toolbar::build_popover_overlay_scene()
                --
                @toolbar::help_menu_popover_overlay_scene()
                --
                @autocomplete::autocomplete_overlay_scene()
                --
                @inspector::condition_popout_overlay_scene()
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
                ZIndex(120)
                UnsavedLeaveModal
                ~{UNSAVED_LEAVE_DIALOG_SHELL}
                BackgroundColor({Color::srgba(0.03, 0.035, 0.045, 0.68)})
                Pickable::default()
                on(on_unsaved_leave_backdrop_click)
                on(on_unsaved_leave_close_requested)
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
                            @PetalsButton {
                                @caption: bsn! { @petals_caption("Cancel") },
                                @variant: PetalsButtonVariant::Plain,
                            }
                            on(on_leave_cancel_clicked)
                            --
                            @PetalsButton {
                                @caption: bsn! { @petals_caption("Discard & Leave") },
                                @variant: PetalsButtonVariant::Normal,
                            }
                            on(on_leave_discard_clicked)
                            --
                            @PetalsButton {
                                @caption: bsn! { @petals_caption("Save & Leave") },
                                @variant: PetalsButtonVariant::Primary,
                            }
                            on(on_leave_save_clicked)
                        ]
                    ]
                ]
            ]
            --
            // Global in-app File & Directory Dialog (shared across Hub & Workbench)
            @file_dialog::file_dialog_overlay_scene()
            --
            // Global Preferences window (Editor & Project Settings; detached to OS window on desktop)
            @project_settings_panel::project_settings_overlay_scene()
            --
            // Global About window (detached to OS window on desktop)
            @about_window::about_window_overlay_scene()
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
            @PetalsButton {
                @caption: bsn! { @petals_caption("Dock Back Here") },
                @variant: PetalsButtonVariant::Primary,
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
    let maximized = !vp_detached && layout.viewport_maximized;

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
        let d = if vp_detached {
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
                if maximized || vp_detached || graph_detached {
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

#[allow(clippy::type_complexity)]
fn sync_workspace_tab_visibility(
    view_mode: Res<AppViewMode>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut q_story: Query<
        &mut Node,
        (
            With<WorkbenchStoryBody>,
            Without<WorkbenchCharactersBody>,
            Without<WorkbenchUiBody>,
            Without<WorkbenchScriptBody>,
        ),
    >,
    mut q_chars: Query<
        &mut Node,
        (
            With<WorkbenchCharactersBody>,
            Without<WorkbenchStoryBody>,
            Without<WorkbenchUiBody>,
            Without<WorkbenchScriptBody>,
        ),
    >,
    mut q_ui: Query<
        &mut Node,
        (
            With<WorkbenchUiBody>,
            Without<WorkbenchStoryBody>,
            Without<WorkbenchCharactersBody>,
            Without<WorkbenchScriptBody>,
        ),
    >,
    mut q_script: Query<
        &mut Node,
        (
            With<WorkbenchScriptBody>,
            Without<WorkbenchStoryBody>,
            Without<WorkbenchCharactersBody>,
            Without<WorkbenchUiBody>,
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
    let script_disp = if *workspace_tab == WorkbenchWorkspaceTab::Script {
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
    if let Ok(mut node) = q_script.single_mut()
        && node.display != script_disp
    {
        node.display = script_disp;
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

fn on_unsaved_leave_backdrop_click(
    mut ev: On<PointerClick>,
    dialogs: Query<&DialogShell, With<UnsavedLeaveModal>>,
    mut commands: Commands,
) {
    ev.propagate(false);
    if ev.original_event_target() == ev.entity
        && dialogs
            .get(ev.entity)
            .is_ok_and(|s| s.open && s.close_on_backdrop)
    {
        commands.trigger(DialogCloseRequested {
            entity: ev.entity,
            reason: DialogCloseReason::BackdropClick,
        });
    }
}

fn on_unsaved_leave_close_requested(
    _: On<DialogCloseRequested>,
    mut guard: ResMut<UnsavedLeaveGuard>,
    mut q_modal: Query<&mut DialogShell, With<UnsavedLeaveModal>>,
) {
    guard.cancel();
    for mut shell in &mut q_modal {
        shell.open = false;
    }
}

pub(crate) fn on_leave_cancel_clicked(_: On<Activate>, mut guard: ResMut<UnsavedLeaveGuard>) {
    guard.cancel();
}

pub(crate) fn on_leave_discard_clicked(
    _: On<Activate>,
    mut guard: ResMut<UnsavedLeaveGuard>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<crate::ui::script_editor::ScriptEditorState>>,
    worker: Option<Res<DraftAutosaveWorkerRes>>,
    mut return_hub: MessageWriter<ReturnToHubRequest>,
    mut open_project: MessageWriter<start_screen::OpenProjectRequest>,
) {
    if let Some(destination) = perform_leave_discard(
        &mut guard,
        &mut project,
        script_editor.as_deref_mut(),
        worker.as_deref().map(|w| &w.0),
    ) {
        dispatch_leave_destination(destination, &mut return_hub, &mut open_project);
    }
}

pub(crate) fn on_leave_save_clicked(
    _: On<Activate>,
    layout: Res<EditorLayoutState>,
    mut guard: ResMut<UnsavedLeaveGuard>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<crate::ui::script_editor::ScriptEditorState>>,
    mut return_hub: MessageWriter<ReturnToHubRequest>,
    mut open_project: MessageWriter<start_screen::OpenProjectRequest>,
) {
    if let Ok(Some(destination)) =
        perform_leave_save(&layout, &mut guard, &mut project, script_editor.as_deref_mut())
    {
        dispatch_leave_destination(destination, &mut return_hub, &mut open_project);
    }
}

fn sync_unsaved_leave_modal(
    guard: Res<UnsavedLeaveGuard>,
    project: Res<EditorProject>,
    mut q_modal: Query<&mut DialogShell, With<UnsavedLeaveModal>>,
    mut q_summary: Query<&mut Text, With<UnsavedLeaveSummary>>,
) {
    let Ok(mut shell) = q_modal.single_mut() else {
        return;
    };
    if shell.open != guard.is_open() {
        shell.open = guard.is_open();
    }
    if let Some(destination) = guard.pending.as_ref()
        && let Ok(mut text) = q_summary.single_mut()
    {
        let n = project.unsaved_change_count();
        let where_to = match destination {
            PendingLeaveDestination::ReturnToHub => "returning to Projects".to_string(),
            PendingLeaveDestination::OpenProject(req) => {
                format!("opening {}", req.dir.display())
            }
        };
        let mut next = format!(
            "You have {n} unsaved change(s) in memory. Save them into project/ before {where_to}?"
        );
        if let Some(err) = guard.last_error.as_deref() {
            next.push_str(&format!("\n\nSave failed: {err}"));
        }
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

#[allow(clippy::too_many_arguments)]
fn update_hover_tooltip(
    editor_camera: Option<Res<EditorCamera>>,
    time: Res<Time<Real>>,
    mouse_buttons: Option<Res<ButtonInput<MouseButton>>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    tooltips: Query<(&Tooltip, Option<&ComputedUiTargetCamera>)>,
    panel_win: PanelWindowQuery,
    mut tooltip_state: ResMut<TooltipHoverState>,
    mut q_overlay: Query<(&mut Node, &mut UiTargetCamera), With<FloatingTooltipOverlay>>,
    mut q_label: Query<&mut Text, With<FloatingTooltipLabel>>,
    mut redraw: MessageWriter<RequestRedraw>,
    #[cfg(not(target_arch = "wasm32"))] proxy: Option<Res<EventLoopProxyWrapper>>,
    #[cfg(not(target_arch = "wasm32"))] mut wake_thread: Local<Option<TooltipWakeThread>>,
) {
    let Some(primary_cam) = editor_camera.map(|c| c.0) else {
        return;
    };
    let Ok((mut node, mut overlay_cam)) = q_overlay.single_mut() else {
        return;
    };

    // Deterministically pick the frontmost hovered tooltip (smallest hit depth, then closest
    // ancestor distance, then Entity tiebreaker) so nested tooltips never flicker across frames.
    let mut best_tip: Option<((FloatOrd, usize, Entity), Entity, &'static str, Option<Entity>)> =
        None;
    for map in hover_map.values() {
        for (&ent, hit) in map {
            let resolved = if let Ok((tip, cam)) = tooltips.get(ent) {
                Some((0usize, ent, tip.0, cam.and_then(|c| c.get())))
            } else {
                parents.iter_ancestors(ent).enumerate().find_map(|(idx, anc)| {
                    tooltips
                        .get(anc)
                        .ok()
                        .map(|(tip, cam)| (idx + 1, anc, tip.0, cam.and_then(|c| c.get())))
                })
            };
            if let Some((anc_steps, tip_entity, tip_text, cam)) = resolved {
                let key = (FloatOrd(hit.depth), anc_steps, tip_entity);
                if best_tip.is_none_or(|(best_key, _, _, _)| key < best_key) {
                    best_tip = Some((key, tip_entity, tip_text, cam));
                }
            }
        }
    }

    let resolved_hover = best_tip.and_then(|(_, tip_entity, tip_text, hovered_cam)| {
        let target_cam = hovered_cam.unwrap_or(primary_cam);
        let window = panel_win.window_for_camera(Some(target_cam), primary_cam)?;
        let cursor = window.cursor_position()?;
        Some((
            tip_entity,
            tip_text,
            target_cam,
            cursor,
            window.width(),
            window.height(),
        ))
    });

    let pointer_pressed = mouse_buttons
        .as_ref()
        .is_some_and(|m| m.get_pressed().next().is_some());
    let pointer_clicked = mouse_buttons.as_ref().is_some_and(|m| {
        m.get_just_pressed().next().is_some() || m.get_just_released().next().is_some()
    });

    let decision = tooltip_state.update(
        resolved_hover.map(|(ent, text, _, _, _, _)| (ent, text)),
        time.elapsed(),
        pointer_pressed,
        pointer_clicked,
    );

    match decision {
        TooltipDelayDecision::Hide => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(waker) = wake_thread.as_mut() {
                waker.cancel();
            }
            if node.display != Display::None {
                node.display = Display::None;
                redraw.write(RequestRedraw);
            }
        }
        TooltipDelayDecision::Waiting { remaining } => {
            if node.display != Display::None {
                node.display = Display::None;
                redraw.write(RequestRedraw);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(proxy) = proxy.as_deref() {
                TooltipWakeThread::get_or_spawn(&mut wake_thread, proxy).schedule(remaining);
            }
            #[cfg(target_arch = "wasm32")]
            let _ = remaining;
        }
        TooltipDelayDecision::Show => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(waker) = wake_thread.as_mut() {
                waker.cancel();
            }
            let Some((_, tip_text, target_cam, cursor, win_w, win_h)) = resolved_hover else {
                if node.display != Display::None {
                    node.display = Display::None;
                    redraw.write(RequestRedraw);
                }
                return;
            };

            let mut changed = false;
            if overlay_cam.0 != target_cam {
                overlay_cam.0 = target_cam;
                changed = true;
            }
            if let Ok(mut label) = q_label.single_mut()
                && label.0 != tip_text
            {
                label.0 = tip_text.to_string();
                changed = true;
            }

            let approx_w = (tip_text.len() as f32) * 6.5 + 16.0;
            let x = (cursor.x + 12.0).min((win_w - approx_w - 8.0).max(8.0));
            let y = if cursor.y + 34.0 > win_h {
                (cursor.y - 28.0).max(8.0)
            } else {
                cursor.y + 18.0
            };
            let dl = px(x);
            let dt = px(y);
            if node.display != Display::Flex {
                node.display = Display::Flex;
                changed = true;
            }
            if node.left != dl {
                node.left = dl;
                changed = true;
            }
            if node.top != dt {
                node.top = dt;
                changed = true;
            }
            if changed {
                redraw.write(RequestRedraw);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::picking::{backend::HitData, pointer::PointerId};

    fn setup_tooltip_test_app() -> (App, Entity, Entity, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<HoverMap>()
            .init_resource::<MultiWindowManager>()
            .init_resource::<TooltipHoverState>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, update_hover_tooltip);

        let cam = app.world_mut().spawn_empty().id();
        app.world_mut().insert_resource(EditorCamera(cam));

        let mut win = Window::default();
        win.resolution.set(1280.0, 720.0);
        win.set_cursor_position(Some(Vec2::new(100.0, 100.0)));
        let window_entity = app.world_mut().spawn((win, PrimaryWindow)).id();

        let overlay = app
            .world_mut()
            .spawn((
                Node {
                    display: Display::None,
                    ..default()
                },
                UiTargetCamera(cam),
                FloatingTooltipOverlay,
            ))
            .id();
        let label = app
            .world_mut()
            .spawn((Text::new(""), FloatingTooltipLabel))
            .id();

        (app, cam, window_entity, overlay, label)
    }

    fn set_hover(app: &mut App, cam: Entity, hits: &[(Entity, f32)]) {
        let mut hover_map = app.world_mut().resource_mut::<HoverMap>();
        hover_map.0.clear();
        if !hits.is_empty() {
            let entry = hover_map.0.entry(PointerId::Mouse).or_default();
            for &(entity, depth) in hits {
                entry.insert(entity, HitData::new(cam, depth, None, None));
            }
        }
    }

    fn advance_and_update(app: &mut App, delta: Duration) {
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(delta);
        app.update();
    }

    #[test]
    fn tooltip_waits_full_one_second_before_showing() {
        let (mut app, cam, _win, overlay, label) = setup_tooltip_test_app();
        let btn = app.world_mut().spawn(Tooltip("Save Script")).id();

        set_hover(&mut app, cam, &[(btn, 0.0)]);
        advance_and_update(&mut app, Duration::from_millis(100));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        advance_and_update(&mut app, Duration::from_millis(500));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        advance_and_update(&mut app, Duration::from_millis(499));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        advance_and_update(&mut app, Duration::from_millis(1));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::Flex
        );
        assert_eq!(app.world().get::<Text>(label).unwrap().0, "Save Script");
    }

    #[test]
    fn hovering_away_resets_timer_so_rehover_waits_full_second() {
        let (mut app, cam, _win, overlay, _label) = setup_tooltip_test_app();
        let btn = app.world_mut().spawn(Tooltip("Run Script")).id();

        set_hover(&mut app, cam, &[(btn, 0.0)]);
        advance_and_update(&mut app, Duration::from_millis(100));
        advance_and_update(&mut app, Duration::from_millis(800));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        // Hover away briefly, then return.
        set_hover(&mut app, cam, &[]);
        advance_and_update(&mut app, Duration::from_millis(50));
        set_hover(&mut app, cam, &[(btn, 0.0)]);
        advance_and_update(&mut app, Duration::from_millis(10));

        // 400ms after re-entering (>1.0s since initial hover) must still be hidden.
        advance_and_update(&mut app, Duration::from_millis(400));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        // Full 1.0s after re-entering shows the tooltip.
        advance_and_update(&mut app, Duration::from_millis(600));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::Flex
        );
    }

    #[test]
    fn switching_between_tooltips_hides_stale_tip_and_restarts_one_second_timer() {
        let (mut app, cam, _win, overlay, label) = setup_tooltip_test_app();
        let btn_a = app.world_mut().spawn(Tooltip("Action A")).id();
        let btn_b = app.world_mut().spawn(Tooltip("Action B")).id();

        set_hover(&mut app, cam, &[(btn_a, 0.0)]);
        advance_and_update(&mut app, Duration::from_millis(10));
        advance_and_update(&mut app, TOOLTIP_HOVER_DELAY);
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::Flex
        );
        assert_eq!(app.world().get::<Text>(label).unwrap().0, "Action A");

        // Move directly from A to B with zero gap frames.
        set_hover(&mut app, cam, &[(btn_b, 0.0)]);
        advance_and_update(&mut app, Duration::from_millis(16));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        advance_and_update(&mut app, Duration::from_millis(999));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        advance_and_update(&mut app, Duration::from_millis(1));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::Flex
        );
        assert_eq!(app.world().get::<Text>(label).unwrap().0, "Action B");
    }

    #[test]
    fn clicking_hides_tooltip_and_resets_delay_timer() {
        let (mut app, cam, _win, overlay, _label) = setup_tooltip_test_app();
        let btn = app.world_mut().spawn(Tooltip("Build Project")).id();

        // Hover 700ms, then press and release mouse button.
        set_hover(&mut app, cam, &[(btn, 0.0)]);
        advance_and_update(&mut app, Duration::from_millis(10));
        advance_and_update(&mut app, Duration::from_millis(700));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        advance_and_update(&mut app, Duration::from_millis(50));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        {
            let mut buttons = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            buttons.clear_just_pressed(MouseButton::Left);
            buttons.release(MouseButton::Left);
        }
        advance_and_update(&mut app, Duration::from_millis(50));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear_just_released(MouseButton::Left);

        // 500ms after click release (1.3s since initial hover) must still stay hidden.
        advance_and_update(&mut app, Duration::from_millis(500));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        // Full 1.0s after click release displays the tooltip.
        advance_and_update(&mut app, Duration::from_millis(500));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::Flex
        );

        // Clicking while visible immediately dismisses the tooltip.
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        advance_and_update(&mut app, Duration::from_millis(16));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );
    }

    #[test]
    fn nested_tooltips_pick_frontmost_and_cursor_exit_resets_timer() {
        let (mut app, cam, win_entity, overlay, label) = setup_tooltip_test_app();
        let outer = app.world_mut().spawn(Tooltip("Outer Row")).id();
        let inner = app
            .world_mut()
            .spawn((Tooltip("Inner Handle"), ChildOf(outer)))
            .id();

        set_hover(&mut app, cam, &[(outer, 2.0), (inner, 1.0)]);
        advance_and_update(&mut app, Duration::from_millis(10));
        advance_and_update(&mut app, TOOLTIP_HOVER_DELAY);
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::Flex
        );
        assert_eq!(app.world().get::<Text>(label).unwrap().0, "Inner Handle");

        // Cursor leaves the OS window -> immediately hides and resets state.
        app.world_mut()
            .get_mut::<Window>(win_entity)
            .unwrap()
            .set_cursor_position(None);
        advance_and_update(&mut app, Duration::from_millis(16));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );

        // Cursor re-enters window over the same target -> must wait a full 1.0s again.
        app.world_mut()
            .get_mut::<Window>(win_entity)
            .unwrap()
            .set_cursor_position(Some(Vec2::new(100.0, 100.0)));
        advance_and_update(&mut app, Duration::from_millis(16));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );
        advance_and_update(&mut app, Duration::from_millis(999));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::None
        );
        advance_and_update(&mut app, Duration::from_millis(1));
        assert_eq!(
            app.world().get::<Node>(overlay).unwrap().display,
            Display::Flex
        );
    }

    #[test]
    fn unsaved_leave_modal_uses_dialog_shell_and_yields_escape_to_overlay_stack() {
        use crate::ui::widgets::{
            EditorWidgetsPlugin, OverlayStack, PopoverPlacement, spawn_anchored_popover,
        };

        let mut app = App::new();
        app.add_plugins((EditorWidgetsPlugin,))
            .insert_resource(EditorProject::load_embedded_demo())
            .init_resource::<UnsavedLeaveGuard>()
            .init_resource::<ButtonInput<KeyCode>>()
            .add_systems(
                Update,
                sync_unsaved_leave_modal
                    .in_set(DialogOpenUpdateSet)
                    .before(sync_dialog_shells),
            );

        let modal = app
            .world_mut()
            .spawn((
                Node {
                    display: Display::None,
                    ..default()
                },
                ZIndex(120),
                UnsavedLeaveModal,
                UNSAVED_LEAVE_DIALOG_SHELL,
            ))
            .observe(on_unsaved_leave_backdrop_click)
            .observe(on_unsaved_leave_close_requested)
            .id();
        app.world_mut()
            .spawn((Text::new(""), UnsavedLeaveSummary, ChildOf(modal)));

        // Opening the guard syncs DialogShell.open and Display::Flex on the same frame.
        app.world_mut()
            .resource_mut::<UnsavedLeaveGuard>()
            .open_for(PendingLeaveDestination::ReturnToHub);
        app.update();
        assert_eq!(
            app.world().get::<DialogShell>(modal).map(|s| s.open),
            Some(true)
        );
        assert_eq!(
            app.world().get::<Node>(modal).map(|n| n.display),
            Some(Display::Flex)
        );

        // Push a popover onto OverlayStack: first Escape dismisses ONLY the popover.
        let overlay = spawn_anchored_popover(
            app.world_mut(),
            modal,
            Vec2::new(140.0, 60.0),
            PopoverPlacement::BottomStart,
            4.0,
        );
        assert_eq!(app.world().resource::<OverlayStack>().top(), Some(overlay.root));

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::Escape);
            keys.release(KeyCode::Escape);
        }
        assert!(
            app.world().get_entity(overlay.root).is_err(),
            "First Escape must dismiss topmost OverlayStack entry"
        );
        assert!(
            app.world().resource::<UnsavedLeaveGuard>().is_open(),
            "UnsavedLeaveModal must stay open when Escape was consumed by OverlayStack"
        );
        assert_eq!(
            app.world().get::<Node>(modal).map(|n| n.display),
            Some(Display::Flex)
        );

        // Second Escape reaches UnsavedLeaveModal's DialogShell and cancels leaving.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        assert!(!app.world().resource::<UnsavedLeaveGuard>().is_open());
        assert_eq!(
            app.world().get::<Node>(modal).map(|n| n.display),
            Some(Display::None)
        );
    }
}
