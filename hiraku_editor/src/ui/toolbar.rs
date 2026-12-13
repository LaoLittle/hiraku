//! Top IDE toolbar built with Bevy 0.20 `bsn!`, official `bevy_feathers` controls,
//! and Lucide icons.
//!
//! Blender-style workspace top bar:
//! - Left: Hub Home, Project switcher, Workspace Tabs (`Story` | `Characters`), and Search filter
//! - Right: Right-aligned Playback Transport (`Play/Pause`, `Step`, `Run File`, `Restart`),
//!   followed by `Undo`, `Redo`, `Save`, `Check`, `Layout`, `Log`, and OS window controls

use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersTextInput, FeathersTextInputContainer, FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
    },
    input_focus::InputFocus,
    picking::cursor::EntityCursor,
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEditChange},
    ui::InteractionDisabled,
    ui_widgets::Activate,
    window::SystemCursorIcon,
};
use hiraku_engine::{
    input::{HirakuAction, HirakuActionInput},
    runtime_control::{RestartState, RuntimeControl, RuntimeControlStatus},
};

use crate::icons::{self, Icon};
use crate::layout::{EditorLayoutState, Tooltip, UnsavedLeaveGuard, WorkbenchWorkspaceTab};
use crate::model::{EditorProject, LayoutPreset};
use crate::theme::colors;
use crate::ui::file_dialog::{FileDialogMode, FileDialogPurpose, FileDialogResult, OpenFileDialogRequest};
use crate::ui::start_screen::{AppViewMode, OpenProjectRequest, ReturnToHubRequest};
use crate::ui::viewport::ViewportPlaybackState;
use crate::ui::window_chrome::{
    MACOS_TRAFFIC_LIGHT_PADDING, WindowDragRegion, on_titlebar_drag_press, window_controls_scene,
};

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectTitleLabel;

#[derive(Component, Default, Clone, Copy)]
struct UndoButton;

#[derive(Component, Default, Clone, Copy)]
struct RedoButton;

#[derive(Component, Default, Clone, Copy)]
struct UndoButtonIcon;

#[derive(Component, Default, Clone, Copy)]
struct RedoButtonIcon;

#[derive(Component, Default, Clone, Copy)]
pub struct SearchInputField;

#[derive(Component, Default, Clone, Copy)]
pub struct PlayPauseIcon;

#[derive(Component, Default, Clone, Copy)]
pub struct SaveDirtyDot;

#[derive(Component, Default, Clone, Copy)]
pub struct LayoutButtonIcon;

#[derive(Component, Default, Clone, Copy)]
pub struct LogStatusDot;

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct WorkspaceTabButton(WorkbenchWorkspaceTab);

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct WorkspaceTabLabel(WorkbenchWorkspaceTab);

#[derive(Resource, Default)]
struct RuntimeFeedbackTracker {
    last_restart: RestartState,
    last_diag_count: usize,
}

/// Requests launching or restarting live preview, automatically using `temp/preview_stage/`
/// when unsaved in-memory edits exist so `project/` is never modified before explicit Save.
#[derive(Message, Clone, Debug)]
pub struct PreviewLaunchRequest {
    pub script_path: Option<String>,
    /// Optional 1-based line number inside `script_path` to fast-forward to (command-level jump).
    pub target_line: Option<usize>,
}

pub struct ToolbarPlugin;

#[derive(Resource, Default)]
struct HdpBuildJob {
    rx: Option<std::sync::Mutex<std::sync::mpsc::Receiver<Result<crate::model::HdpBuildReport, String>>>>,
}

impl Plugin for ToolbarPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<PreviewLaunchRequest>()
            .init_resource::<RuntimeFeedbackTracker>()
            .init_resource::<HdpBuildJob>()
            .add_systems(
                Update,
                (
                    handle_preview_launch_requests,
                    handle_toolbar_file_dialog_results,
                    poll_hdp_build_job,
                    handle_editor_shortcuts,
                    sync_runtime_feedback,
                    sync_toolbar_labels,
                    sync_undo_redo_buttons,
                ),
            );
    }
}

pub fn toolbar_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: px(40),
            flex_shrink: 0.0,
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            padding: UiRect::horizontal(px(10)),
            column_gap: px(8),
            border: UiRect::bottom(px(1)),
        }
        BackgroundColor({colors::TOOLBAR_BG})
        BorderColor::all(colors::PANEL_BORDER)
        WindowDragRegion
        on(on_titlebar_drag_press)
        Children [
            // Left group: Hub Home + Project title + Blender-style Workspace Tabs + Search
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::FlexStart,
                padding: UiRect::left(px(MACOS_TRAFFIC_LIGHT_PADDING)),
                column_gap: px(6),
                overflow: Overflow::clip(),
            }
            WindowDragRegion
            on(on_titlebar_drag_press)
            Children [
                @FeathersToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::House, 14.0)} },
                    @variant: ButtonVariant::Plain,
                }
                Tooltip("Back to Projects")
                on(on_back_to_hub_clicked)
                --
                @FeathersToolButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::FolderOpen, 13.5)}
                        --
                        Node { margin: UiRect::left(px(5)) }
                        @caption("Hiraku Project")
                        ProjectTitleLabel
                    },
                    @variant: ButtonVariant::Plain,
                }
                Tooltip("Open Project Directory")
                on(on_open_project_clicked)
                --
                // Subtle separator
                Node {
                    width: px(1),
                    height: px(18),
                    flex_shrink: 0.0,
                    margin: UiRect::horizontal(px(2)),
                }
                BackgroundColor({colors::PANEL_BORDER})
                Pickable::IGNORE
                --
                // Blender-style top-level Workspace Tabs (Story | Characters)
                Node {
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::all(px(2)),
                    column_gap: px(2),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                }
                BackgroundColor({colors::WORKSPACE_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(10), px(3)),
                        column_gap: px(5),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    WorkspaceTabButton(WorkbenchWorkspaceTab::Story)
                    BackgroundColor({colors::TAB_ACTIVE_BG})
                    BorderColor::all(colors::TAB_ACTIVE_BORDER)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Story Workbench (Cmd+1)")
                    on(on_workspace_tab_pressed)
                    Children [
                        @{icons::icon(Icon::Workflow, 12.5, colors::TEXT_PRIMARY)}
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Story)
                        --
                        Text("Story")
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Story)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(10), px(3)),
                        column_gap: px(5),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    WorkspaceTabButton(WorkbenchWorkspaceTab::Characters)
                    BackgroundColor({Color::NONE})
                    BorderColor::all(Color::NONE)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Characters & Standing-Art Preview (Cmd+2)")
                    on(on_workspace_tab_pressed)
                    Children [
                        @{icons::icon(Icon::Sparkles, 12.5, colors::TEXT_MUTED)}
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Characters)
                        --
                        Text("Characters")
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Characters)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(10), px(3)),
                        column_gap: px(5),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    WorkspaceTabButton(WorkbenchWorkspaceTab::Ui)
                    BackgroundColor({Color::NONE})
                    BorderColor::all(Color::NONE)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("UI Layout & Screen Editor (Cmd+3)")
                    on(on_workspace_tab_pressed)
                    Children [
                        @{icons::icon(Icon::LayoutGrid, 12.5, colors::TEXT_MUTED)}
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Ui)
                        --
                        Text("UI")
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Ui)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                ]
                --
                @FeathersTextInputContainer
                Node {
                    width: px(164),
                    height: px(24),
                    flex_grow: 0.0,
                    flex_shrink: 1.0,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{icons::icon(Icon::Search, 12.0, colors::TEXT_MUTED)}
                    --
                    @FeathersTextInput
                    SearchInputField
                    InheritableFont {
                        font: fonts::REGULAR,
                        font_size: size::COMPACT_FONT,
                    }
                    on(on_search_changed)
                ]
            ]
            --
            // Right group: Right-aligned Playback Transport + Utility Actions + Log + OS Window Controls
            Node {
                flex_shrink: 0.0,
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::FlexEnd,
                column_gap: px(4),
            }
            WindowDragRegion
            on(on_titlebar_drag_press)
            Children [
                // Right-aligned playback transport cluster (Play/Pause, Step, Run File, Restart)
                Node {
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(3),
                    padding: UiRect::axes(px(5), px(2)),
                    border_radius: BorderRadius::all(px(6)),
                    border: UiRect::all(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon(Icon::Pause, 13.5)}
                            PlayPauseIcon
                        },
                        @variant: ButtonVariant::Primary,
                    }
                    Tooltip("Play / Pause Preview")
                    on(on_play_pause_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::StepForward, 13.5)} },
                        @variant: ButtonVariant::Normal,
                    }
                    Tooltip("Step Next Dialogue")
                    on(on_step_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FilePlay, 13.5)} },
                        @variant: ButtonVariant::Normal,
                    }
                    Tooltip("Run Active Script")
                    on(on_run_active_script_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::RotateCcw, 13.0)} },
                        @variant: ButtonVariant::Normal,
                    }
                    Tooltip("Restart Project (F5)")
                    on(on_restart_clicked)
                ]
                --
                // Subtle separator
                Node {
                    width: px(1),
                    height: px(18),
                    flex_shrink: 0.0,
                    margin: UiRect::horizontal(px(2)),
                }
                BackgroundColor({colors::PANEL_BORDER})
                Pickable::IGNORE
                --
                @FeathersToolButton {
                    @caption: bsn! {
                        @{icons::button_icon_colored(Icon::Undo2, 14.0, colors::TEXT_MUTED.with_alpha(0.35))}
                        UndoButtonIcon
                    },
                    @variant: ButtonVariant::Plain,
                }
                UndoButton
                InteractionDisabled
                Tooltip("Undo (Cmd+Z)")
                on(on_undo_clicked)
                --
                @FeathersToolButton {
                    @caption: bsn! {
                        @{icons::button_icon_colored(Icon::Redo2, 14.0, colors::TEXT_MUTED.with_alpha(0.35))}
                        RedoButtonIcon
                    },
                    @variant: ButtonVariant::Plain,
                }
                RedoButton
                InteractionDisabled
                Tooltip("Redo (Cmd+Shift+Z)")
                on(on_redo_clicked)
                --
                @FeathersToolButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::Save, 14.0)}
                        --
                        Node {
                            width: px(5),
                            height: px(5),
                            margin: UiRect::left(px(3)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        SaveDirtyDot
                        BackgroundColor({Color::NONE})
                        Pickable::IGNORE
                    },
                    @variant: ButtonVariant::Normal,
                }
                Tooltip("Save All Scripts (Cmd+S)")
                on(on_save_clicked)
                --
                @FeathersToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::CircleCheck, 14.0)} },
                    @variant: ButtonVariant::Normal,
                }
                Tooltip("Check Project Diagnostics")
                on(on_check_clicked)
                --
                @FeathersToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Package, 14.0)} },
                    @variant: ButtonVariant::Normal,
                }
                Tooltip("Build Release HDP Package (excludes PSD, transcodes videos via ffmpeg)")
                on(on_build_hdp_clicked)
                --
                @FeathersToolButton {
                    @caption: bsn! {
                        @{icons::button_icon(Icon::Columns3, 14.0)}
                        LayoutButtonIcon
                    },
                    @variant: ButtonVariant::Plain,
                }
                Tooltip("Cycle Layout Preset")
                on(on_layout_cycle_clicked)
                --
                @FeathersToolButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::ScrollText, 14.0)}
                        --
                        Node {
                            width: px(6),
                            height: px(6),
                            margin: UiRect::left(px(4)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        LogStatusDot
                        BackgroundColor({Color::NONE})
                        Pickable::IGNORE
                    },
                    @variant: ButtonVariant::Normal,
                }
                Tooltip("Toggle Editor Log")
                on(on_toggle_log_clicked)
                --
                @window_controls_scene(true)
            ]
        ]
    }
}

fn on_back_to_hub_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut guard: ResMut<UnsavedLeaveGuard>,
    mut return_hub: MessageWriter<ReturnToHubRequest>,
) {
    if project.has_unsaved_changes() {
        guard.pending_return_to_hub = true;
    } else {
        return_hub.write(ReturnToHubRequest);
    }
}

fn on_open_project_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Open Hiraku Project Directory".to_string(),
        mode: FileDialogMode::PickFolder,
        initial_dir: Some(project.workspace_root.clone()),
        filters: Vec::new(),
        purpose: FileDialogPurpose::ToolbarOpenProject,
    });
}

fn handle_toolbar_file_dialog_results(
    mut results: MessageReader<FileDialogResult>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
) {
    for res in results.read() {
        if res.purpose == FileDialogPurpose::ToolbarOpenProject
            && let Some(dir) = res.paths.first().cloned()
        {
            open_writer.write(OpenProjectRequest {
                dir,
                initial_script: None,
            });
        }
    }
}

fn on_search_changed(
    _: On<TextEditChange>,
    q_search: Single<&EditableText, With<SearchInputField>>,
    mut project: ResMut<EditorProject>,
) {
    let text = q_search.value().to_string();
    if project.search_query != text {
        project.search_query = text;
        project.bump();
    }
}

fn on_play_pause_clicked(
    _: On<Activate>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut project: ResMut<EditorProject>,
) {
    playback.paused = !playback.paused;
    if playback.paused {
        project.log_info("Preview paused");
    } else {
        project.log_info("Preview playing");
    }
}

fn on_step_clicked(
    _: On<Activate>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut actions: MessageWriter<HirakuActionInput>,
) {
    playback.paused = false;
    actions.write(HirakuActionInput(HirakuAction::NextDialogue));
}

fn launch_preview_with_drafts(
    project: &mut EditorProject,
    playback: &mut ViewportPlaybackState,
    control: &mut MessageWriter<RuntimeControl>,
    target_script: Option<String>,
    target_line: Option<usize>,
) {
    playback.paused = false;
    project.mark_preview_synced();
    let target_line = target_line.filter(|&l| l > 1);
    if project.has_dirty_documents() {
        let overlay = project.build_vfs_overlay();
        control.write(RuntimeControl::RestartWithOverlayAtLine {
            overlay,
            entry_script: target_script.clone(),
            target_line,
        });
        match (target_script, target_line) {
            (Some(path), Some(line)) => {
                project.log_info(format!("Previewing unsaved draft {path}:{line}..."));
            }
            (Some(path), None) => {
                project.log_info(format!("Previewing unsaved draft {path}..."));
            }
            (None, _) => {
                project.log_info("Previewing unsaved project drafts...");
            }
        }
    } else if let Some(path) = target_script {
        if let Some(line) = target_line {
            control.write(RuntimeControl::PlayScriptAtLine {
                path: path.clone(),
                line,
            });
            project.log_info(format!("Running {path}:{line}..."));
        } else {
            control.write(RuntimeControl::PlayScript { path: path.clone() });
            project.log_info(format!("Running {path}..."));
        }
    } else {
        control.write(RuntimeControl::RestartSavedProject);
        project.log_info("Restarting saved project...");
    }
}

fn handle_preview_launch_requests(
    mut requests: MessageReader<PreviewLaunchRequest>,
    mut project: ResMut<EditorProject>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut control: MessageWriter<RuntimeControl>,
) {
    let mut latest = None;
    for req in requests.read() {
        latest = Some(req.clone());
    }
    if let Some(req) = latest {
        launch_preview_with_drafts(
            &mut project,
            &mut playback,
            &mut control,
            req.script_path,
            req.target_line,
        );
    }
}

fn on_run_active_script_clicked(
    _: On<Activate>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut project: ResMut<EditorProject>,
    mut control: MessageWriter<RuntimeControl>,
) {
    let Some(path) = project.active_tab.clone() else {
        return;
    };
    if project.is_ui_script(&path)
        || project
            .documents
            .get(&path)
            .is_some_and(|d| crate::model::graph::is_library_module(&d.source))
    {
        project.log_warn("Select a playable story .hks script (not UI or module) to run directly");
        project.bump();
        return;
    }
    launch_preview_with_drafts(&mut project, &mut playback, &mut control, Some(path), None);
}

fn on_restart_clicked(
    _: On<Activate>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut project: ResMut<EditorProject>,
    mut control: MessageWriter<RuntimeControl>,
) {
    launch_preview_with_drafts(&mut project, &mut playback, &mut control, None, None);
}

fn on_undo_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    if project.can_undo_active() {
        project.undo_active();
    }
}

fn on_redo_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    if project.can_redo_active() {
        project.redo_active();
    }
}

fn on_save_clicked(
    _: On<Activate>,
    layout: Res<EditorLayoutState>,
    mut project: ResMut<EditorProject>,
) {
    if let Err(err) = project.save_all_dirty() {
        project.log_error(err);
        project.bump();
    }
    project.persist_metadata_and_session(
        layout.left_width,
        layout.right_width,
        layout.viewport_ratio,
    );
}

fn on_workspace_tab_pressed(
    mut press: On<PointerPress>,
    tabs: Query<&WorkspaceTabButton>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = tabs.get(press.event_target()) {
        *workspace_tab = btn.0;
        press.propagate(false);
    }
}

fn on_check_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.run_diagnostics();
}

fn on_build_hdp_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut build_job: ResMut<HdpBuildJob>,
) {
    if build_job.rx.is_some() {
        project.log_warn("HDP build is already running in background...");
        project.set_log_window_open(true);
        return;
    }
    if project.has_unsaved_changes()
        && let Err(err) = project.save_all_dirty()
    {
        project.log_error(format!("Save before HDP build failed: {err}"));
        project.set_log_window_open(true);
        return;
    }
    let project_root = project.root.clone();
    let temp_dir = project.structure.temp_dir.clone();
    let build_dir = project.structure.build_dir.clone();
    let name = project.name.clone();

    project.log_info(format!(
        "Building release HDP package for \"{name}\" (excluding .psd, transcoding non-AV1 videos via ffmpeg)..."
    ));
    project.set_log_window_open(true);

    let (tx, rx) = std::sync::mpsc::channel();
    build_job.rx = Some(std::sync::Mutex::new(rx));
    std::thread::spawn(move || {
        let res = crate::model::build_hdp_package(
            &project_root,
            &temp_dir,
            &build_dir,
            &name,
            &crate::model::HdpBuildOptions::default(),
        );
        let _ = tx.send(res);
    });
}

fn poll_hdp_build_job(
    mut build_job: ResMut<HdpBuildJob>,
    mut project: ResMut<EditorProject>,
) {
    let result = {
        let Some(rx_mutex) = build_job.rx.as_ref() else {
            return;
        };
        let Ok(rx) = rx_mutex.lock() else {
            return;
        };
        match rx.try_recv() {
            Ok(res) => Some(res),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("HDP build worker exited unexpectedly".to_string()))
            }
        }
    };
    let Some(res) = result else {
        return;
    };
    build_job.rx = None;
    match res {
        Ok(report) => {
            let kb = (report.archive_bytes as f64) / 1024.0;
            project.log_info(format!(
                "HDP build complete: {} ({} files, {:.1} KB, {} PSD excluded, {} PSD outputs packed, {} video(s) transcoded to AV1+Opus, {}ms)",
                report.output_path.display(),
                report.total_files,
                kb,
                report.excluded_psd_files.len(),
                report.included_psd_outputs,
                report.transcoded_videos.len(),
                report.elapsed_ms,
            ));
            for warn in &report.warnings {
                project.log_warn(warn.clone());
            }
        }
        Err(err) => {
            project.log_error(format!("HDP build failed: {err}"));
        }
    }
    project.set_log_window_open(true);
    project.bump();
}

fn on_layout_cycle_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut layout: ResMut<EditorLayoutState>,
) {
    layout.viewport_maximized = false;
    project.layout_preset = project.layout_preset.next();
    project.session_dirty = true;
    project.bump();
}

fn on_toggle_log_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.toggle_log_window();
}

fn handle_editor_shortcuts(
    view_mode: Res<AppViewMode>,
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), With<EditableText>>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    layout: Res<EditorLayoutState>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut project: ResMut<EditorProject>,
    mut control: MessageWriter<RuntimeControl>,
) {
    if *view_mode != AppViewMode::Workbench {
        return;
    }
    let cmd = keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);

    if cmd && keys.just_pressed(KeyCode::KeyS) {
        if let Err(err) = project.save_all_dirty() {
            project.log_error(err);
            project.bump();
        }
        project.persist_metadata_and_session(
            layout.left_width,
            layout.right_width,
            layout.viewport_ratio,
        );
        return;
    }

    if keys.just_pressed(KeyCode::F5) {
        if shift
            && let Some(path) = project.active_tab.clone()
            && !project.is_ui_script(&path)
            && project
                .documents
                .get(&path)
                .is_some_and(|d| !crate::model::graph::is_library_module(&d.source))
        {
            let target_line = project.selected_command_item().map(|c| c.line);
            launch_preview_with_drafts(
                &mut project,
                &mut playback,
                &mut control,
                Some(path),
                target_line,
            );
        } else {
            launch_preview_with_drafts(&mut project, &mut playback, &mut control, None, None);
        }
        return;
    }

    // Don't hijack editing shortcuts while typing inside a FeathersTextInput.
    if focus.get().is_some_and(|e| editable.contains(e)) {
        return;
    }

    if cmd && keys.just_pressed(KeyCode::Digit1) {
        *workspace_tab = WorkbenchWorkspaceTab::Story;
        return;
    }
    if cmd && keys.just_pressed(KeyCode::Digit2) {
        *workspace_tab = WorkbenchWorkspaceTab::Characters;
        return;
    }
    if cmd && keys.just_pressed(KeyCode::Digit3) {
        *workspace_tab = WorkbenchWorkspaceTab::Ui;
        return;
    }

    if cmd && keys.just_pressed(KeyCode::KeyL) {
        project.show_line_numbers = !project.show_line_numbers;
        project.session_dirty = true;
        project.bump();
        return;
    }

    if cmd && keys.just_pressed(KeyCode::KeyX) {
        if let Some(script) = runtime_status
            .as_deref()
            .and_then(|s| s.current_script.as_deref())
        {
            let line = runtime_status.as_deref().and_then(|s| s.current_line);
            project.focus_playing(script, line);
        }
        return;
    }

    if cmd && keys.just_pressed(KeyCode::KeyD) {
        project.duplicate_selected_command();
        return;
    }

    if cmd && keys.just_pressed(KeyCode::Slash) {
        project.toggle_comment_selected_command();
        return;
    }

    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    if alt && keys.just_pressed(KeyCode::ArrowUp) {
        project.move_selected_command(-1);
        return;
    }
    if alt && keys.just_pressed(KeyCode::ArrowDown) {
        project.move_selected_command(1);
        return;
    }

    if cmd && keys.just_pressed(KeyCode::KeyZ) {
        if shift {
            project.redo_active();
        } else {
            project.undo_active();
        }
    }
}

fn sync_runtime_feedback(
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut tracker: ResMut<RuntimeFeedbackTracker>,
    mut project: ResMut<EditorProject>,
) {
    let Some(status) = runtime_status else {
        return;
    };
    if !status.is_changed() {
        return;
    }
    let state = status.restart;
    let diag_count = status.diagnostics.len();
    if state == tracker.last_restart && diag_count == tracker.last_diag_count {
        return;
    }
    tracker.last_restart = state;
    tracker.last_diag_count = diag_count;

    match state {
        RestartState::Compiling => {
            project.log_info("Compiling story scripts...");
        }
        RestartState::Failed => {
            project.apply_runtime_diagnostics(&status.diagnostics, status.last_error.as_deref());
        }
        RestartState::Restarted | RestartState::Applying => {
            if !status.diagnostics.is_empty() {
                project.apply_runtime_diagnostics(&status.diagnostics, None);
            } else if state == RestartState::Restarted {
                project.diagnostics.clear();
                project.log_info("Live runtime ready");
                project.bump();
            }
        }
        _ => {}
    }
}

fn sync_toolbar_labels(
    project: Res<EditorProject>,
    playback: Res<ViewportPlaybackState>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut q_title: Query<
        &mut Text,
        (
            With<ProjectTitleLabel>,
            Without<PlayPauseIcon>,
            Without<LayoutButtonIcon>,
            Without<WorkspaceTabLabel>,
        ),
    >,
    mut q_play_icon: Query<
        &mut Text,
        (
            With<PlayPauseIcon>,
            Without<ProjectTitleLabel>,
            Without<LayoutButtonIcon>,
            Without<WorkspaceTabLabel>,
        ),
    >,
    mut q_layout_icon: Query<
        &mut Text,
        (
            With<LayoutButtonIcon>,
            Without<ProjectTitleLabel>,
            Without<PlayPauseIcon>,
            Without<WorkspaceTabLabel>,
        ),
    >,
    mut q_save_dot: Query<
        &mut BackgroundColor,
        (
            With<SaveDirtyDot>,
            Without<LogStatusDot>,
            Without<WorkspaceTabButton>,
        ),
    >,
    mut q_log_dot: Query<
        &mut BackgroundColor,
        (
            With<LogStatusDot>,
            Without<SaveDirtyDot>,
            Without<WorkspaceTabButton>,
        ),
    >,
    mut q_tab_btns: Query<
        (&WorkspaceTabButton, &mut BackgroundColor, &mut BorderColor),
        (Without<SaveDirtyDot>, Without<LogStatusDot>),
    >,
    mut q_tab_labels: Query<(&WorkspaceTabLabel, &mut TextColor)>,
) {
    let dirty = project.has_unsaved_changes();
    if let Ok(mut text) = q_title.single_mut() {
        let suffix = if dirty { " *" } else { "" };
        let desired = format!("{}{suffix}", project.name);
        if text.0 != desired {
            text.0 = desired;
        }
    }
    if let Ok(mut icon_text) = q_play_icon.single_mut() {
        let desired = String::from(if playback.paused {
            Icon::Play.unicode()
        } else {
            Icon::Pause.unicode()
        });
        if icon_text.0 != desired {
            icon_text.0 = desired;
        }
    }
    if let Ok(mut icon_text) = q_layout_icon.single_mut() {
        let glyph = match project.layout_preset {
            LayoutPreset::Wide => Icon::Columns3,
            LayoutPreset::GraphFocus => Icon::Workflow,
            LayoutPreset::ViewportFocus => Icon::AppWindow,
        };
        let desired = String::from(glyph.unicode());
        if icon_text.0 != desired {
            icon_text.0 = desired;
        }
    }
    if let Ok(mut save_dot) = q_save_dot.single_mut() {
        let color = if dirty { colors::DIRTY_DOT } else { Color::NONE };
        if save_dot.0 != color {
            save_dot.0 = color;
        }
    }
    if let Ok(mut dot_bg) = q_log_dot.single_mut() {
        let compile_failed =
            runtime_status.as_deref().map(|s| s.restart) == Some(RestartState::Failed);
        let color = if compile_failed || project.unread_errors > 0 || !project.diagnostics.is_empty()
        {
            colors::ERROR_RED
        } else if project.unread_warnings > 0 {
            colors::PAUSE_AMBER
        } else if project.log_window_open {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::PLAY_GREEN.with_alpha(0.55)
        };
        if dot_bg.0 != color {
            dot_bg.0 = color;
        }
    }
    for (btn, mut bg, mut border) in &mut q_tab_btns {
        let active = btn.0 == *workspace_tab;
        let next_bg = if active {
            colors::TAB_ACTIVE_BG
        } else {
            Color::NONE
        };
        let next_border = if active {
            colors::TAB_ACTIVE_BORDER
        } else {
            Color::NONE
        };
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }
        let next_bc = BorderColor::all(next_border);
        if *border != next_bc {
            *border = next_bc;
        }
    }
    for (lbl, mut color) in &mut q_tab_labels {
        let next = if lbl.0 == *workspace_tab {
            colors::TEXT_PRIMARY
        } else {
            colors::TEXT_MUTED
        };
        if color.0 != next {
            color.0 = next;
        }
    }
}

#[allow(clippy::type_complexity)]
fn sync_undo_redo_buttons(
    project: Res<EditorProject>,
    q_undo_btn: Query<(Entity, Has<InteractionDisabled>), (With<UndoButton>, Without<RedoButton>)>,
    q_redo_btn: Query<(Entity, Has<InteractionDisabled>), (With<RedoButton>, Without<UndoButton>)>,
    mut q_undo_icon: Query<&mut TextColor, (With<UndoButtonIcon>, Without<RedoButtonIcon>)>,
    mut q_redo_icon: Query<&mut TextColor, (With<RedoButtonIcon>, Without<UndoButtonIcon>)>,
    mut commands: Commands,
) {
    let can_undo = project.can_undo_active();
    let can_redo = project.can_redo_active();
    let enabled_col = colors::TEXT_PRIMARY;
    let disabled_col = colors::TEXT_MUTED.with_alpha(0.35);

    if let Ok((ent, is_disabled)) = q_undo_btn.single() {
        if can_undo && is_disabled {
            commands.entity(ent).remove::<InteractionDisabled>();
        } else if !can_undo && !is_disabled {
            commands.entity(ent).insert(InteractionDisabled);
        }
    }
    if let Ok(mut icon_col) = q_undo_icon.single_mut() {
        let desired = if can_undo { enabled_col } else { disabled_col };
        if icon_col.0 != desired {
            icon_col.0 = desired;
        }
    }

    if let Ok((ent, is_disabled)) = q_redo_btn.single() {
        if can_redo && is_disabled {
            commands.entity(ent).remove::<InteractionDisabled>();
        } else if !can_redo && !is_disabled {
            commands.entity(ent).insert(InteractionDisabled);
        }
    }
    if let Ok(mut icon_col) = q_redo_icon.single_mut() {
        let desired = if can_redo { enabled_col } else { disabled_col };
        if icon_col.0 != desired {
            icon_col.0 = desired;
        }
    }
}
