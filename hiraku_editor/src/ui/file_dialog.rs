//! In-app Blender/Godot-style File & Directory Dialog built with Bevy 0.20 `bsn!` and `bevy_feathers`.
//!
//! Replaces OS-native `rfd` modal pickers across Hub Start Screen, Toolbar, Asset Browser,
//! and Characters workspace so file picking stays themed, non-blocking, cross-platform,
//! and fully controllable through the editor GUI.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersButton, FeathersTextInput, FeathersTextInputContainer,
            FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
    },
    input_focus::{FocusCause, InputFocus},
    picking::{cursor::EntityCursor, events::PointerClick},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEditChange},
    ui_widgets::{Activate, ScrollArea},
    window::{RequestRedraw, SystemCursorIcon},
};

use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::{EditorProject, canonicalize_clean};
use crate::theme::colors;
use crate::ui::multi_window::{DetachablePanel, DialogOpenUpdateSet};
use crate::ui::start_screen::AppViewMode;
use crate::ui::widgets::{
    DialogCloseReason, DialogCloseRequested, DialogHost, DialogShell, FieldSync, seed_text_field,
    should_emit_text_edit, sync_dialog_shells,
};

/// Maximum number of file-dialog rows materialized per page so 5,000+ file folders open instantly.
pub const MAX_VISIBLE_DIALOG_ROWS: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileDialogMode {
    #[default]
    OpenFile,
    OpenFiles,
    PickFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDialogFilter {
    pub label: String,
    /// Case-insensitive extensions (supports compound suffixes like `"char.hson"`, `"texture.hson"`,
    /// or single extensions like `"png"`, `"ogg"`). Empty means match all files.
    pub extensions: Vec<String>,
}

impl FileDialogFilter {
    pub fn new(label: impl Into<String>, extensions: &[&str]) -> Self {
        Self {
            label: label.into(),
            extensions: extensions
                .iter()
                .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
                .filter(|ext| !ext.is_empty())
                .collect(),
        }
    }

    pub fn matches_file_name(&self, file_name: &str) -> bool {
        if self.extensions.is_empty() {
            return true;
        }
        let lower = file_name.to_ascii_lowercase();
        self.extensions
            .iter()
            .any(|ext| lower.ends_with(&format!(".{ext}")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDialogPurpose {
    HubImportProject,
    HubNewProjectParent,
    HubDefaultProjectsDir,
    ToolbarOpenProject,
    AssetImportCharacter,
    AssetImportTexture,
    AssetImportBgm,
    AssetImportSfx,
    AssetImportVoice,
    AssetImportFont,
    AssetImportMovie,
    AssetImportLocalization,
    AssetImportIcon,
    AssetImportFolder,
    CharacterPreviewImport,
}

#[derive(Message, Clone, Debug)]
pub struct OpenFileDialogRequest {
    pub title: String,
    pub mode: FileDialogMode,
    pub initial_dir: Option<PathBuf>,
    pub filters: Vec<FileDialogFilter>,
    pub purpose: FileDialogPurpose,
}

#[derive(Message, Clone, Debug)]
pub struct FileDialogResult {
    pub purpose: FileDialogPurpose,
    pub paths: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
struct DirEntryRow {
    name: String,
    path: PathBuf,
    is_dir: bool,
    size_bytes: u64,
}

#[derive(Resource)]
pub struct FileDialogState {
    pub open: bool,
    pub title: String,
    pub mode: FileDialogMode,
    pub purpose: Option<FileDialogPurpose>,
    pub current_dir: PathBuf,
    last_import_dir: Option<PathBuf>,
    history: Vec<PathBuf>,
    filters: Vec<FileDialogFilter>,
    active_filter: usize,
    show_hidden: bool,
    search_query: String,
    path_input_text: String,
    pending_path_seed: bool,
    pending_search_seed: bool,
    new_folder_open: bool,
    new_folder_name: String,
    pending_new_folder_seed: bool,
    entries: Vec<DirEntryRow>,
    page: usize,
    pending_scroll_top: bool,
    selected_paths: BTreeSet<PathBuf>,
    last_click: Option<(PathBuf, f64)>,
    status_error: Option<String>,
    revision: u64,
    last_built_revision: u64,
}

impl Default for FileDialogState {
    fn default() -> Self {
        let initial = default_start_dir();
        Self {
            open: false,
            title: "Select File".to_string(),
            mode: FileDialogMode::OpenFile,
            purpose: None,
            path_input_text: initial.to_string_lossy().into_owned(),
            current_dir: initial,
            last_import_dir: None,
            history: Vec::new(),
            filters: Vec::new(),
            active_filter: 0,
            show_hidden: false,
            search_query: String::new(),
            pending_path_seed: false,
            pending_search_seed: false,
            new_folder_open: false,
            new_folder_name: String::new(),
            pending_new_folder_seed: false,
            entries: Vec::new(),
            page: 0,
            pending_scroll_top: false,
            selected_paths: BTreeSet::new(),
            last_click: None,
            status_error: None,
            revision: 0,
            last_built_revision: u64::MAX,
        }
    }
}

impl FileDialogState {
    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn navigate_to(&mut self, dir: PathBuf, push_history: bool) {
        let resolved = if dir.is_dir() {
            canonicalize_clean(&dir)
        } else if let Some(parent) = dir.parent().filter(|p| p.is_dir()) {
            canonicalize_clean(parent)
        } else {
            self.status_error = Some(format!("Directory does not exist: {}", dir.display()));
            self.bump();
            return;
        };
        if push_history && self.current_dir != resolved && self.current_dir.is_dir() {
            self.history.push(self.current_dir.clone());
            if self.history.len() > 32 {
                self.history.remove(0);
            }
        }
        self.current_dir = resolved;
        self.path_input_text = self.current_dir.to_string_lossy().into_owned();
        self.pending_path_seed = true;
        self.selected_paths.clear();
        self.page = 0;
        self.pending_scroll_top = true;
        self.status_error = None;
        self.reload_entries();
        self.bump();
    }

    fn reload_entries(&mut self) {
        let filter = self.filters.get(self.active_filter);
        match read_directory_entries(
            &self.current_dir,
            self.mode,
            filter,
            &self.search_query,
            self.show_hidden,
        ) {
            Ok(rows) => {
                self.entries = rows;
                let max_page = dialog_page_count(self.entries.len()).saturating_sub(1);
                self.page = self.page.min(max_page);
                self.status_error = None;
            }
            Err(err) => {
                self.entries.clear();
                self.page = 0;
                self.status_error = Some(err);
            }
        }
    }

    fn close(&mut self) {
        self.open = false;
        self.new_folder_open = false;
        self.selected_paths.clear();
        self.status_error = None;
        self.last_click = None;
        self.bump();
    }

    fn confirm_paths(&mut self) -> Option<(FileDialogPurpose, Vec<PathBuf>)> {
        let purpose = self.purpose?;
        let chosen: Vec<PathBuf> = match self.mode {
            FileDialogMode::PickFolder => {
                if let Some(dir) = self.selected_paths.iter().find(|p| p.is_dir()) {
                    vec![dir.clone()]
                } else if self.current_dir.is_dir() {
                    vec![self.current_dir.clone()]
                } else {
                    self.status_error = Some("Please select an existing folder.".into());
                    self.bump();
                    return None;
                }
            }
            FileDialogMode::OpenFile => {
                let files: Vec<PathBuf> = self
                    .selected_paths
                    .iter()
                    .filter(|p| p.is_file())
                    .cloned()
                    .collect();
                if files.is_empty() {
                    self.status_error = Some("Select a file to open.".into());
                    self.bump();
                    return None;
                }
                vec![files[0].clone()]
            }
            FileDialogMode::OpenFiles => {
                let files: Vec<PathBuf> = self
                    .selected_paths
                    .iter()
                    .filter(|p| p.is_file())
                    .cloned()
                    .collect();
                if files.is_empty() {
                    self.status_error = Some("Select one or more files to import.".into());
                    self.bump();
                    return None;
                }
                files
            }
        };
        if matches!(self.mode, FileDialogMode::OpenFile | FileDialogMode::OpenFiles)
            && self.current_dir.is_dir()
        {
            self.last_import_dir = Some(self.current_dir.clone());
        }
        self.close();
        Some((purpose, chosen))
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct FileDialogBackdrop;

#[derive(Component, Default, Clone, Copy)]
pub struct FileDialogFrame;

#[derive(Component, Default, Clone, Copy)]
pub struct FileDialogHeader;

#[derive(Component, Default, Clone, Copy)]
struct FileDialogTitleText;

/// Shell for the file dialog backdrop: `widgets::sync_dialog_shells` owns the backdrop's
/// `Node::display` (kept hidden under the primary root until detached on desktop) and
/// `widgets::dialog_shell` routes Escape through [`DialogCloseRequested`].
fn file_dialog_shell() -> DialogShell {
    DialogShell {
        host: DialogHost::Detachable(DetachablePanel::FilePicker),
        open: false,
        // The backdrop becomes the detached window's panel root, so backdrop clicks never close.
        close_on_backdrop: false,
        close_on_escape: true,
    }
}

fn blank_field_sync() -> FieldSync {
    FieldSync {
        last_committed: String::new(),
        pending_seed: None,
    }
}

#[derive(Component, Default, Clone, Copy)]
#[require(FieldSync = blank_field_sync())]
struct FileDialogPathInput;

#[derive(Component, Default, Clone, Copy)]
#[require(FieldSync = blank_field_sync())]
struct FileDialogSearchInput;

#[derive(Component, Default, Clone, Copy)]
struct FileDialogNewFolderBar;

#[derive(Component, Default, Clone, Copy)]
#[require(FieldSync = blank_field_sync())]
struct FileDialogNewFolderInput;

#[derive(Component, Default, Clone, Copy)]
struct FileDialogBookmarksBody;

#[derive(Component, Default, Clone, Copy)]
struct FileDialogScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct FileDialogEntriesBody;

#[derive(Component, Default, Clone, Copy)]
struct FileDialogFilterBar;

#[derive(Component, Default, Clone, Copy)]
struct FileDialogStatusText;

#[derive(Component, Default, Clone, Copy)]
struct FileDialogConfirmBtnText;

#[derive(Component, Default, Clone, Copy)]
struct FileDialogSelectAllBtn;

#[derive(Component, Default, Clone)]
struct FileDialogBookmarkBtn {
    path: PathBuf,
}

#[derive(Component, Default, Clone)]
struct FileDialogRowBtn {
    path: PathBuf,
    is_dir: bool,
}

#[derive(Component, Default, Clone)]
struct FileDialogRowCheckBtn {
    path: PathBuf,
}

#[derive(Component, Default, Clone, Copy)]
struct FileDialogFilterChip(usize);

pub struct FileDialogPlugin;

impl Plugin for FileDialogPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FileDialogState>()
            .add_message::<OpenFileDialogRequest>()
            .add_message::<FileDialogResult>()
            .add_systems(
                Update,
                (
                    consume_open_file_dialog_requests,
                    handle_file_dialog_keyboard,
                    sync_file_dialog_shell,
                    rebuild_file_dialog_on_change,
                    seed_file_dialog_inputs,
                )
                    .chain()
                    .in_set(DialogOpenUpdateSet)
                    .before(sync_dialog_shells),
            )
            .add_observer(on_file_dialog_close_requested);
    }
}

/// Root-level modal overlay mounted inside `editor_root_scene` (sibling of Hub & Workbench)
/// so it works identically from both Start Screen and Workbench.
pub fn file_dialog_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
            display: Display::None,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            padding: UiRect::all(px(16)),
        }
        ZIndex(180)
        FileDialogBackdrop
        ~{file_dialog_shell()}
        on(on_file_dialog_backdrop_clicked)
        BackgroundColor({Color::srgba(0.02, 0.025, 0.035, 0.72)})
        Pickable::default()
        Children [
            // Main dialog frame
            Node {
                width: px(840),
                max_width: percent(94),
                height: px(560),
                max_height: percent(90),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                overflow: Overflow::clip(),
            }
            FileDialogFrame
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.55))
            Pickable::default()
            Children [
                // Header
                Node {
                    width: percent(100),
                    height: px(38),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(12)),
                    border: UiRect::bottom(px(1)),
                    border_radius: BorderRadius::top(px(7)),
                }
                FileDialogHeader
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
                        @{icons::icon(Icon::FolderOpen, 15.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("Select File")
                        FileDialogTitleText
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(13.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 14.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Close (Esc)")
                    on(on_dialog_cancel_clicked)
                ]
                --
                // Navigation & Path Bar
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(px(10), px(7)),
                    column_gap: px(6),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::GRAPH_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::ArrowLeft, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Back")
                    on(on_nav_back_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::ArrowUp, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Parent Directory (Backspace)")
                    on(on_nav_up_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::RefreshCw, 13.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Refresh")
                    on(on_nav_refresh_clicked)
                    --
                    @FeathersTextInputContainer
                    Node {
                        flex_grow: 1.0,
                        min_width: px(120),
                        min_height: px(26),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        @FeathersTextInput
                        FileDialogPathInput
                        InheritableFont {
                            font: fonts::MONO,
                            font_size: size::COMPACT_FONT,
                        }
                        on(on_path_input_changed)
                    ]
                    --
                    @FeathersButton {
                        @caption: bsn! { @caption("Go") },
                        @variant: ButtonVariant::Normal,
                    }
                    on(on_path_go_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FolderPlus, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("New Folder")
                    on(on_toggle_new_folder_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Eye, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Toggle Hidden Files")
                    on(on_toggle_hidden_clicked)
                ]
                --
                // Optional inline New Folder bar
                Node {
                    width: percent(100),
                    display: Display::None,
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(px(10), px(6)),
                    column_gap: px(8),
                    border: UiRect::bottom(px(1)),
                }
                FileDialogNewFolderBar
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Text("New folder:")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    @FeathersTextInputContainer
                    Node {
                        flex_grow: 1.0,
                        min_width: px(120),
                        min_height: px(25),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        @FeathersTextInput
                        FileDialogNewFolderInput
                        InheritableFont {
                            font: fonts::MONO,
                            font_size: size::COMPACT_FONT,
                        }
                        on(on_new_folder_name_changed)
                    ]
                    --
                    @FeathersButton {
                        @caption: bsn! { @caption("Create") },
                        @variant: ButtonVariant::Primary,
                    }
                    on(on_create_new_folder_clicked)
                    --
                    @FeathersButton {
                        @caption: bsn! { @caption("Cancel") },
                        @variant: ButtonVariant::Plain,
                    }
                    on(on_toggle_new_folder_clicked)
                ]
                --
                // Main Split Body: Left Bookmarks + Right Search & Directory List
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    overflow: Overflow::clip(),
                }
                Children [
                    // Left bookmarks sidebar
                    Node {
                        width: px(172),
                        flex_shrink: 0.0,
                        height: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(8)),
                        row_gap: px(4),
                        border: UiRect::right(px(1)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({colors::GRAPH_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Text("PLACES")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(3),
                        }
                        FileDialogBookmarksBody
                    ]
                    --
                    // Right file listing pane
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        height: percent(100),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::clip(),
                    }
                    Children [
                        // Search & Filter strip
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            padding: UiRect::axes(px(10), px(6)),
                            column_gap: px(8),
                            border: UiRect::bottom(px(1)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @{icons::icon(Icon::Search, 12.5, colors::TEXT_MUTED)}
                            --
                            @FeathersTextInputContainer
                            Node {
                                width: px(210),
                                min_height: px(24),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(4)),
                            }
                            BorderColor::all(colors::PANEL_BORDER)
                            Children [
                                @FeathersTextInput
                                FileDialogSearchInput
                                InheritableFont {
                                    font: fonts::REGULAR,
                                    font_size: size::COMPACT_FONT,
                                }
                                on(on_search_input_changed)
                            ]
                            --
                            Node {
                                flex_grow: 1.0,
                                min_width: px(0),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::End,
                                flex_wrap: FlexWrap::Wrap,
                                column_gap: px(4),
                                row_gap: px(4),
                            }
                            FileDialogFilterBar
                        ]
                        --
                        // Scrollable entries list
                        Node {
                            width: percent(100),
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_height: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::all(px(6)),
                            overflow: Overflow {
                                x: OverflowAxis::Clip,
                                y: OverflowAxis::Scroll,
                            },
                        }
                        FileDialogScrollArea
                        ScrollArea
                        Pickable::default()
                        Children [
                            Node {
                                width: percent(100),
                                flex_shrink: 0.0,
                                display: Display::Flex,
                                flex_direction: FlexDirection::Column,
                                row_gap: px(2),
                            }
                            FileDialogEntriesBody
                        ]
                    ]
                ]
                --
                // Footer: selection summary + Cancel / Confirm
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::axes(px(12), px(8)),
                    column_gap: px(10),
                    border: UiRect::top(px(1)),
                    border_radius: BorderRadius::bottom(px(7)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        flex_grow: 1.0,
                        min_width: px(0),
                        overflow: Overflow::clip(),
                    }
                    Children [
                        Text("")
                        FileDialogStatusText
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                        flex_shrink: 0.0,
                    }
                    Children [
                        @FeathersButton {
                            @caption: bsn! { @caption("Select All") },
                            @variant: ButtonVariant::Normal,
                        }
                        FileDialogSelectAllBtn
                        on(on_dialog_select_all_clicked)
                        --
                        @FeathersButton {
                            @caption: bsn! { @caption("Cancel") },
                            @variant: ButtonVariant::Normal,
                        }
                        on(on_dialog_cancel_clicked)
                        --
                        @FeathersButton {
                            @caption: bsn! {
                                Text("Open")
                                FileDialogConfirmBtnText
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(12.0),
                                }
                                TextColor({Color::WHITE})
                                Pickable::IGNORE
                            },
                            @variant: ButtonVariant::Primary,
                        }
                        on(on_dialog_confirm_clicked)
                    ]
                ]
            ]
        ]
    }
}

fn consume_open_file_dialog_requests(
    mut requests: MessageReader<OpenFileDialogRequest>,
    project: Res<EditorProject>,
    view_mode: Res<AppViewMode>,
    mut state: ResMut<FileDialogState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(req) = requests.read().last().cloned() else {
        return;
    };
    state.open = true;
    state.title = req.title;
    state.mode = req.mode;
    state.purpose = Some(req.purpose);
    state.history.clear();
    state.search_query.clear();
    state.pending_search_seed = true;
    state.new_folder_open = false;
    state.new_folder_name.clear();
    state.selected_paths.clear();
    state.last_click = None;
    state.status_error = None;

    let mut filters = req.filters;
    if req.mode != FileDialogMode::PickFolder {
        if !filters.iter().any(|f| f.extensions.is_empty()) {
            filters.push(FileDialogFilter::new("All Files", &[]));
        }
    } else {
        filters.clear();
    }
    state.filters = filters;
    state.active_filter = 0;

    let start_dir = req
        .initial_dir
        .and_then(|d| {
            if d.is_dir() {
                Some(d)
            } else {
                d.parent().filter(|p| p.is_dir()).map(Path::to_path_buf)
            }
        })
        .or_else(|| {
            state
                .last_import_dir
                .as_ref()
                .filter(|p| p.is_dir())
                .cloned()
        })
        .or_else(|| {
            if *view_mode == AppViewMode::Workbench {
                project
                    .workspace_root
                    .parent()
                    .filter(|p| p.is_dir())
                    .map(Path::to_path_buf)
                    .or_else(|| project.workspace_root.is_dir().then(|| project.workspace_root.clone()))
            } else {
                None
            }
        })
        .unwrap_or_else(default_start_dir);

    state.navigate_to(start_dir, false);
    redraw.write(RequestRedraw);
}

fn handle_file_dialog_keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    q_path_input: Query<Entity, With<FileDialogPathInput>>,
    q_search_input: Query<Entity, With<FileDialogSearchInput>>,
    q_new_folder_input: Query<Entity, With<FileDialogNewFolderInput>>,
    mut state: ResMut<FileDialogState>,
    mut results: MessageWriter<FileDialogResult>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.open {
        return;
    }
    // Escape is routed through `DialogCloseRequested` (see `on_file_dialog_close_requested`).
    let focused = focus.get();
    let in_path = focused.is_some() && q_path_input.single().ok() == focused;
    let in_search = focused.is_some() && q_search_input.single().ok() == focused;
    let in_new_folder = focused.is_some() && q_new_folder_input.single().ok() == focused;

    if keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter) {
        if in_path {
            let target = PathBuf::from(state.path_input_text.trim());
            state.navigate_to(target, true);
        } else if in_new_folder {
            create_subfolder_in_dialog(&mut state);
        } else if !in_search
            && let Some((purpose, paths)) = state.confirm_paths()
        {
            results.write(FileDialogResult { purpose, paths });
        }
        redraw.write(RequestRedraw);
        return;
    }

    if !in_path && !in_search && !in_new_folder && keys.just_pressed(KeyCode::Backspace) {
        if let Some(parent) = state.current_dir.parent().map(Path::to_path_buf) {
            state.navigate_to(parent, true);
            redraw.write(RequestRedraw);
        }
    }
}

/// Mirrors `FileDialogState::open` (also written by `multi_window` when the detached window is
/// closed) into the shell before `sync_dialog_shells` computes the backdrop display.
fn sync_file_dialog_shell(
    state: Res<FileDialogState>,
    mut q_shell: Query<&mut DialogShell, With<FileDialogBackdrop>>,
) {
    for mut shell in &mut q_shell {
        if shell.open != state.open {
            shell.open = state.open;
        }
    }
}

/// Single close path for the close/Cancel buttons, Escape (`widgets::dialog_shell::escape_dialogs`,
/// after `OverlayStack` gives open overlays priority) and programmatic requests. Escape first
/// dismisses the inline New Folder bar when it is open.
fn on_file_dialog_close_requested(
    ev: On<DialogCloseRequested>,
    mut q_shell: Query<&mut DialogShell, With<FileDialogBackdrop>>,
    mut state: ResMut<FileDialogState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(mut shell) = q_shell.get_mut(ev.entity) else {
        return;
    };
    if ev.reason == DialogCloseReason::EscapeKey && state.open && state.new_folder_open {
        state.new_folder_open = false;
        state.bump();
    } else {
        state.close();
        shell.open = false;
    }
    redraw.write(RequestRedraw);
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn rebuild_file_dialog_on_change(
    mut state: ResMut<FileDialogState>,
    project: Res<EditorProject>,
    view_mode: Res<AppViewMode>,
    mut q_new_folder_bar: Query<&mut Node, With<FileDialogNewFolderBar>>,
    mut q_title: Query<&mut Text, With<FileDialogTitleText>>,
    mut q_status: Query<
        (&mut Text, &mut TextColor),
        (With<FileDialogStatusText>, Without<FileDialogTitleText>),
    >,
    mut q_confirm_text: Query<
        &mut Text,
        (
            With<FileDialogConfirmBtnText>,
            Without<FileDialogTitleText>,
            Without<FileDialogStatusText>,
        ),
    >,
    q_bookmarks: Query<Entity, With<FileDialogBookmarksBody>>,
    q_filters: Query<Entity, With<FileDialogFilterBar>>,
    q_entries: Query<Entity, With<FileDialogEntriesBody>>,
    mut q_scroll: Query<&mut ScrollPosition, With<FileDialogScrollArea>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if state.last_built_revision == state.revision {
        return;
    }
    state.last_built_revision = state.revision;
    redraw.write(RequestRedraw);

    if !state.open {
        return;
    }

    if let Ok(mut node) = q_new_folder_bar.single_mut() {
        node.display = if state.new_folder_open {
            Display::Flex
        } else {
            Display::None
        };
    }
    if let Ok(mut title) = q_title.single_mut() {
        title.0 = state.title.clone();
    }
    if let Ok(mut confirm_text) = q_confirm_text.single_mut() {
        confirm_text.0 = match state.mode {
            FileDialogMode::PickFolder => {
                if state.purpose == Some(FileDialogPurpose::AssetImportFolder) {
                    "Import Folder".to_string()
                } else {
                    "Select Folder".to_string()
                }
            }
            FileDialogMode::OpenFile => "Open".to_string(),
            FileDialogMode::OpenFiles => {
                let count = state.selected_paths.iter().filter(|p| p.is_file()).count();
                if count > 1 {
                    format!("Import ({count})")
                } else {
                    "Open".to_string()
                }
            }
        };
    }
    if let Ok((mut status, mut color)) = q_status.single_mut() {
        if let Some(err) = &state.status_error {
            status.0 = err.clone();
            color.0 = colors::PAUSE_AMBER;
        } else if state.selected_paths.is_empty() {
            status.0 = match state.mode {
                FileDialogMode::PickFolder => {
                    format!("Current folder: {}", state.current_dir.display())
                }
                FileDialogMode::OpenFile | FileDialogMode::OpenFiles => {
                    format!("{} items", state.entries.len())
                }
            };
            color.0 = colors::TEXT_MUTED;
        } else if state.selected_paths.len() == 1 {
            let p = state.selected_paths.iter().next().unwrap();
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned());
            status.0 = format!("Selected: {name}");
            color.0 = colors::TEXT_PRIMARY;
        } else {
            status.0 = format!("Selected: {} files", state.selected_paths.len());
            color.0 = colors::TEXT_PRIMARY;
        }
    }

    // Rebuild bookmarks
    if let Ok(bm_entity) = q_bookmarks.single() {
        commands.entity(bm_entity).despawn_children();
        let bookmarks = collect_bookmarks(
            (*view_mode == AppViewMode::Workbench).then_some(&project),
        );
        for (label, glyph, path) in bookmarks {
            let active = state.current_dir == path;
            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(7),
                        padding: UiRect::axes(px(8), px(5)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({if active { colors::ROW_SELECTED_BG } else { Color::NONE }})
                    FileDialogBookmarkBtn { path: {path} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_bookmark_press)
                    Children [
                        @{icons::icon(glyph, 13.0, if active { colors::GRAPH_NODE_SELECTED_BORDER } else { colors::TEXT_MUTED })}
                        --
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(bm_entity).add_child(row);
        }
    }

    // Rebuild filter chips
    if let Ok(filter_entity) = q_filters.single() {
        commands.entity(filter_entity).despawn_children();
        for (idx, filter) in state.filters.iter().enumerate() {
            let active = idx == state.active_filter;
            let lbl = filter.label.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(7), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                    FileDialogFilterChip(idx)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_filter_chip_press)
                    Children [
                        Text({lbl})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(filter_entity).add_child(chip);
        }
    }

    // Rebuild entries list
    if let Ok(entries_entity) = q_entries.single() {
        commands.entity(entries_entity).despawn_children();
        if state.entries.is_empty() {
            let empty_msg = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        padding: UiRect::all(px(18)),
                        justify_content: JustifyContent::Center,
                    }
                    Children [
                        Text("No matching items in this folder.")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(entries_entity).add_child(empty_msg);
        } else {
            let total_entries = state.entries.len();
            let page_count = dialog_page_count(total_entries);
            let page = state.page.min(page_count.saturating_sub(1));
            state.page = page;
            let (start_idx, end_idx) = dialog_page_bounds(total_entries, page);

            if page_count > 1 {
                let pager = spawn_dialog_pager_bar(
                    &mut commands,
                    start_idx + 1,
                    end_idx,
                    total_entries,
                    page,
                    page_count,
                );
                commands.entity(entries_entity).add_child(pager);
            }

            let multi_files = state.mode == FileDialogMode::OpenFiles;
            for entry in &state.entries[start_idx..end_idx] {
                let selected = state.selected_paths.contains(&entry.path);
                let glyph = if entry.is_dir {
                    Icon::Folder
                } else {
                    file_entry_icon(&entry.name)
                };
                let icon_color = if entry.is_dir {
                    colors::GRAPH_NODE_SELECTED_BORDER
                } else {
                    colors::TEXT_MUTED
                };
                let size_text = if entry.is_dir {
                    "Folder".to_string()
                } else {
                    format_file_size(entry.size_bytes)
                };
                let row_path = entry.path.clone();
                let is_dir = entry.is_dir;
                let name_str = entry.name.clone();

                let row = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::SpaceBetween,
                            padding: UiRect::axes(px(8), px(5)),
                            column_gap: px(8),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({if selected { colors::ROW_SELECTED_BG } else { Color::NONE }})
                        BorderColor::all(if selected { colors::ROW_SELECTED_BORDER } else { Color::NONE })
                        FileDialogRowBtn {
                            path: {row_path.clone()},
                            is_dir: {is_dir},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_entry_row_press)
                        Children [
                            Node {
                                flex_grow: 1.0,
                                min_width: px(0),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(7),
                                overflow: Overflow::clip(),
                            }
                            Pickable::IGNORE
                            Children [
                                @{icons::icon(glyph, 13.5, icon_color)}
                                --
                                Text({name_str})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(12.0),
                                }
                                TextColor({colors::TEXT_PRIMARY})
                                Pickable::IGNORE
                            ]
                            --
                            Text({size_text})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                    })
                    .id();

                if multi_files && !is_dir {
                    let check = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: px(16),
                                height: px(16),
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                                flex_shrink: 0.0,
                            }
                            BackgroundColor({if selected { colors::GRAPH_NODE_SELECTED_BORDER } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if selected { colors::GRAPH_NODE_SELECTED_BORDER } else { colors::PANEL_BORDER })
                            FileDialogRowCheckBtn { path: {row_path} }
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_entry_checkbox_press)
                            Children [
                                @{icons::icon(Icon::Check, 10.5, if selected { Color::WHITE } else { Color::NONE })}
                            ]
                        })
                        .id();
                    commands.entity(row).insert_children(0, &[check]);
                }

                commands.entity(entries_entity).add_child(row);
            }

            if page_count > 1 {
                let bottom_pager = spawn_dialog_pager_bar(
                    &mut commands,
                    start_idx + 1,
                    end_idx,
                    total_entries,
                    page,
                    page_count,
                );
                commands.entity(entries_entity).add_child(bottom_pager);
            }
        }
    }

    if (state.pending_path_seed || state.pending_scroll_top)
        && let Ok(mut scroll) = q_scroll.single_mut()
    {
        scroll.y = 0.0;
        state.pending_scroll_top = false;
    }
}

/// Seeds the path / search / new-folder inputs through `widgets::seed_text_field`, which writes
/// the editor buffer directly and records a `FieldSync::pending_seed` so the resulting
/// `TextEditChange` (and later caret moves) never echo back as user edits.
#[allow(clippy::type_complexity)]
fn seed_file_dialog_inputs(
    mut state: ResMut<FileDialogState>,
    mut q_path: Query<(&mut EditableText, &mut FieldSync), With<FileDialogPathInput>>,
    mut q_search: Query<
        (&mut EditableText, &mut FieldSync),
        (With<FileDialogSearchInput>, Without<FileDialogPathInput>),
    >,
    mut q_new_folder: Query<
        (Entity, &mut EditableText, &mut FieldSync),
        (
            With<FileDialogNewFolderInput>,
            Without<FileDialogPathInput>,
            Without<FileDialogSearchInput>,
        ),
    >,
    mut focus: ResMut<InputFocus>,
) {
    if !state.open {
        return;
    }
    if state.pending_path_seed
        && let Ok((mut editable, mut sync)) = q_path.single_mut()
    {
        let value = state.path_input_text.clone();
        seed_text_field(&mut editable, &mut sync, value);
        state.pending_path_seed = false;
    }
    if state.pending_search_seed
        && let Ok((mut editable, mut sync)) = q_search.single_mut()
    {
        let value = state.search_query.clone();
        seed_text_field(&mut editable, &mut sync, value);
        state.pending_search_seed = false;
    }
    if state.pending_new_folder_seed
        && let Ok((ent, mut editable, mut sync)) = q_new_folder.single_mut()
    {
        let value = state.new_folder_name.clone();
        seed_text_field(&mut editable, &mut sync, value);
        focus.set(ent, FocusCause::Navigated);
        state.pending_new_folder_seed = false;
    }
}

fn on_dialog_select_all_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    if state.mode != FileDialogMode::OpenFiles {
        return;
    }
    let files: Vec<PathBuf> = state
        .entries
        .iter()
        .filter(|e| !e.is_dir)
        .map(|e| e.path.clone())
        .collect();
    state.selected_paths.clear();
    state.selected_paths.extend(files);
    state.status_error = None;
    state.bump();
}

fn on_file_dialog_backdrop_clicked(
    mut ev: On<PointerClick>,
    dialogs: Query<&DialogShell, With<FileDialogBackdrop>>,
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

fn on_dialog_cancel_clicked(
    _: On<Activate>,
    q_backdrop: Query<Entity, With<FileDialogBackdrop>>,
    mut commands: Commands,
) {
    if let Ok(entity) = q_backdrop.single() {
        commands.trigger(DialogCloseRequested {
            entity,
            reason: DialogCloseReason::CloseButton,
        });
    }
}

fn on_dialog_confirm_clicked(
    _: On<Activate>,
    mut state: ResMut<FileDialogState>,
    mut results: MessageWriter<FileDialogResult>,
) {
    if let Some((purpose, paths)) = state.confirm_paths() {
        results.write(FileDialogResult { purpose, paths });
    }
}

fn on_nav_back_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    if let Some(prev) = state.history.pop() {
        state.navigate_to(prev, false);
    }
}

fn on_nav_up_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    if let Some(parent) = state.current_dir.parent().map(Path::to_path_buf) {
        state.navigate_to(parent, true);
    }
}

fn on_nav_refresh_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    state.reload_entries();
    state.bump();
}

/// Returns the user-typed value of a `FieldSync`-tracked input, or `None` for seeds and caret moves.
fn user_text_edit<M: Component>(
    target: Entity,
    q_input: &mut Query<(&EditableText, &mut FieldSync), With<M>>,
    focus: &InputFocus,
) -> Option<String> {
    let (editable, mut sync) = q_input.get_mut(target).ok()?;
    should_emit_text_edit(target, editable, &mut sync, focus)
}

fn on_path_input_changed(
    ev: On<TextEditChange>,
    mut q_input: Query<(&EditableText, &mut FieldSync), With<FileDialogPathInput>>,
    focus: Res<InputFocus>,
    mut state: ResMut<FileDialogState>,
) {
    if let Some(value) = user_text_edit(ev.event_target(), &mut q_input, &focus) {
        state.path_input_text = value;
    }
}

fn on_path_go_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    let target = PathBuf::from(state.path_input_text.trim());
    state.navigate_to(target, true);
}

fn on_search_input_changed(
    ev: On<TextEditChange>,
    mut q_input: Query<(&EditableText, &mut FieldSync), With<FileDialogSearchInput>>,
    focus: Res<InputFocus>,
    mut state: ResMut<FileDialogState>,
) {
    let Some(next) = user_text_edit(ev.event_target(), &mut q_input, &focus) else {
        return;
    };
    if state.search_query != next {
        state.search_query = next;
        state.page = 0;
        state.pending_scroll_top = true;
        state.reload_entries();
        state.bump();
    }
}

fn on_toggle_new_folder_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    state.new_folder_open = !state.new_folder_open;
    if state.new_folder_open {
        state.new_folder_name.clear();
        state.pending_new_folder_seed = true;
    }
    state.bump();
}

fn on_new_folder_name_changed(
    ev: On<TextEditChange>,
    mut q_input: Query<(&EditableText, &mut FieldSync), With<FileDialogNewFolderInput>>,
    focus: Res<InputFocus>,
    mut state: ResMut<FileDialogState>,
) {
    if let Some(value) = user_text_edit(ev.event_target(), &mut q_input, &focus) {
        state.new_folder_name = value;
    }
}

fn on_create_new_folder_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    create_subfolder_in_dialog(&mut state);
}

fn create_subfolder_in_dialog(state: &mut FileDialogState) {
    let name = state.new_folder_name.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        state.status_error = Some("Enter a valid folder name without path separators.".into());
        state.bump();
        return;
    }
    let target = state.current_dir.join(name);
    match fs::create_dir_all(&target) {
        Ok(()) => {
            state.new_folder_open = false;
            state.new_folder_name.clear();
            state.navigate_to(target, true);
        }
        Err(err) => {
            state.status_error = Some(format!("Failed to create folder: {err}"));
            state.bump();
        }
    }
}

fn on_toggle_hidden_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    state.show_hidden = !state.show_hidden;
    state.page = 0;
    state.pending_scroll_top = true;
    state.reload_entries();
    state.bump();
}

fn on_dialog_prev_page_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    if state.page > 0 {
        state.page -= 1;
        state.pending_scroll_top = true;
        state.bump();
    }
}

fn on_dialog_next_page_clicked(_: On<Activate>, mut state: ResMut<FileDialogState>) {
    let max_page = dialog_page_count(state.entries.len()).saturating_sub(1);
    if state.page < max_page {
        state.page += 1;
        state.pending_scroll_top = true;
        state.bump();
    }
}

fn dialog_page_count(total_entries: usize) -> usize {
    total_entries.div_ceil(MAX_VISIBLE_DIALOG_ROWS).max(1)
}

fn dialog_page_bounds(total_entries: usize, page: usize) -> (usize, usize) {
    let start = page.saturating_mul(MAX_VISIBLE_DIALOG_ROWS).min(total_entries);
    let end = start.saturating_add(MAX_VISIBLE_DIALOG_ROWS).min(total_entries);
    (start, end)
}

fn spawn_dialog_pager_bar(
    commands: &mut Commands,
    first_item: usize,
    last_item: usize,
    total_entries: usize,
    page: usize,
    page_count: usize,
) -> Entity {
    let summary = format!(
        "Showing {first_item}-{last_item} of {total_entries} (Page {}/{page_count})",
        page + 1
    );
    let has_prev = page > 0;
    let has_next = page + 1 < page_count;
    let prev_variant = if has_prev {
        ButtonVariant::Normal
    } else {
        ButtonVariant::Plain
    };
    let next_variant = if has_next {
        ButtonVariant::Normal
    } else {
        ButtonVariant::Plain
    };
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(8), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
                margin: UiRect::vertical(px(2)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({summary})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Children [
                    @FeathersButton {
                        @caption: bsn! { @caption("Prev") },
                        @variant: prev_variant,
                    }
                    on(on_dialog_prev_page_clicked)
                    --
                    @FeathersButton {
                        @caption: bsn! { @caption("Next") },
                        @variant: next_variant,
                    }
                    on(on_dialog_next_page_clicked)
                ]
            ]
        })
        .id()
}

fn on_bookmark_press(
    mut press: On<PointerPress>,
    q_btns: Query<&FileDialogBookmarkBtn>,
    mut state: ResMut<FileDialogState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        let path = btn.path.clone();
        state.navigate_to(path, true);
        press.propagate(false);
    }
}

fn on_filter_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&FileDialogFilterChip>,
    mut state: ResMut<FileDialogState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&FileDialogFilterChip(idx)) = q_chips.get(press.event_target())
        && idx < state.filters.len()
    {
        state.active_filter = idx;
        state.page = 0;
        state.pending_scroll_top = true;
        state.reload_entries();
        state.bump();
        press.propagate(false);
    }
}

fn on_entry_checkbox_press(
    mut press: On<PointerPress>,
    q_checks: Query<&FileDialogRowCheckBtn>,
    mut state: ResMut<FileDialogState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_checks.get(press.event_target()) {
        if state.selected_paths.contains(&btn.path) {
            state.selected_paths.remove(&btn.path);
        } else {
            state.selected_paths.insert(btn.path.clone());
        }
        state.status_error = None;
        state.bump();
        press.propagate(false);
    }
}

fn on_entry_row_press(
    mut press: On<PointerPress>,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    q_rows: Query<&FileDialogRowBtn>,
    mut state: ResMut<FileDialogState>,
    mut results: MessageWriter<FileDialogResult>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(row) = q_rows.get(press.event_target()) else {
        return;
    };
    press.propagate(false);

    let now = time.elapsed_secs_f64();
    let is_double = state
        .last_click
        .as_ref()
        .is_some_and(|(prev_path, prev_t)| *prev_path == row.path && (now - *prev_t) <= 0.45);
    state.last_click = Some((row.path.clone(), now));

    if row.is_dir {
        if is_double || state.mode != FileDialogMode::PickFolder {
            // In file-picking modes, single click on a directory selects or double-click enters;
            // to match Blender/Godot muscle memory, double-click enters in all modes,
            // and in PickFolder single-click selects the folder so "Select Folder" picks it cleanly.
            if is_double {
                state.navigate_to(row.path.clone(), true);
                return;
            }
        }
        state.selected_paths.clear();
        state.selected_paths.insert(row.path.clone());
        state.status_error = None;
        state.bump();
        return;
    }

    let additive = state.mode == FileDialogMode::OpenFiles
        && (keys.pressed(KeyCode::ControlLeft)
            || keys.pressed(KeyCode::ControlRight)
            || keys.pressed(KeyCode::SuperLeft)
            || keys.pressed(KeyCode::SuperRight)
            || keys.pressed(KeyCode::ShiftLeft)
            || keys.pressed(KeyCode::ShiftRight));

    if additive {
        if state.selected_paths.contains(&row.path) {
            state.selected_paths.remove(&row.path);
        } else {
            state.selected_paths.insert(row.path.clone());
        }
    } else {
        state.selected_paths.clear();
        state.selected_paths.insert(row.path.clone());
    }
    state.status_error = None;

    if is_double && !additive {
        if let Some((purpose, paths)) = state.confirm_paths() {
            results.write(FileDialogResult { purpose, paths });
        }
        return;
    }
    state.bump();
}

fn default_start_dir() -> PathBuf {
    user_home_dir()
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn collect_bookmarks(project: Option<&EditorProject>) -> Vec<(String, Icon, PathBuf)> {
    let mut out = Vec::new();
    let mut push_unique = |label: &str, icon: Icon, path: PathBuf| {
        if !path.is_dir() {
            return;
        }
        let canon = canonicalize_clean(&path);
        if !out.iter().any(|(_, _, p)| *p == canon) {
            out.push((label.to_string(), icon, canon));
        }
    };

    if let Some(proj) = project {
        push_unique("Project Assets", Icon::FolderOpen, proj.root.clone());
        push_unique("Workspace", Icon::Briefcase, proj.workspace_root.clone());
    }
    if let Some(home) = user_home_dir() {
        push_unique("Home", Icon::House, home.clone());
        push_unique("Desktop", Icon::Monitor, home.join("Desktop"));
        push_unique("Documents", Icon::FileText, home.join("Documents"));
        push_unique("Downloads", Icon::Download, home.join("Downloads"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        push_unique("Current Dir", Icon::Folder, cwd);
    }
    out
}

fn read_directory_entries(
    dir: &Path,
    mode: FileDialogMode,
    filter: Option<&FileDialogFilter>,
    search: &str,
    show_hidden: bool,
) -> Result<Vec<DirEntryRow>, String> {
    let base_dir = canonicalize_clean(dir);
    let read =
        fs::read_dir(&base_dir).map_err(|err| format!("Cannot open `{}`: {err}", dir.display()))?;
    let needle = search.trim().to_ascii_lowercase();
    let mut rows = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        if !needle.is_empty() && !name.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        let path = base_dir.join(&name);
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        let is_dir = if file_type.is_symlink() {
            fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false)
        } else {
            file_type.is_dir()
        };
        if !is_dir {
            if mode == FileDialogMode::PickFolder {
                continue;
            }
            if let Some(f) = filter
                && !f.matches_file_name(&name)
            {
                continue;
            }
        }
        let size_bytes = if is_dir {
            0
        } else {
            entry.metadata().map(|m| m.len()).unwrap_or(0)
        };
        rows.push(DirEntryRow {
            name,
            path,
            is_dir,
            size_bytes,
        });
    }
    rows.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(rows)
}

fn file_entry_icon(file_name: &str) -> Icon {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".char.hson") {
        Icon::User
    } else if lower.ends_with(".texture.hson")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".bmp")
        || lower.ends_with(".tga")
        || lower.ends_with(".ico")
        || lower.ends_with(".icns")
    {
        Icon::Image
    } else if lower.ends_with(".music.hson")
        || lower.ends_with(".sfx.hson")
        || lower.ends_with(".voice.hson")
        || lower.ends_with(".voices.hson")
        || lower.ends_with(".ogg")
        || lower.ends_with(".wav")
        || lower.ends_with(".mp3")
        || lower.ends_with(".flac")
        || lower.ends_with(".opus")
    {
        Icon::Music
    } else if lower.ends_with(".movie.hson")
        || lower.ends_with(".webm")
        || lower.ends_with(".mkv")
        || lower.ends_with(".mp4")
        || lower.ends_with(".mov")
        || lower.ends_with(".m4v")
    {
        Icon::Film
    } else if lower.ends_with(".font.hson")
        || lower.ends_with(".ttf")
        || lower.ends_with(".otf")
        || lower.ends_with(".ttc")
    {
        Icon::Type
    } else if lower.ends_with(".csv") {
        Icon::Languages
    } else if lower.ends_with(".hks") || lower.ends_with(".hson") {
        Icon::FileCode
    } else {
        Icon::File
    }
}

fn format_file_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compound_extension_filters_match_hson_descriptors_and_raw_assets() {
        let char_filter = FileDialogFilter::new("Character (.char.hson)", &["char.hson"]);
        assert!(char_filter.matches_file_name("Alice.char.hson"));
        assert!(!char_filter.matches_file_name("Background_001.texture.hson"));
        assert!(!char_filter.matches_file_name("settings.hson"));

        let tex_filter = FileDialogFilter::new("Textures", &["texture.hson", "png", "webp"]);
        assert!(tex_filter.matches_file_name("Background_001.texture.hson"));
        assert!(tex_filter.matches_file_name("hero.PNG"));
        assert!(!tex_filter.matches_file_name("track.ogg"));

        let all = FileDialogFilter::new("All Files", &[]);
        assert!(all.matches_file_name("anything.xyz"));
    }

    #[test]
    fn directory_listing_sorts_folders_first_and_respects_filter_and_search() {
        let tmp = std::env::temp_dir().join(format!("hiraku_file_dialog_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("z_folder")).unwrap();
        fs::create_dir_all(tmp.join("a_folder")).unwrap();
        fs::write(tmp.join("b.png"), b"png").unwrap();
        fs::write(tmp.join("a.char.hson"), b".{}").unwrap();
        fs::write(tmp.join(".hidden.png"), b"hid").unwrap();

        let filter = FileDialogFilter::new("Images", &["png"]);
        let rows = read_directory_entries(&tmp, FileDialogMode::OpenFiles, Some(&filter), "", false)
            .unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["a_folder", "z_folder", "b.png"]);

        let folders_only =
            read_directory_entries(&tmp, FileDialogMode::PickFolder, None, "", false).unwrap();
        let folder_names: Vec<&str> = folders_only.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(folder_names, vec!["a_folder", "z_folder"]);

        let with_hidden =
            read_directory_entries(&tmp, FileDialogMode::OpenFiles, Some(&filter), "hid", true)
                .unwrap();
        assert_eq!(with_hidden.len(), 1);
        assert_eq!(with_hidden[0].name, ".hidden.png");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn paging_bounds_cap_large_directories_to_max_visible_rows() {
        assert_eq!(dialog_page_count(0), 1);
        assert_eq!(dialog_page_count(MAX_VISIBLE_DIALOG_ROWS), 1);
        assert_eq!(dialog_page_count(MAX_VISIBLE_DIALOG_ROWS + 1), 2);
        assert_eq!(dialog_page_count(5000), 25);

        assert_eq!(dialog_page_bounds(5000, 0), (0, 200));
        assert_eq!(dialog_page_bounds(5000, 1), (200, 400));
        assert_eq!(dialog_page_bounds(5000, 24), (4800, 5000));
        assert_eq!(dialog_page_bounds(250, 1), (200, 250));
    }

    fn dialog_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(AppViewMode::Hub)
        .insert_resource(EditorProject::load_embedded_demo())
        .add_message::<RequestRedraw>()
        .add_plugins((crate::ui::widgets::EditorWidgetsPlugin, FileDialogPlugin));
        let backdrop = app
            .world_mut()
            .spawn_scene(file_dialog_overlay_scene())
            .expect("spawn file dialog overlay scene")
            .id();
        (app, backdrop)
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hiraku_file_dialog_{tag}_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("child")).unwrap();
        fs::write(dir.join("a.png"), b"png").unwrap();
        dir
    }

    fn open_dialog(app: &mut App, dir: &Path) {
        app.world_mut().write_message(OpenFileDialogRequest {
            title: "Select".into(),
            mode: FileDialogMode::OpenFile,
            initial_dir: Some(dir.to_path_buf()),
            filters: Vec::new(),
            purpose: FileDialogPurpose::HubImportProject,
        });
        app.update();
        assert!(app.world().resource::<FileDialogState>().open);
    }

    fn press_escape(app: &mut App) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    }

    fn display(app: &App, entity: Entity) -> Option<Display> {
        app.world().get::<Node>(entity).map(|n| n.display)
    }

    fn single<M: Component>(world: &mut World) -> Entity {
        world.query_filtered::<Entity, With<M>>().single(world).unwrap()
    }

    /// Runs Bevy's real `apply_text_edits`, which triggers `TextEditChange` for every
    /// `EditableText` with a stale generation (exactly like a seed, caret move or edit).
    fn text_change(world: &mut World) {
        use bevy::ecs::system::RunSystemOnce;
        world.init_resource::<bevy::text::FontCx>();
        world.init_resource::<bevy::text::LayoutCx>();
        world.init_resource::<bevy::clipboard::Clipboard>();
        world.run_system_once(bevy::text::apply_text_edits).unwrap();
        world.flush();
    }

    #[test]
    fn file_dialog_shell_owns_display_and_escape_close_requests_close_it() {
        let dir = scratch_dir("escape");
        let (mut app, backdrop) = dialog_app();
        let shell = *app.world().get::<DialogShell>(backdrop).expect("DialogShell");
        assert_eq!(shell.host, DialogHost::Detachable(DetachablePanel::FilePicker));
        let world = app.world_mut();
        let scroll = single::<FileDialogScrollArea>(world);
        assert!(world.get::<ScrollArea>(scroll).is_some());
        assert!(
            world
                .get::<crate::ui::widgets::ScrollContainer>(scroll)
                .is_none()
        );

        open_dialog(&mut app, &dir);
        assert!(app.world().get::<DialogShell>(backdrop).unwrap().open);
        assert_eq!(display(&app, backdrop), Some(Display::Flex));

        app.world_mut().trigger(DialogCloseRequested {
            entity: backdrop,
            reason: DialogCloseReason::EscapeKey,
        });
        assert!(!app.world().resource::<FileDialogState>().open);
        app.update();
        assert_eq!(display(&app, backdrop), Some(Display::None));

        // Escape first dismisses the inline New Folder bar, then closes the dialog.
        open_dialog(&mut app, &dir);
        {
            let mut state = app.world_mut().resource_mut::<FileDialogState>();
            state.new_folder_open = true;
            state.bump();
        }
        app.update();
        press_escape(&mut app);
        let state = app.world().resource::<FileDialogState>();
        assert!(state.open && !state.new_folder_open);
        press_escape(&mut app);
        assert!(!app.world().resource::<FileDialogState>().open);
        assert_eq!(display(&app, backdrop), Some(Display::None));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_overlay_takes_escape_priority_over_file_dialog() {
        let dir = scratch_dir("overlay");
        let (mut app, backdrop) = dialog_app();
        open_dialog(&mut app, &dir);
        let overlay = app.world_mut().spawn(Node::default()).id();
        app.world_mut()
            .resource_mut::<crate::ui::widgets::OverlayStack>()
            .push(overlay, None);

        press_escape(&mut app);
        assert!(app.world().get_entity(overlay).is_err(), "first Escape dismisses the overlay");
        assert!(app.world().resource::<FileDialogState>().open);
        assert_eq!(display(&app, backdrop), Some(Display::Flex));

        press_escape(&mut app);
        assert!(!app.world().resource::<FileDialogState>().open);
        assert_eq!(display(&app, backdrop), Some(Display::None));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn field_sync_seeding_and_caret_moves_emit_no_text_edits() {
        let dir = scratch_dir("seed");
        let (mut app, _) = dialog_app();
        open_dialog(&mut app, &dir);
        let seeded = canonicalize_clean(&dir).to_string_lossy().into_owned();
        let world = app.world_mut();
        let path = single::<FileDialogPathInput>(world);
        let search = single::<FileDialogSearchInput>(world);
        assert_eq!(world.get::<EditableText>(path).unwrap().value().to_string(), seeded);
        assert_eq!(world.get::<FieldSync>(path).unwrap().last_committed, seeded);

        // Worst case: the seeded field is focused when its TextEditChange arrives.
        world
            .resource_mut::<InputFocus>()
            .set(path, FocusCause::Navigated);
        world.resource_mut::<FileDialogState>().path_input_text = "sentinel".into();
        let revision = world.resource::<FileDialogState>().revision;
        text_change(world);
        assert_eq!(world.get::<FieldSync>(path).unwrap().pending_seed, None);
        // A caret move re-triggers TextEditChange with an unchanged value.
        text_change(world);
        assert_eq!(world.resource::<FileDialogState>().path_input_text, "sentinel");

        world
            .resource_mut::<InputFocus>()
            .set(search, FocusCause::Navigated);
        text_change(world);
        assert_eq!(world.resource::<FileDialogState>().revision, revision);
        assert!(world.resource::<FileDialogState>().search_query.is_empty());

        // Real user typing in the focused field is still forwarded.
        world
            .resource_mut::<InputFocus>()
            .set(path, FocusCause::Navigated);
        world
            .get_mut::<EditableText>(path)
            .unwrap()
            .editor_mut()
            .set_text("/typed");
        text_change(world);
        assert_eq!(world.resource::<FileDialogState>().path_input_text, "/typed");
        let _ = fs::remove_dir_all(&dir);
    }
}
