//! Unity Hub-inspired Start Screen (`Hiraku Hub`) built with Bevy 0.20 `bsn!`,
//! official `bevy_feathers` widgets, and Lucide icons.
//!
//! Features:
//! - Left sidebar card: `Projects` and `Settings` tabs
//! - Right main card (`Projects`): Search bar, `Import` button, primary `+ New project` button,
//!   project list table (star, icon, name + path, Workspace/Assets pill, resolution, modified time,
//!   remove button), and centered empty state with `Import project` + `+ New project` buttons
//! - `Settings` view: default projects folder picker, default canvas resolution presets,
//!   default editor toggles, and `hub.hson` storage info
//! - `New Project` modal dialog scaffolding `<root>/project.hson`, `project/`, `temp/`, `build/`, `.gitignore`

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bevy::{
    app::PropagateOver,
    asset::RenderAssetUsages,
    ecs::system::SystemParam,
    feathers::{
        constants::fonts,
        controls::{
            ButtonVariant, FeathersButton, FeathersTextInput, FeathersTextInputContainer,
            FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
        theme::ThemedText,
    },
    image::{CompressedImageFormats, ImageSampler, ImageType},
    input::mouse::{MouseScrollUnit, MouseWheel},
    input_focus::{FocusCause, InputFocus},
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui_widgets::Activate,
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};
use hiraku_engine::runtime_control::RuntimeControl;

use crate::i18n::{EditorLanguage, LanguageState, LocalizedText, tr};
use crate::icons::{self, Icon};
use crate::layout::{EditorLayoutState, Tooltip};
use crate::model::{
    EditorProject, HubConfig, HubProjectSummary, ProjectStructure, ensure_silent_standby_project,
    format_relative_time, scaffold_new_project,
};
use crate::theme::{EditorPalette, ThemeLockedColor, ThemeManager, ThemePreference, colors};
use crate::ui::file_dialog::{
    FileDialogMode, FileDialogPurpose, FileDialogResult, FileDialogState, OpenFileDialogRequest,
};
use crate::ui::window_chrome::{
    MACOS_TRAFFIC_LIGHT_PADDING, WindowDragRegion, on_titlebar_drag_press, window_controls_scene,
};
use crate::ui::viewport::ViewportPlaybackState;

const HUB_CANVAS_BG: Color = colors::HUB_CANVAS_BG;
const HUB_CARD_BG: Color = colors::HUB_CARD_BG;
const HUB_CARD_BORDER: Color = colors::HUB_CARD_BORDER;
const HUB_SIDEBAR_ACTIVE: Color = colors::HUB_SIDEBAR_ACTIVE;
const HUB_ROW_BORDER: Color = colors::HUB_ROW_BORDER;
const HUB_BLUE_ACCENT: Color = Color::srgb(0.24, 0.52, 0.94);

/// Standard canvas resolution presets shared between New Project and Project Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CanvasSizePreset {
    P720,
    #[default]
    P1080,
    P2160,
    Custom,
}

impl CanvasSizePreset {
    pub const ALL: [Self; 4] = [Self::P720, Self::P1080, Self::P2160, Self::Custom];

    pub const fn dimensions(self) -> Option<(u32, u32)> {
        match self {
            Self::P720 => Some((1280, 720)),
            Self::P1080 => Some((1920, 1080)),
            Self::P2160 => Some((3840, 2160)),
            Self::Custom => None,
        }
    }

    pub const fn from_dimensions(size: (u32, u32)) -> Self {
        match size {
            (1280, 720) => Self::P720,
            (1920, 1080) => Self::P1080,
            (3840, 2160) => Self::P2160,
            _ => Self::Custom,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::P720 => tr("new_project.preset_720p"),
            Self::P1080 => tr("new_project.preset_1080p"),
            Self::P2160 => tr("new_project.preset_2160p"),
            Self::Custom => tr("new_project.preset_custom"),
        }
    }
}

pub fn validate_canvas_dimensions(w_text: &str, h_text: &str) -> Result<(u32, u32), String> {
    let w: u32 = w_text
        .trim()
        .parse()
        .map_err(|_| format!("Invalid canvas width `{}`", w_text.trim()))?;
    let h: u32 = h_text
        .trim()
        .parse()
        .map_err(|_| format!("Invalid canvas height `{}`", h_text.trim()))?;
    if !(320..=16384).contains(&w) || !(240..=16384).contains(&h) {
        return Err("Canvas size must be between 320×240 and 16384×16384.".to_string());
    }
    Ok((w, h))
}

/// Top-level application screen mode: Start Screen (`Hub`) vs active Editor (`Workbench`).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppViewMode {
    #[default]
    Hub,
    Workbench,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HubTab {
    #[default]
    Projects,
    Settings,
}

/// Request message to open any valid Hiraku project directory into the Editor Workbench.
#[derive(Message, Clone, Debug)]
pub struct OpenProjectRequest {
    pub dir: PathBuf,
    pub initial_script: Option<String>,
}

/// Request message to flush state and return from Editor Workbench to the Hiraku Hub Start Screen.
#[derive(Message, Clone, Copy, Debug)]
pub struct ReturnToHubRequest;

/// Persistent UI state for the Hiraku Hub Start Screen.
#[derive(Resource)]
pub struct HubState {
    pub config: HubConfig,
    pub tab: HubTab,
    pub search_query: String,
    pub new_modal_open: bool,
    pub new_name: String,
    pub new_location: PathBuf,
    pub new_canvas: (u32, u32),
    pub new_canvas_preset: CanvasSizePreset,
    pub new_custom_w: String,
    pub new_custom_h: String,
    pub status_message: Option<(bool, String)>,
    pub pending_name_seed: bool,
    pub pending_location_seed: bool,
    pub pending_custom_canvas_seed: bool,
    pub revision: u64,
}

impl HubState {
    pub fn load() -> Self {
        let config = HubConfig::load();
        let new_location = config.default_projects_dir.clone();
        let new_canvas = config.default_canvas_size;
        let new_canvas_preset = CanvasSizePreset::from_dimensions(new_canvas);
        Self {
            config,
            tab: HubTab::Projects,
            search_query: String::new(),
            new_modal_open: false,
            new_name: "My Visual Novel".to_string(),
            new_location,
            new_canvas,
            new_canvas_preset,
            new_custom_w: new_canvas.0.to_string(),
            new_custom_h: new_canvas.1.to_string(),
            status_message: None,
            pending_name_seed: false,
            pending_location_seed: false,
            pending_custom_canvas_seed: false,
            revision: 1,
        }
    }

    pub fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn set_error(&mut self, msg: impl Into<String>) {
        self.status_message = Some((true, msg.into()));
        self.bump();
    }

    pub fn open_new_modal(&mut self) {
        self.new_location = self.config.default_projects_dir.clone();
        self.new_canvas = self.config.default_canvas_size;
        self.new_canvas_preset = CanvasSizePreset::from_dimensions(self.new_canvas);
        self.new_custom_w = self.new_canvas.0.to_string();
        self.new_custom_h = self.new_canvas.1.to_string();
        self.new_name = next_available_project_name(&self.new_location, "My Visual Novel");
        self.status_message = None;
        self.new_modal_open = true;
        self.pending_name_seed = true;
        self.pending_location_seed = true;
        self.pending_custom_canvas_seed = true;
        self.bump();
    }
}

#[derive(Resource, Default)]
struct HubSyncState {
    last_revision: u64,
    last_lang_revision: u64,
    last_theme_revision: u64,
    last_view_mode: Option<AppViewMode>,
}

#[derive(Resource, Default)]
struct HubIconCache {
    handles: HashMap<PathBuf, Option<Handle<Image>>>,
}

impl HubIconCache {
    fn get_or_load(&mut self, path: &Path, images: &mut Assets<Image>) -> Option<Handle<Image>> {
        if let Some(cached) = self.handles.get(path) {
            return cached.clone();
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let loaded = std::fs::read(path).ok().and_then(|bytes| {
            let mut img = Image::from_buffer(
                &bytes,
                ImageType::Extension(&ext),
                CompressedImageFormats::NONE,
                true,
                ImageSampler::linear(),
                RenderAssetUsages::RENDER_WORLD,
            )
            .ok()?;
            img.sampler = ImageSampler::linear();
            Some(images.add(img))
        });
        self.handles.insert(path.to_path_buf(), loaded.clone());
        loaded
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct HubRootNode;

#[derive(Component, Default, Clone, Copy)]
struct HubNavItem(HubTab);

#[derive(Component, Default, Clone, Copy)]
struct HubProjectsView;

#[derive(Component, Default, Clone, Copy)]
struct HubSettingsView;

#[derive(Component, Default, Clone, Copy)]
struct HubSearchInput;

#[derive(Component, Default, Clone, Copy)]
struct HubStatusBanner;

#[derive(Component, Default, Clone, Copy)]
struct HubStatusBannerLabel;

#[derive(Component, Default, Clone, Copy)]
struct HubProjectsTableHeader;

#[derive(Component, Default, Clone, Copy)]
struct HubProjectsScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct HubProjectsListContainer;

#[derive(Component, Default, Clone, Copy)]
struct HubSettingsContainer;

#[derive(Component, Default, Clone, Copy)]
struct HubNewProjectModal;

#[derive(Component, Default, Clone, Copy)]
struct HubNewNameInput;

#[derive(Component, Default, Clone, Copy)]
struct HubNewLocationInput;

#[derive(Component, Default, Clone, Copy)]
struct HubNewCustomCanvasRow;

#[derive(Component, Default, Clone, Copy)]
struct HubNewCustomWidthInput;

#[derive(Component, Default, Clone, Copy)]
struct HubNewCustomHeightInput;

#[derive(Component, Default, Clone, Copy)]
struct HubNewPreviewLabel;

#[derive(Component, Default, Clone, Copy)]
struct HubNewModalErrorLabel;

#[derive(Component, Default, Clone)]
struct HubProjectRow {
    path: PathBuf,
    exists: bool,
}

#[derive(Component, Default, Clone)]
struct HubStarButton(PathBuf);

#[derive(Component, Default, Clone)]
struct HubRemoveButton(PathBuf);

#[derive(Component, Default, Clone, Copy)]
struct ModalResolutionChip(CanvasSizePreset);

#[derive(Component, Default, Clone, Copy)]
pub struct SettingsLanguageChip(pub EditorLanguage);

#[derive(Component, Default, Clone, Copy)]
pub struct SettingsThemeChip(pub ThemePreference);

#[derive(Component, Default, Clone, Copy)]
pub struct SettingsWordWrapToggle;

pub struct StartScreenPlugin;

impl Plugin for StartScreenPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenProjectRequest>()
            .add_message::<ReturnToHubRequest>()
            .init_resource::<HubSyncState>()
            .init_resource::<HubIconCache>()
            .add_systems(
                Update,
                (
                    handle_open_project_requests,
                    handle_return_to_hub_requests,
                    handle_hub_file_dialog_results,
                    rebuild_hub_on_change,
                    seed_new_project_name_input,
                    handle_hub_scroll_and_keys,
                )
                    .chain(),
            );
    }
}

/// Top-level Unity Hub-style Start Screen UI tree (`HubRootNode`).
pub fn start_screen_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            overflow: Overflow::clip(),
        }
        HubRootNode
        BackgroundColor({HUB_CANVAS_BG})
        Children [
            // Top bar (frameless draggable titlebar; macOS reserves traffic lights on left, Windows/Linux show controls on right)
            Node {
                width: percent(100),
                height: px(42),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect {
                    left: px(if MACOS_TRAFFIC_LIGHT_PADDING > 0.0 {
                        MACOS_TRAFFIC_LIGHT_PADDING + 8.0
                    } else {
                        16.0
                    }),
                    right: px(8.0),
                    top: px(0.0),
                    bottom: px(0.0),
                },
            }
            WindowDragRegion
            on(on_titlebar_drag_press)
            Children [
                Text("Hiraku Editor")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(14.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
                --
                @window_controls_scene(false)
            ]
            --
            // Two-column rounded-card layout: Left Sidebar + Right Main Content
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Stretch,
                padding: UiRect {
                    left: px(12),
                    right: px(12),
                    top: px(0),
                    bottom: px(12),
                },
                column_gap: px(10),
            }
            Children [
                // Left sidebar card (`Projects` & `Settings`)
                Node {
                    width: px(190),
                    height: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(10)),
                    row_gap: px(4),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({HUB_CARD_BG})
                BorderColor::all(HUB_CARD_BORDER)
                Children [
                    @sidebar_nav_button(HubTab::Projects, Icon::Folder, "Projects", "hub.projects")
                    --
                    @sidebar_nav_button(HubTab::Settings, Icon::Settings, "Settings", "hub.settings")
                ]
                --
                // Right main card
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: percent(100),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({HUB_CARD_BG})
                BorderColor::all(HUB_CARD_BORDER)
                Children [
                    // === Projects View ===
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                    }
                    HubProjectsView
                    Children [
                        // Header bar: Title + Search + Import + New project
                        Node {
                            width: percent(100),
                            height: px(64),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::SpaceBetween,
                            padding: UiRect::horizontal(px(22)),
                            column_gap: px(12),
                        }
                        Children [
                            Text("Projects")
                            LocalizedText("hub.projects")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(22.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            --
                            Node {
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(8),
                            }
                            Children [
                                @FeathersTextInputContainer
                                Node {
                                    width: px(196),
                                    height: px(32),
                                    flex_grow: 0.0,
                                    align_items: AlignItems::Center,
                                    column_gap: px(6),
                                    padding: UiRect::horizontal(px(8)),
                                }
                                Children [
                                    @{icons::icon(Icon::Search, 13.0, colors::TEXT_MUTED)}
                                    --
                                    @FeathersTextInput
                                    HubSearchInput
                                    InheritableFont {
                                        font: fonts::REGULAR,
                                        font_size: FontSize::Px(12.5),
                                    }
                                    on(on_hub_search_changed)
                                ]
                                --
                                @FeathersButton {
                                    @caption: bsn_list! {
                                        @{icons::button_icon(Icon::FolderOpen, 13.5)}
                                        --
                                        Node { margin: UiRect::left(px(6)) }
                                        @caption("Import")
                                    },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Import existing Hiraku project from disk")
                                on(on_import_project_clicked)
                                --
                                @FeathersButton {
                                    @caption: bsn_list! {
                                        @{icons::button_icon(Icon::Plus, 14.0)}
                                        --
                                        Node { margin: UiRect::left(px(5)) }
                                        @caption("New project")
                                    },
                                    @variant: ButtonVariant::Primary,
                                }
                                Tooltip("Create a new Hiraku workspace project")
                                on(on_open_new_modal_clicked)
                            ]
                        ]
                        --
                        // Optional feedback banner (hidden when None)
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::None,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            padding: UiRect::axes(px(22), px(8)),
                            border: UiRect::vertical(px(1)),
                        }
                        HubStatusBanner
                        BackgroundColor({Color::srgba(0.45, 0.14, 0.14, 0.32)})
                        BorderColor::all(colors::ERROR_RED.with_alpha(0.45))
                        Children [
                            Text("")
                            HubStatusBannerLabel
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                        ]
                        --
                        // Table column header row
                        Node {
                            width: percent(100),
                            height: px(34),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(22)),
                            column_gap: px(12),
                            border: UiRect::bottom(px(1)),
                        }
                        HubProjectsTableHeader
                        BorderColor::all(HUB_ROW_BORDER)
                        Children [
                            Node { width: px(24), flex_shrink: 0.0, justify_content: JustifyContent::Center }
                            Children [ @{icons::icon(Icon::Star, 12.0, colors::TEXT_MUTED)} ]
                            --
                            Node { flex_grow: 1.0, flex_basis: px(0), min_width: px(0) }
                            Children [
                                Text("Name")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(11.5),
                                }
                                TextColor({colors::TEXT_MUTED})
                            ]
                            --
                            Node { width: px(108), flex_shrink: 0.0 }
                            Children [
                                Text("Resolution")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(11.5),
                                }
                                TextColor({colors::TEXT_MUTED})
                            ]
                            --
                            Node { width: px(100), flex_shrink: 0.0 }
                            Children [
                                Text("Modified")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(11.5),
                                }
                                TextColor({colors::TEXT_MUTED})
                            ]
                            --
                            Node { width: px(42), flex_shrink: 0.0 }
                        ]
                        --
                        // Scrollable projects list or centered empty state
                        Node {
                            width: percent(100),
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_height: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            overflow: Overflow::scroll_y(),
                        }
                        HubProjectsScrollArea
                        Children [
                            Node {
                                width: percent(100),
                                flex_shrink: 0.0,
                                display: Display::Flex,
                                flex_direction: FlexDirection::Column,
                            }
                            HubProjectsListContainer
                        ]
                    ]
                    --
                    // === Settings View ===
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::scroll_y(),
                    }
                    HubSettingsView
                    Children [
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::all(px(24)),
                            row_gap: px(18),
                        }
                        HubSettingsContainer
                    ]
                ]
            ]
            --
            // === New Project Modal Dialog ===
            @new_project_modal_scene()
        ]
    }
}

fn sidebar_nav_button(
    tab: HubTab,
    glyph: Icon,
    label: &'static str,
    i18n_key: &'static str,
) -> impl Scene {
    let is_default_active = tab == HubTab::Projects;
    let bg = if is_default_active {
        HUB_SIDEBAR_ACTIVE
    } else {
        Color::NONE
    };
    let fg = if is_default_active {
        colors::TEXT_PRIMARY
    } else {
        colors::TEXT_MUTED
    };
    bsn! {
        Node {
            width: percent(100),
            height: px(36),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            padding: UiRect::horizontal(px(12)),
            column_gap: px(10),
            border_radius: BorderRadius::all(px(6)),
        }
        HubNavItem(tab)
        BackgroundColor({bg})
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_nav_item_press)
        on(on_nav_item_over)
        on(on_nav_item_out)
        Children [
            @{icons::icon(glyph, 15.0, fg)}
            --
            Text({label})
            LocalizedText(i18n_key)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(13.5),
            }
            TextColor({fg})
            Pickable::IGNORE
        ]
    }
}

fn new_project_modal_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
            display: Display::None,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
        }
        ZIndex(95)
        HubNewProjectModal
        BackgroundColor({Color::srgba(0.0, 0.0, 0.0, 0.62)})
        Pickable::default()
        Children [
            Node {
                width: px(548),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(22)),
                row_gap: px(14),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(10)),
            }
            BackgroundColor({colors::HUB_MODAL_BG})
            BorderColor::all(colors::HUB_MODAL_BORDER)
            Children [
                // Header
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                    }
                    Children [
                        @{icons::icon(Icon::FolderPlus, 16.0, HUB_BLUE_ACCENT)}
                        --
                        Text("New Hiraku Project")
                        LocalizedText("new_project.title")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(16.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 14.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Close (Esc)")
                    on(on_close_new_modal_clicked)
                ]
                --
                // Project Name input
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(5),
                }
                Children [
                    Text("Project Name")
                    LocalizedText("new_project.project_name")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    @FeathersTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(32),
                        align_items: AlignItems::Center,
                        padding: UiRect::horizontal(px(8)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        @FeathersTextInput
                        HubNewNameInput
                        InheritableFont {
                            font: fonts::REGULAR,
                            font_size: FontSize::Px(13.0),
                        }
                        on(on_new_name_changed)
                    ]
                ]
                --
                // Editable Location input + Browse button
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(5),
                }
                Children [
                    Text("Location")
                    LocalizedText("new_project.location")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                    }
                    Children [
                        @FeathersTextInputContainer
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_width: px(0),
                            height: px(32),
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(8)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            HubNewLocationInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: FontSize::Px(11.5),
                            }
                            on(on_new_location_changed)
                        ]
                        --
                        @FeathersButton {
                            @caption: bsn! {
                                Text("Browse...")
                                LocalizedText("settings.browse")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(12.0),
                                }
                                ~{PropagateOver::<TextFont>::default()}
                                ThemedText
                                Pickable::IGNORE
                            },
                            @variant: ButtonVariant::Normal,
                        }
                        on(on_browse_new_location_clicked)
                    ]
                ]
                --
                // Canvas Size presets (720p / 1080p / 2160p / Custom) + Custom W×H inputs
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(6),
                }
                Children [
                    Text("Canvas Size")
                    LocalizedText("new_project.canvas_size")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(6),
                        row_gap: px(6),
                    }
                    Children [
                        @modal_resolution_chip(CanvasSizePreset::P720, "720p (1280×720)", "new_project.preset_720p")
                        --
                        @modal_resolution_chip(CanvasSizePreset::P1080, "1080p (1920×1080)", "new_project.preset_1080p")
                        --
                        @modal_resolution_chip(CanvasSizePreset::P2160, "2160p (3840×2160)", "new_project.preset_2160p")
                        --
                        @modal_resolution_chip(CanvasSizePreset::Custom, "Custom", "new_project.preset_custom")
                    ]
                    --
                    Node {
                        width: percent(100),
                        display: Display::None,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                        margin: UiRect::top(px(4)),
                    }
                    HubNewCustomCanvasRow
                    Children [
                        Text("Width")
                        LocalizedText("new_project.width")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        @FeathersTextInputContainer
                        Node {
                            width: px(96),
                            height: px(28),
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            HubNewCustomWidthInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: FontSize::Px(12.0),
                            }
                            on(on_new_custom_w_changed)
                        ]
                        --
                        Text("×")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(12.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        Text("Height")
                        LocalizedText("new_project.height")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        @FeathersTextInputContainer
                        Node {
                            width: px(96),
                            height: px(28),
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            HubNewCustomHeightInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: FontSize::Px(12.0),
                            }
                            on(on_new_custom_h_changed)
                        ]
                    ]
                ]
                --
                // Directory layout preview box
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(10)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({colors::GRAPH_BG})
                BorderColor::all(HUB_ROW_BORDER)
                Children [
                    Text("")
                    HubNewPreviewLabel
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
                --
                // Error label (hidden unless non-empty)
                Node {
                    width: percent(100),
                    display: Display::None,
                }
                HubNewModalErrorLabel
                Children [
                    Text("")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::ERROR_RED})
                ]
                --
                // Action footer
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::FlexEnd,
                    column_gap: px(8),
                }
                Children [
                    @FeathersButton {
                        @caption: bsn! { @caption("Cancel") },
                        @variant: ButtonVariant::Normal,
                    }
                    on(on_close_new_modal_clicked)
                    --
                    @FeathersButton {
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::Plus, 13.5)}
                            --
                            Node { margin: UiRect::left(px(5)) }
                            @caption("Create project")
                        },
                        @variant: ButtonVariant::Primary,
                    }
                    on(on_confirm_create_project_clicked)
                ]
            ]
        ]
    }
}

fn modal_resolution_chip(
    preset: CanvasSizePreset,
    label: &'static str,
    i18n_key: &'static str,
) -> impl Scene {
    bsn! {
        Node {
            padding: UiRect::axes(px(10), px(5)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(5)),
        }
        ModalResolutionChip(preset)
        BackgroundColor({colors::GRAPH_PORT_BG})
        BorderColor::all(colors::PANEL_BORDER)
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_modal_resolution_press)
        Children [
            Text({label})
            LocalizedText(i18n_key)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::MONO),
                font_size: FontSize::Px(11.5),
            }
            TextColor({colors::TEXT_PRIMARY})
            Pickable::IGNORE
        ]
    }
}

// === Event Observers ===

fn on_nav_item_press(
    mut press: On<PointerPress>,
    items: Query<&HubNavItem>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&HubNavItem(tab)) = items.get(press.event_target()) {
        hub.tab = tab;
        hub.status_message = None;
        hub.bump();
        press.propagate(false);
    }
}

fn active_palette(theme: Option<&ThemeManager>) -> EditorPalette {
    theme
        .map(|t| t.active.clone())
        .unwrap_or_else(EditorPalette::dark)
}

fn on_nav_item_over(
    over: On<PointerOver>,
    hub: Res<HubState>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<(&HubNavItem, &mut BackgroundColor)>,
) {
    if let Ok((&HubNavItem(tab), mut bg)) = q.get_mut(over.event_target())
        && hub.tab != tab
    {
        let palette = active_palette(theme.as_deref());
        bg.0 = palette.hub_sidebar_hover;
    }
}

fn on_nav_item_out(
    out: On<PointerOut>,
    hub: Res<HubState>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<(&HubNavItem, &mut BackgroundColor)>,
) {
    if let Ok((&HubNavItem(tab), mut bg)) = q.get_mut(out.event_target()) {
        let palette = active_palette(theme.as_deref());
        bg.0 = if hub.tab == tab {
            palette.hub_sidebar_active
        } else {
            Color::NONE
        };
    }
}

fn on_hub_search_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubSearchInput>>,
    mut hub: ResMut<HubState>,
) {
    let next = q_input.value().to_string();
    if hub.search_query != next {
        hub.search_query = next;
        hub.bump();
    }
}

fn on_import_project_clicked(
    _: On<Activate>,
    hub: Res<HubState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Hiraku Project Folder".to_string(),
        mode: FileDialogMode::PickFolder,
        initial_dir: hub
            .config
            .default_projects_dir
            .is_dir()
            .then(|| hub.config.default_projects_dir.clone()),
        filters: Vec::new(),
        purpose: FileDialogPurpose::HubImportProject,
    });
}

fn on_open_new_modal_clicked(_: On<Activate>, mut hub: ResMut<HubState>) {
    hub.open_new_modal();
}

fn on_close_new_modal_clicked(_: On<Activate>, mut hub: ResMut<HubState>) {
    hub.new_modal_open = false;
    hub.status_message = None;
    hub.bump();
}

fn on_new_name_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubNewNameInput>>,
    mut hub: ResMut<HubState>,
) {
    let next = q_input.value().to_string();
    if hub.new_name != next {
        hub.new_name = next;
        hub.status_message = None;
        hub.bump();
    }
}

fn on_browse_new_location_clicked(
    _: On<Activate>,
    hub: Res<HubState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    let initial_dir = if hub.new_location.is_dir() {
        Some(hub.new_location.clone())
    } else {
        hub.new_location
            .parent()
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
    };
    file_dialog.write(OpenFileDialogRequest {
        title: "Choose Parent Directory for New Project".to_string(),
        mode: FileDialogMode::PickFolder,
        initial_dir,
        filters: Vec::new(),
        purpose: FileDialogPurpose::HubNewProjectParent,
    });
}

fn on_new_location_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubNewLocationInput>>,
    mut hub: ResMut<HubState>,
) {
    let raw = q_input.value().to_string();
    let next = PathBuf::from(raw.trim());
    if !next.as_os_str().is_empty() && hub.new_location != next {
        hub.new_location = next;
        hub.status_message = None;
        hub.bump();
    }
}

fn on_new_custom_w_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubNewCustomWidthInput>>,
    mut hub: ResMut<HubState>,
) {
    let digits: String = q_input.value().chars().filter(|c| c.is_ascii_digit()).collect();
    if hub.new_custom_w != digits {
        hub.new_custom_w = digits;
        if let Ok(dims) = validate_canvas_dimensions(&hub.new_custom_w, &hub.new_custom_h) {
            hub.new_canvas = dims;
        }
        hub.status_message = None;
        hub.bump();
    }
}

fn on_new_custom_h_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubNewCustomHeightInput>>,
    mut hub: ResMut<HubState>,
) {
    let digits: String = q_input.value().chars().filter(|c| c.is_ascii_digit()).collect();
    if hub.new_custom_h != digits {
        hub.new_custom_h = digits;
        if let Ok(dims) = validate_canvas_dimensions(&hub.new_custom_w, &hub.new_custom_h) {
            hub.new_canvas = dims;
        }
        hub.status_message = None;
        hub.bump();
    }
}

fn on_modal_resolution_press(
    mut press: On<PointerPress>,
    chips: Query<&ModalResolutionChip>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&ModalResolutionChip(preset)) = chips.get(press.event_target()) {
        hub.new_canvas_preset = preset;
        if let Some(dims) = preset.dimensions() {
            hub.new_canvas = dims;
            hub.new_custom_w = dims.0.to_string();
            hub.new_custom_h = dims.1.to_string();
        } else {
            hub.pending_custom_canvas_seed = true;
        }
        hub.status_message = None;
        hub.bump();
        press.propagate(false);
    }
}

fn create_new_project_from_hub(
    hub: &mut HubState,
    open_writer: &mut MessageWriter<OpenProjectRequest>,
) {
    let name = hub.new_name.trim().to_string();
    let location = hub.new_location.clone();
    let canvas = match hub.new_canvas_preset.dimensions() {
        Some(dims) => dims,
        None => match validate_canvas_dimensions(&hub.new_custom_w, &hub.new_custom_h) {
            Ok(dims) => dims,
            Err(err) => {
                hub.set_error(err);
                return;
            }
        },
    };
    hub.new_canvas = canvas;
    match scaffold_new_project(&location, &name, canvas) {
        Ok(created_root) => {
            hub.new_modal_open = false;
            hub.status_message = None;
            hub.config.default_projects_dir = location;
            hub.config.register_project(&created_root);
            let _ = hub.config.save();
            hub.bump();
            open_writer.write(OpenProjectRequest {
                dir: created_root,
                initial_script: None,
            });
        }
        Err(err) => {
            hub.set_error(err);
        }
    }
}

fn on_confirm_create_project_clicked(
    _: On<Activate>,
    mut hub: ResMut<HubState>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
) {
    create_new_project_from_hub(&mut hub, &mut open_writer);
}

fn on_project_row_press(
    mut press: On<PointerPress>,
    rows: Query<&HubProjectRow>,
    mut hub: ResMut<HubState>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = rows.get(press.event_target()) {
        press.propagate(false);
        if !row.exists {
            hub.set_error(format!(
                "Project directory not found on disk: {}",
                row.path.display()
            ));
            return;
        }
        open_writer.write(OpenProjectRequest {
            dir: row.path.clone(),
            initial_script: None,
        });
    }
}

fn on_project_row_over(
    over: On<PointerOver>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<&mut BackgroundColor, With<HubProjectRow>>,
) {
    if let Ok(mut bg) = q.get_mut(over.event_target()) {
        let palette = active_palette(theme.as_deref());
        bg.0 = palette.hub_row_hover;
    }
}

fn on_project_row_out(
    out: On<PointerOut>,
    mut q: Query<&mut BackgroundColor, With<HubProjectRow>>,
) {
    if let Ok(mut bg) = q.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

fn on_star_button_press(
    mut press: On<PointerPress>,
    btns: Query<&HubStarButton>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(HubStarButton(path)) = btns.get(press.event_target()) {
        let p = path.clone();
        hub.config.toggle_star(&p);
        let _ = hub.config.save();
        hub.bump();
        press.propagate(false);
    }
}

fn on_remove_button_press(
    mut press: On<PointerPress>,
    btns: Query<&HubRemoveButton>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(HubRemoveButton(path)) = btns.get(press.event_target()) {
        let p = path.clone();
        hub.config.remove_project(&p);
        let _ = hub.config.save();
        hub.bump();
        press.propagate(false);
    }
}

pub fn on_settings_browse_dir_clicked(
    _: On<Activate>,
    hub: Res<HubState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: tr("settings.default_projects_dir"),
        mode: FileDialogMode::PickFolder,
        initial_dir: hub
            .config
            .default_projects_dir
            .is_dir()
            .then(|| hub.config.default_projects_dir.clone()),
        filters: Vec::new(),
        purpose: FileDialogPurpose::HubDefaultProjectsDir,
    });
}

fn handle_hub_file_dialog_results(
    mut results: MessageReader<FileDialogResult>,
    mut hub: ResMut<HubState>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
) {
    for res in results.read() {
        let Some(dir) = res.paths.first().cloned() else {
            continue;
        };
        match res.purpose {
            FileDialogPurpose::HubImportProject => {
                let Some(structure) = ProjectStructure::detect(&dir) else {
                    hub.set_error(format!(
                        "Selected folder is not a Hiraku Editor project (missing project.hson or project/settings.hson): {}",
                        dir.display()
                    ));
                    continue;
                };
                let root = structure.display_root().to_path_buf();
                hub.config.register_project(&root);
                let _ = hub.config.save();
                hub.status_message = None;
                hub.bump();
                open_writer.write(OpenProjectRequest {
                    dir: root,
                    initial_script: None,
                });
            }
            FileDialogPurpose::HubNewProjectParent => {
                hub.new_location = dir;
                hub.pending_location_seed = true;
                hub.status_message = None;
                hub.bump();
            }
            FileDialogPurpose::HubDefaultProjectsDir => {
                hub.config.default_projects_dir = dir;
                let _ = hub.config.save();
                hub.bump();
            }
            _ => {}
        }
    }
}

pub fn on_settings_language_press(
    mut press: On<PointerPress>,
    chips: Query<&SettingsLanguageChip>,
    mut hub: ResMut<HubState>,
    mut lang_state: ResMut<LanguageState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&SettingsLanguageChip(lang)) = chips.get(press.event_target()) {
        hub.config.language = lang.code().to_string();
        let _ = hub.config.save();
        lang_state.set(lang);
        hub.bump();
        press.propagate(false);
    }
}

pub fn on_settings_theme_press(
    mut press: On<PointerPress>,
    chips: Query<&SettingsThemeChip>,
    mut hub: ResMut<HubState>,
    mut theme_mgr: ResMut<ThemeManager>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&SettingsThemeChip(pref)) = chips.get(press.event_target()) {
        hub.config.theme = pref;
        let _ = hub.config.save();
        theme_mgr.set_preference(pref);
        hub.bump();
        press.propagate(false);
    }
}

pub fn on_settings_word_wrap_press(
    mut press: On<PointerPress>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    hub.config.code_word_wrap = !hub.config.code_word_wrap;
    let _ = hub.config.save();
    hub.bump();
    press.propagate(false);
}

fn on_theme_card_over(
    over: On<PointerOver>,
    hub: Res<HubState>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<(&SettingsThemeChip, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((&SettingsThemeChip(pref), mut bg, mut border)) = q.get_mut(over.event_target())
        && hub.config.theme != pref
    {
        let palette = active_palette(theme.as_deref());
        bg.0 = palette.row_hover;
        *border = BorderColor::all(palette.field_assigned_border);
    }
}

fn on_theme_card_out(
    out: On<PointerOut>,
    hub: Res<HubState>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<(&SettingsThemeChip, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((&SettingsThemeChip(pref), mut bg, mut border)) = q.get_mut(out.event_target())
        && hub.config.theme != pref
    {
        let palette = active_palette(theme.as_deref());
        bg.0 = palette.graph_port_bg;
        *border = BorderColor::all(palette.panel_border);
    }
}

// === Systems ===

fn handle_open_project_requests(
    mut requests: MessageReader<OpenProjectRequest>,
    mut view_mode: ResMut<AppViewMode>,
    mut project: ResMut<EditorProject>,
    mut layout: ResMut<EditorLayoutState>,
    mut hub: ResMut<HubState>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut control: MessageWriter<RuntimeControl>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(req) = requests.read().last().cloned() else {
        return;
    };
    let coming_from_hub = *view_mode == AppViewMode::Hub;

    if *view_mode == AppViewMode::Workbench {
        project.flush_metadata_and_session(
            layout.left_width,
            layout.right_width,
            layout.viewport_ratio,
        );
    }

    let Some(structure) = ProjectStructure::detect(&req.dir) else {
        let msg = format!(
            "Selected folder is not a Hiraku Editor project (missing project.hson or project/settings.hson): {}",
            req.dir.display()
        );
        if *view_mode == AppViewMode::Hub {
            hub.set_error(msg);
        } else {
            project.log_warn(msg);
            project.bump();
        }
        return;
    };

    let prev_rev = project.revision.wrapping_add(1);
    let prev_content_rev = project.content_revision.wrapping_add(1);
    let prev_assets_rev = project.assets_revision.wrapping_add(1);
    let prev_graph_rev = project.graph_revision.wrapping_add(1);
    let mut loaded = EditorProject::load_directory(structure.display_root());
    // Apply Hub default editor toggles for brand-new projects without a workspace session yet.
    if !loaded.structure.workspace_session_path().is_file() {
        loaded.show_line_numbers = hub.config.show_line_numbers;
        loaded.show_call_wires = hub.config.show_call_wires;
        loaded.expand_all_if_blocks = hub.config.expand_all_if_blocks;
    }
    if let Some(script) = req.initial_script.as_deref() {
        loaded.open_script(script);
    }
    loaded.revision = prev_rev;
    loaded.content_revision = prev_content_rev;
    loaded.assets_revision = prev_assets_rev;
    loaded.graph_revision = prev_graph_rev;

    layout.left_width = loaded.initial_session.left_width;
    layout.right_width = loaded.initial_session.right_width;
    layout.viewport_ratio = loaded.initial_session.viewport_ratio;
    layout.viewport_maximized = false;

    let runtime_assets_dir = loaded.root.clone();
    let workspace_root = loaded.workspace_root.clone();

    *project = loaded;
    project.bump_graph();

    hub.config.register_project(&workspace_root);
    let _ = hub.config.save();
    hub.status_message = None;
    hub.new_modal_open = false;
    hub.bump();

    playback.paused = false;
    *view_mode = AppViewMode::Workbench;
    if coming_from_hub && let Ok(mut window) = windows.single_mut() {
        let (w, h) = crate::WORKBENCH_WINDOW_SIZE;
        window.resolution.set(w as f32, h as f32);
    }
    let runtime_storage_dir = project.structure.temp_dir.clone();
    control.write(RuntimeControl::SwitchProjectWithStorage {
        root: runtime_assets_dir,
        storage_root: Some(runtime_storage_dir),
    });
    redraw.write(RequestRedraw);
}

fn handle_return_to_hub_requests(
    mut requests: MessageReader<ReturnToHubRequest>,
    mut view_mode: ResMut<AppViewMode>,
    mut project: ResMut<EditorProject>,
    layout: Res<EditorLayoutState>,
    mut hub: ResMut<HubState>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut control: MessageWriter<RuntimeControl>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if requests.read().count() == 0 {
        return;
    }
    let was_workbench = *view_mode == AppViewMode::Workbench;
    if was_workbench {
        project.flush_metadata_and_session(
            layout.left_width,
            layout.right_width,
            layout.viewport_ratio,
        );
        project.set_log_window_open(false);
        hub.config.register_project(&project.workspace_root);
        let _ = hub.config.save();

        // Tear down the active project runtime (audio/stage/scripts) and park on silent standby.
        let standby = ensure_silent_standby_project();
        let standby_assets = standby.join("project");
        let prev_rev = project.revision.wrapping_add(1);
        let prev_content_rev = project.content_revision.wrapping_add(1);
        let prev_assets_rev = project.assets_revision.wrapping_add(1);
        let prev_graph_rev = project.graph_revision.wrapping_add(1);
        let mut idle = EditorProject::load_directory(&standby);
        idle.revision = prev_rev;
        idle.content_revision = prev_content_rev;
        idle.assets_revision = prev_assets_rev;
        idle.graph_revision = prev_graph_rev;
        let standby_storage = idle.structure.temp_dir.clone();
        *project = idle;
        control.write(RuntimeControl::SwitchProjectWithStorage {
            root: standby_assets,
            storage_root: Some(standby_storage),
        });
    }
    playback.paused = true;
    *view_mode = AppViewMode::Hub;
    hub.tab = HubTab::Projects;
    hub.status_message = None;
    hub.bump();
    if was_workbench && let Ok(mut window) = windows.single_mut() {
        let (w, h) = crate::HUB_WINDOW_SIZE;
        window.resolution.set(w as f32, h as f32);
    }
    redraw.write(RequestRedraw);
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn seed_new_project_name_input(
    mut hub: ResMut<HubState>,
    mut focus: ResMut<InputFocus>,
    mut q_name: Query<
        (Entity, &mut EditableText),
        (
            With<HubNewNameInput>,
            Without<HubNewLocationInput>,
            Without<HubNewCustomWidthInput>,
            Without<HubNewCustomHeightInput>,
        ),
    >,
    mut q_loc: Query<
        &mut EditableText,
        (
            With<HubNewLocationInput>,
            Without<HubNewNameInput>,
            Without<HubNewCustomWidthInput>,
            Without<HubNewCustomHeightInput>,
        ),
    >,
    mut q_cw: Query<
        &mut EditableText,
        (
            With<HubNewCustomWidthInput>,
            Without<HubNewNameInput>,
            Without<HubNewLocationInput>,
            Without<HubNewCustomHeightInput>,
        ),
    >,
    mut q_ch: Query<
        &mut EditableText,
        (
            With<HubNewCustomHeightInput>,
            Without<HubNewNameInput>,
            Without<HubNewLocationInput>,
            Without<HubNewCustomWidthInput>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !hub.new_modal_open {
        return;
    }
    if hub.pending_name_seed
        && let Ok((entity, mut editable)) = q_name.single_mut()
    {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(hub.new_name.clone().into()));
        focus.set(entity, FocusCause::Navigated);
        hub.pending_name_seed = false;
        redraw.write(RequestRedraw);
    }
    if hub.pending_location_seed
        && let Ok(mut editable) = q_loc.single_mut()
    {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(
            hub.new_location.to_string_lossy().into_owned().into(),
        ));
        hub.pending_location_seed = false;
        redraw.write(RequestRedraw);
    }
    if hub.pending_custom_canvas_seed {
        let mut seeded = false;
        if let Ok(mut editable) = q_cw.single_mut() {
            editable.queue_edit(TextEdit::SelectAll);
            editable.queue_edit(TextEdit::Insert(hub.new_custom_w.clone().into()));
            seeded = true;
        }
        if let Ok(mut editable) = q_ch.single_mut() {
            editable.queue_edit(TextEdit::SelectAll);
            editable.queue_edit(TextEdit::Insert(hub.new_custom_h.clone().into()));
            seeded = true;
        }
        if seeded {
            hub.pending_custom_canvas_seed = false;
            redraw.write(RequestRedraw);
        }
    }
}

fn handle_hub_scroll_and_keys(
    view_mode: Res<AppViewMode>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    file_dialog: Res<FileDialogState>,
    mut hub: ResMut<HubState>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
    mut q_scroll: Query<(Entity, &mut ScrollPosition, &ComputedNode), With<HubProjectsScrollArea>>,
    q_list: Query<&ComputedNode, With<HubProjectsListContainer>>,
) {
    if *view_mode != AppViewMode::Hub || file_dialog.open {
        wheel.clear();
        return;
    }
    if hub.new_modal_open {
        if keys.just_pressed(KeyCode::Escape) {
            hub.new_modal_open = false;
            hub.status_message = None;
            hub.bump();
            return;
        }
        if keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter) {
            create_new_project_from_hub(&mut hub, &mut open_writer);
            return;
        }
    }

    let mut dy = 0.0f32;
    for ev in wheel.read() {
        dy += match ev.unit {
            MouseScrollUnit::Line => ev.y * 36.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if dy.abs() < f32::EPSILON {
        return;
    }
    let Ok((scroll_ent, mut scroll_pos, scroll_comp)) = q_scroll.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == scroll_ent || parents.iter_ancestors(ent).any(|a| a == scroll_ent)
        })
    });
    if !hovered {
        return;
    }
    let vp_h = scroll_comp.size().y * scroll_comp.inverse_scale_factor();
    let content_h = q_list
        .single()
        .map(|c| c.size().y * c.inverse_scale_factor())
        .unwrap_or(0.0);
    let max_scroll = (content_h - vp_h).max(0.0);
    scroll_pos.y = (scroll_pos.y - dy).clamp(0.0, max_scroll);
}

#[derive(SystemParam)]
struct HubRebuildQueries<'w, 's> {
    q_nav: Query<'w, 's, (&'static HubNavItem, &'static mut BackgroundColor, &'static Children)>,
    q_text_color: Query<'w, 's, &'static mut TextColor>,
    q_projects_view: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_settings_view: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubSettingsView>,
            Without<HubProjectsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_modal: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubNewProjectModal>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_custom_canvas_row: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubNewCustomCanvasRow>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_banner: Query<
        'w,
        's,
        (
            &'static mut Node,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (
            With<HubStatusBanner>,
            Without<HubNavItem>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
            Without<ModalResolutionChip>,
        ),
    >,
    q_table_hdr: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubProjectsTableHeader>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_banner_lbl: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<HubStatusBannerLabel>,
            Without<HubNewPreviewLabel>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_modal_preview: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<HubNewPreviewLabel>,
            Without<HubStatusBannerLabel>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_modal_err: Query<
        'w,
        's,
        (&'static mut Node, &'static Children),
        (
            With<HubNewModalErrorLabel>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
        ),
    >,
    q_any_text: Query<
        'w,
        's,
        &'static mut Text,
        (
            Without<HubStatusBannerLabel>,
            Without<HubNewPreviewLabel>,
        ),
    >,
    q_modal_chips: Query<
        'w,
        's,
        (
            &'static ModalResolutionChip,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (Without<HubNavItem>, Without<HubStatusBanner>),
    >,
    q_list_container: Query<'w, 's, Entity, With<HubProjectsListContainer>>,
    q_settings_container: Query<'w, 's, Entity, With<HubSettingsContainer>>,
}

#[allow(clippy::too_many_arguments)]
fn rebuild_hub_on_change(
    view_mode: Res<AppViewMode>,
    hub: Res<HubState>,
    lang: Res<LanguageState>,
    theme: Option<Res<ThemeManager>>,
    mut sync: ResMut<HubSyncState>,
    mut icon_cache: ResMut<HubIconCache>,
    mut images: ResMut<Assets<Image>>,
    mut ui: HubRebuildQueries,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if *view_mode != AppViewMode::Hub {
        sync.last_view_mode = Some(*view_mode);
        return;
    }
    let theme_rev = theme.as_deref().map_or(0, |t| t.revision);
    if sync.last_revision == hub.revision
        && sync.last_lang_revision == lang.revision
        && sync.last_theme_revision == theme_rev
        && sync.last_view_mode == Some(AppViewMode::Hub)
    {
        return;
    }
    sync.last_revision = hub.revision;
    sync.last_lang_revision = lang.revision;
    sync.last_theme_revision = theme_rev;
    sync.last_view_mode = Some(AppViewMode::Hub);
    redraw.write(RequestRedraw);

    let palette = active_palette(theme.as_deref());

    // 1. Update sidebar nav item active highlight.
    for (&HubNavItem(tab), mut bg, children) in &mut ui.q_nav {
        let active = hub.tab == tab;
        bg.0 = if active {
            palette.hub_sidebar_active
        } else {
            Color::NONE
        };
        let fg = if active {
            palette.text_primary
        } else {
            palette.text_muted
        };
        for child in children.iter() {
            if let Ok(mut tc) = ui.q_text_color.get_mut(child) {
                tc.0 = fg;
            }
        }
    }

    // 2. Toggle Projects vs Settings right card views.
    if let Ok(mut node) = ui.q_projects_view.single_mut() {
        node.display = if hub.tab == HubTab::Projects {
            Display::Flex
        } else {
            Display::None
        };
    }
    if let Ok(mut node) = ui.q_settings_view.single_mut() {
        node.display = if hub.tab == HubTab::Settings {
            Display::Flex
        } else {
            Display::None
        };
    }

    // 3. Update status banner (when modal is closed).
    if let Ok((mut b_node, mut b_bg, mut b_border)) = ui.q_banner.single_mut() {
        if !hub.new_modal_open
            && let Some((is_err, msg)) = &hub.status_message
        {
            b_node.display = Display::Flex;
            b_bg.0 = if *is_err {
                if palette.is_dark {
                    Color::srgba(0.45, 0.14, 0.14, 0.34)
                } else {
                    Color::srgba(0.92, 0.28, 0.28, 0.14)
                }
            } else if palette.is_dark {
                Color::srgba(0.14, 0.30, 0.45, 0.34)
            } else {
                Color::srgba(0.18, 0.48, 0.90, 0.14)
            };
            *b_border = BorderColor::all(if *is_err {
                colors::ERROR_RED.with_alpha(0.48)
            } else {
                HUB_BLUE_ACCENT.with_alpha(0.48)
            });
            if let Ok(mut lbl) = ui.q_banner_lbl.single_mut() {
                lbl.0 = msg.clone();
            }
        } else {
            b_node.display = Display::None;
        }
    }

    // 4. Sync New Project Modal visibility and dynamic labels.
    if let Ok(mut modal_node) = ui.q_modal.single_mut() {
        modal_node.display = if hub.new_modal_open {
            Display::Flex
        } else {
            Display::None
        };
    }
    if hub.new_modal_open {
        if let Ok(mut row_node) = ui.q_custom_canvas_row.single_mut() {
            row_node.display = if hub.new_canvas_preset == CanvasSizePreset::Custom {
                Display::Flex
            } else {
                Display::None
            };
        }
        if let Ok(mut preview_lbl) = ui.q_modal_preview.single_mut() {
            let slug = preview_slug(&hub.new_name);
            let (pw, ph) = match hub.new_canvas_preset.dimensions() {
                Some(d) => d,
                None => validate_canvas_dimensions(&hub.new_custom_w, &hub.new_custom_h)
                    .unwrap_or(hub.new_canvas),
            };
            preview_lbl.0 = format!(
                "{}/{slug}/  ({pw} × {ph})\n  ├── project.hson   (editor metadata & graph layout)\n  ├── project/       (scripts, textures, characters, audio, fonts, ui)\n  ├── temp/          (local session, gitignored)\n  └── build/         (exported HDP outputs, gitignored)",
                hub.new_location.display(),
            );
        }
        if let Ok((mut err_node, children)) = ui.q_modal_err.single_mut() {
            let msg = match &hub.status_message {
                Some((true, msg)) => msg.clone(),
                _ => String::new(),
            };
            err_node.display = if msg.is_empty() {
                Display::None
            } else {
                Display::Flex
            };
            for child in children.iter() {
                if let Ok(mut err_lbl) = ui.q_any_text.get_mut(child) {
                    err_lbl.0 = msg.clone();
                }
            }
        }
        for (&ModalResolutionChip(preset), mut bg, mut border) in &mut ui.q_modal_chips {
            let active = hub.new_canvas_preset == preset;
            bg.0 = if active {
                palette.row_selected_bg
            } else {
                palette.graph_port_bg
            };
            *border = BorderColor::all(if active {
                palette.row_selected_border
            } else {
                palette.panel_border
            });
        }
    }

    // 5. Rebuild Projects list or centered Empty State.
    let all_projects = hub.config.inspect_projects();
    if let Ok(mut hdr) = ui.q_table_hdr.single_mut() {
        hdr.display = if all_projects.is_empty() {
            Display::None
        } else {
            Display::Flex
        };
    }
    if let Ok(list_ent) = ui.q_list_container.single() {
        commands.entity(list_ent).despawn_children();
        if all_projects.is_empty() {
            spawn_empty_projects_state(&mut commands, list_ent, &palette);
        } else {
            let needle = hub.search_query.trim().to_ascii_lowercase();
            let filtered: Vec<&HubProjectSummary> = all_projects
                .iter()
                .filter(|p| {
                    needle.is_empty()
                        || p.name.to_ascii_lowercase().contains(&needle)
                        || p.path
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .contains(&needle)
                })
                .collect();
            if filtered.is_empty() {
                spawn_no_search_matches(&mut commands, list_ent, &hub.search_query, &palette);
            } else {
                for summary in filtered {
                    let icon_handle = summary
                        .icon_path
                        .as_deref()
                        .and_then(|p| icon_cache.get_or_load(p, &mut images));
                    spawn_project_row(&mut commands, list_ent, summary, icon_handle, &palette);
                }
            }
        }
    }

    // 6. Rebuild Settings view when active.
    if hub.tab == HubTab::Settings
        && let Ok(settings_ent) = ui.q_settings_container.single()
    {
        commands.entity(settings_ent).despawn_children();
        spawn_settings_content(&mut commands, settings_ent, &hub.config, &palette);
    }
}

fn spawn_empty_projects_state(commands: &mut Commands, parent: Entity, palette: &EditorPalette) {
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;
    let empty = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_height: px(360),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                row_gap: px(12),
                padding: UiRect::all(px(32)),
            }
            Children [
                @{icons::icon(Icon::Box, 52.0, text_muted)}
                --
                Text("No projects")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(19.0),
                }
                TextColor({text_primary})
                --
                Text("Import an existing Hiraku project from disk, or create a new workspace project to begin.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(13.0),
                }
                TextColor({text_muted})
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(10),
                    margin: UiRect::top(px(10)),
                }
                Children [
                    @FeathersButton {
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::FolderOpen, 14.0)}
                            --
                            Node { margin: UiRect::left(px(6)) }
                            @caption("Import project")
                        },
                        @variant: ButtonVariant::Normal,
                    }
                    on(on_import_project_clicked)
                    --
                    @FeathersButton {
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::Plus, 14.0)}
                            --
                            Node { margin: UiRect::left(px(5)) }
                            @caption("New project")
                        },
                        @variant: ButtonVariant::Primary,
                    }
                    on(on_open_new_modal_clicked)
                ]
            ]
        })
        .id();
    commands.entity(parent).add_child(empty);
}

fn spawn_no_search_matches(
    commands: &mut Commands,
    parent: Entity,
    query: &str,
    palette: &EditorPalette,
) {
    let msg = format!("No projects match \"{query}\"");
    let text_muted = palette.text_muted;
    let empty = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_height: px(240),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                row_gap: px(8),
            }
            Children [
                @{icons::icon(Icon::Search, 28.0, text_muted)}
                --
                Text({msg})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(13.0),
                }
                TextColor({text_muted})
            ]
        })
        .id();
    commands.entity(parent).add_child(empty);
}

fn spawn_project_row(
    commands: &mut Commands,
    parent: Entity,
    summary: &HubProjectSummary,
    icon_handle: Option<Handle<Image>>,
    palette: &EditorPalette,
) {
    let star_color = if summary.starred {
        Color::srgb(0.95, 0.76, 0.24)
    } else {
        palette.text_muted
    };
    let title = if summary.exists {
        summary.name.clone()
    } else {
        format!("{} (Missing)", summary.name)
    };
    let title_color = if summary.exists {
        palette.text_primary
    } else {
        colors::ERROR_RED
    };
    let text_muted = palette.text_muted;
    let panel_header_bg = palette.panel_header_bg;
    let panel_border = palette.panel_border;
    let hub_row_border = palette.hub_row_border;
    let path_str = summary.path.to_string_lossy().into_owned();
    let res_label = format!("{} × {}", summary.canvas_size.0, summary.canvas_size.1);
    let mod_label = format_relative_time(summary.modified_secs);

    let row_path = summary.path.clone();
    let star_path = summary.path.clone();
    let remove_path = summary.path.clone();

    let icon_slot = if let Some(handle) = icon_handle {
        commands
            .spawn((
                Node {
                    width: px(32),
                    height: px(32),
                    flex_shrink: 0.0,
                    border_radius: BorderRadius::all(px(6)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                ImageNode::new(handle),
                Pickable::IGNORE,
            ))
            .id()
    } else {
        commands
            .spawn_scene(bsn! {
                Node {
                    width: px(32),
                    height: px(32),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                }
                BackgroundColor({panel_header_bg})
                BorderColor::all(panel_border)
                Pickable::IGNORE
                Children [
                    @{icons::icon(Icon::Box, 16.0, HUB_BLUE_ACCENT)}
                ]
            })
            .id()
    };

    let name_block = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(12),
                overflow: Overflow::clip(),
            }
            Pickable::IGNORE
        })
        .id();

    let name_texts = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(2),
                overflow: Overflow::clip(),
            }
            Pickable::IGNORE
            Children [
                Text({title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({title_color})
                Pickable::IGNORE
                --
                Text({path_str})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({text_muted})
                Pickable::IGNORE
            ]
        })
        .id();
    commands
        .entity(name_block)
        .add_children(&[icon_slot, name_texts]);

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(60),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(22)),
                column_gap: px(12),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({Color::NONE})
            BorderColor::all(hub_row_border)
            HubProjectRow { path: {row_path}, exists: {summary.exists} }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_project_row_press)
            on(on_project_row_over)
            on(on_project_row_out)
        })
        .id();

    let star_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: px(24),
                height: px(24),
                flex_shrink: 0.0,
                display: Display::Flex,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            HubStarButton({star_path})
            Tooltip("Pin / Unpin project")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_star_button_press)
            Children [
                @{icons::icon(Icon::Star, 13.5, star_color)}
            ]
        })
        .id();

    let res_col = commands
        .spawn_scene(bsn! {
            Node {
                width: px(108),
                flex_shrink: 0.0,
            }
            Pickable::IGNORE
            Children [
                Text({res_label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({text_muted})
                Pickable::IGNORE
            ]
        })
        .id();

    let mod_col = commands
        .spawn_scene(bsn! {
            Node {
                width: px(100),
                flex_shrink: 0.0,
            }
            Pickable::IGNORE
            Children [
                Text({mod_label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({text_muted})
                Pickable::IGNORE
            ]
        })
        .id();

    let remove_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: px(42),
                height: px(28),
                flex_shrink: 0.0,
                display: Display::Flex,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            HubRemoveButton({remove_path})
            Tooltip("Remove from project list (keeps files on disk)")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_remove_button_press)
            Children [
                @{icons::icon(Icon::X, 13.5, text_muted)}
            ]
        })
        .id();

    commands.entity(row).add_children(&[
        star_btn,
        name_block,
        res_col,
        mod_col,
        remove_btn,
    ]);
    commands.entity(parent).add_child(row);
}

fn spawn_settings_content(
    commands: &mut Commands,
    parent: Entity,
    cfg: &HubConfig,
    palette: &EditorPalette,
) {
    let title = tr("settings.title");
    let text_primary = palette.text_primary;
    let hub_row_border = palette.hub_row_border;
    let header = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::bottom(px(8)),
                border: UiRect::bottom(px(1)),
            }
            BorderColor::all(hub_row_border)
            Children [
                Text({title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(22.0),
                }
                TextColor({text_primary})
            ]
        })
        .id();
    commands.entity(parent).add_child(header);

    spawn_editor_settings_cards(commands, parent, cfg, palette);
}

/// Shared Editor Settings cards used by both Hub Settings and the Preferences window:
/// - Default Projects Directory
/// - Language (`rust-i18n`)
/// - Theme (`Dark` / `Bright` / `Follow System`) with visual miniature editor thumbnails
pub fn spawn_editor_settings_cards(
    commands: &mut Commands,
    parent: Entity,
    cfg: &HubConfig,
    palette: &EditorPalette,
) {
    let dir_str = cfg.default_projects_dir.to_string_lossy().into_owned();
    let dir_title = tr("settings.default_projects_dir");
    let browse_label = tr("settings.browse");

    let panel_bg = palette.panel_bg;
    let hub_row_border = palette.hub_row_border;
    let graph_bg = palette.graph_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let row_selected_bg = palette.row_selected_bg;
    let row_selected_border = palette.row_selected_border;
    let graph_port_bg = palette.graph_port_bg;

    // Card 1: Default Projects Directory
    let dir_section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_width: px(720),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
                padding: UiRect::all(px(16)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor({panel_bg})
            BorderColor::all(hub_row_border)
            Children [
                Text({dir_title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({text_primary})
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                }
                Children [
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        height: px(32),
                        display: Display::Flex,
                        align_items: AlignItems::Center,
                        padding: UiRect::horizontal(px(10)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({graph_bg})
                    BorderColor::all(panel_border)
                    Children [
                        Text({dir_str})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(12.0),
                        }
                        TextColor({text_primary})
                    ]
                    --
                    @FeathersButton {
                        @caption: bsn! {
                            Text({browse_label})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(12.0),
                            }
                            ~{PropagateOver::<TextFont>::default()}
                            ThemedText
                            Pickable::IGNORE
                        },
                        @variant: ButtonVariant::Normal,
                    }
                    on(on_settings_browse_dir_clicked)
                ]
            ]
        })
        .id();
    commands.entity(parent).add_child(dir_section);

    // Card 2: Language (`rust-i18n`)
    let lang_title = tr("settings.language");
    let current_lang = EditorLanguage::from_code(&cfg.language);
    let lang_section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_width: px(720),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(10),
                padding: UiRect::all(px(16)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor({panel_bg})
            BorderColor::all(hub_row_border)
            Children [
                Text({lang_title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({text_primary})
            ]
        })
        .id();
    let lang_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(8),
                row_gap: px(8),
            }
        })
        .id();
    for lang in EditorLanguage::ALL {
        let active = current_lang == lang;
        let label = lang.native_name();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(14), px(7)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                SettingsLanguageChip(lang)
                BackgroundColor({if active { row_selected_bg } else { graph_port_bg }})
                BorderColor::all(if active { row_selected_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_settings_language_press)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({text_primary})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(lang_row).add_child(chip);
    }
    commands.entity(lang_section).add_child(lang_row);
    commands.entity(parent).add_child(lang_section);

    // Card 3: Theme (`Dark` / `Bright` / `Follow System`) with visual miniature editor thumbnails
    let theme_title = tr("settings.theme");
    let theme_section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_width: px(720),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(12),
                padding: UiRect::all(px(16)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor({panel_bg})
            BorderColor::all(hub_row_border)
            Children [
                Text({theme_title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({text_primary})
            ]
        })
        .id();
    spawn_theme_thumbnail_picker(commands, theme_section, cfg.theme, palette);
    commands.entity(parent).add_child(theme_section);

    // Card 4: Code Editor preferences (`Soft Word Wrap`)
    let code_title = tr("settings.code_editor");
    let wrap_label = tr("settings.word_wrap");
    let wrap_desc = tr("settings.word_wrap_desc");
    let wrap_on = cfg.code_word_wrap;
    let text_muted = palette.text_muted;
    let pill_bg = if wrap_on {
        HUB_BLUE_ACCENT
    } else {
        palette.graph_port_bg
    };
    let pill_border = if wrap_on {
        HUB_BLUE_ACCENT
    } else {
        palette.panel_border
    };
    let knob_left = if wrap_on { 18.0 } else { 2.0 };
    let knob_color = if wrap_on {
        Color::WHITE
    } else {
        palette.text_muted
    };
    let code_section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_width: px(720),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(12),
                padding: UiRect::all(px(16)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor({panel_bg})
            BorderColor::all(hub_row_border)
            Children [
                Text({code_title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({text_primary})
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(16),
                }
                SettingsWordWrapToggle
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_settings_word_wrap_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(3),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({wrap_label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(12.5),
                        }
                        TextColor({text_primary})
                        Pickable::IGNORE
                        --
                        Text({wrap_desc})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({text_muted})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        width: px(36),
                        height: px(20),
                        flex_shrink: 0.0,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(10)),
                    }
                    BackgroundColor({pill_bg})
                    BorderColor::all(pill_border)
                    ThemeLockedColor
                    Pickable::IGNORE
                    Children [
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(knob_left),
                            top: px(2),
                            width: px(14),
                            height: px(14),
                            border_radius: BorderRadius::all(px(7)),
                        }
                        BackgroundColor({knob_color})
                        ThemeLockedColor
                        Pickable::IGNORE
                    ]
                ]
            ]
        })
        .id();
    commands.entity(parent).add_child(code_section);
}

/// Reusable visual Theme Thumbnail picker rendered in both Hub Settings and Preferences.
///
/// Each option (`Dark`, `Bright`, `Follow System`) displays a miniature Hiraku IDE preview
/// card with locked Dark/Bright preview swatches, highlighted accent border, active check
/// badge, mode icon, and localized label.
pub fn spawn_theme_thumbnail_picker(
    commands: &mut Commands,
    parent: Entity,
    selected: ThemePreference,
    palette: &EditorPalette,
) {
    let row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(12),
            row_gap: px(12),
            ..default()
        })
        .id();

    let dark_preview = EditorPalette::dark();
    let bright_preview = EditorPalette::bright();

    for pref in ThemePreference::ALL {
        let active = selected == pref;
        let label = match pref {
            ThemePreference::Dark => tr("settings.theme_dark"),
            ThemePreference::Bright => tr("settings.theme_bright"),
            ThemePreference::FollowSystem => tr("settings.theme_system"),
        };
        let mode_icon = match pref {
            ThemePreference::Dark => Icon::Moon,
            ThemePreference::Bright => Icon::Sun,
            ThemePreference::FollowSystem => Icon::Monitor,
        };
        let card_bg = if active {
            palette.row_selected_bg
        } else {
            palette.graph_port_bg
        };
        let card_border = if active {
            palette.row_selected_border
        } else {
            palette.panel_border
        };
        let preview_border = if active {
            palette.row_selected_border.with_alpha(0.65)
        } else {
            palette.panel_border
        };
        let icon_color = if active {
            palette.row_selected_border
        } else {
            palette.text_muted
        };
        let label_color = if active {
            palette.text_primary
        } else {
            palette.text_muted
        };
        let label_font = if active { fonts::BOLD } else { fonts::REGULAR };

        let card = commands
            .spawn((
                Node {
                    width: px(188),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Stretch,
                    padding: UiRect::all(px(8)),
                    row_gap: px(8),
                    border: UiRect::all(px(2)),
                    border_radius: BorderRadius::all(px(8)),
                    ..default()
                },
                SettingsThemeChip(pref),
                BackgroundColor(card_bg),
                BorderColor::all(card_border),
                EntityCursor::System(SystemCursorIcon::Pointer),
            ))
            .observe(on_settings_theme_press)
            .observe(on_theme_card_over)
            .observe(on_theme_card_out)
            .id();

        let preview_box = commands
            .spawn((
                Node {
                    width: percent(100),
                    height: px(100),
                    position_type: PositionType::Relative,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                BorderColor::all(preview_border),
                Pickable::IGNORE,
            ))
            .id();

        match pref {
            ThemePreference::Dark => {
                let half = spawn_theme_thumbnail_pane(commands, &dark_preview, false);
                commands.entity(preview_box).add_child(half);
            }
            ThemePreference::Bright => {
                let half = spawn_theme_thumbnail_pane(commands, &bright_preview, false);
                commands.entity(preview_box).add_child(half);
            }
            ThemePreference::FollowSystem => {
                let light_half = spawn_theme_thumbnail_pane(commands, &bright_preview, true);
                let seam = commands
                    .spawn((
                        Node {
                            width: px(1),
                            height: percent(100),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.45, 0.50, 0.58, 0.55)),
                        ThemeLockedColor,
                        Pickable::IGNORE,
                    ))
                    .id();
                let dark_half = spawn_theme_thumbnail_pane(commands, &dark_preview, true);
                commands
                    .entity(preview_box)
                    .add_children(&[light_half, seam, dark_half]);
            }
        }

        if active {
            let check_badge = commands
                .spawn_scene(bsn! {
                    Node {
                        position_type: PositionType::Absolute,
                        right: px(6),
                        top: px(6),
                        width: px(18),
                        height: px(18),
                        display: Display::Flex,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        border_radius: BorderRadius::all(px(9)),
                    }
                    BackgroundColor({HUB_BLUE_ACCENT})
                    ThemeLockedColor
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(Icon::Check, 11.0, Color::WHITE)}
                        ThemeLockedColor
                    ]
                })
                .id();
            commands.entity(preview_box).add_child(check_badge);
        }

        let footer = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    column_gap: px(6),
                    padding: UiRect::vertical(px(1)),
                }
                Pickable::IGNORE
                Children [
                    @{icons::icon(mode_icon, 13.5, icon_color)}
                    --
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(label_font),
                        font_size: FontSize::Px(12.5),
                    }
                    TextColor({label_color})
                    Pickable::IGNORE
                ]
            })
            .id();

        commands.entity(card).add_children(&[preview_box, footer]);
        commands.entity(row).add_child(card);
    }

    commands.entity(parent).add_child(row);
}

/// Renders one miniature Hiraku IDE preview (full card for Dark/Bright, or one half for Follow System).
///
/// Every swatch node carries [`ThemeLockedColor`] so the preview stays visually faithful even
/// while the outer editor UI switches between Dark and Bright themes.
fn spawn_theme_thumbnail_pane(
    commands: &mut Commands,
    preview_pal: &EditorPalette,
    compact_half: bool,
) -> Entity {
    let toolbar_bg = preview_pal.toolbar_bg;
    let workspace_bg = preview_pal.workspace_bg;
    let sidebar_bg = preview_pal.panel_bg;
    let canvas_bg = preview_pal.code_bg;
    let border_col = preview_pal.panel_border;
    let accent = preview_pal.row_selected_border;
    let line_primary = preview_pal.text_primary.with_alpha(if preview_pal.is_dark {
        0.55
    } else {
        0.48
    });
    let line_muted = preview_pal.text_muted.with_alpha(if preview_pal.is_dark {
        0.50
    } else {
        0.42
    });
    let line_keyword = preview_pal.syn_keyword.with_alpha(0.75);
    let line_string = preview_pal.syn_string.with_alpha(0.75);
    let dot_col = preview_pal.text_muted.with_alpha(0.45);
    let sidebar_w = if compact_half { 24.0 } else { 44.0 };
    let pad = if compact_half { 4.0 } else { 6.0 };

    let pane = commands
        .spawn((
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(workspace_bg),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();

    // Miniature top chrome toolbar
    let topbar = commands
        .spawn((
            Node {
                width: percent(100),
                height: px(16),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(5)),
                border: UiRect::bottom(px(1)),
                ..default()
            },
            BackgroundColor(toolbar_bg),
            BorderColor::all(border_col),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();

    let dots = commands
        .spawn((
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(3),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();
    for dot_color in [
        Color::srgba(0.92, 0.38, 0.36, 0.85),
        Color::srgba(0.94, 0.72, 0.28, 0.85),
        dot_col,
    ] {
        let dot = commands
            .spawn((
                Node {
                    width: px(4.5),
                    height: px(4.5),
                    border_radius: BorderRadius::all(px(2.5)),
                    ..default()
                },
                BackgroundColor(dot_color),
                ThemeLockedColor,
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(dots).add_child(dot);
    }
    let toolbar_pill = commands
        .spawn((
            Node {
                width: px(if compact_half { 14.0 } else { 28.0 }),
                height: px(5),
                border_radius: BorderRadius::all(px(2.5)),
                ..default()
            },
            BackgroundColor(accent),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(topbar).add_children(&[dots, toolbar_pill]);

    // Miniature body: left sidebar + right canvas
    let body = commands
        .spawn((
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Stretch,
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();

    let sidebar = commands
        .spawn((
            Node {
                width: px(sidebar_w),
                height: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(pad)),
                row_gap: px(4.5),
                border: UiRect::right(px(1)),
                ..default()
            },
            BackgroundColor(sidebar_bg),
            BorderColor::all(border_col),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();
    for (w_pct, col) in [
        (100.0, accent),
        (78.0, line_muted),
        (64.0, line_muted),
        (84.0, line_muted),
    ] {
        let item = commands
            .spawn((
                Node {
                    width: percent(w_pct),
                    height: px(5),
                    border_radius: BorderRadius::all(px(2)),
                    ..default()
                },
                BackgroundColor(col),
                ThemeLockedColor,
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(sidebar).add_child(item);
    }

    let canvas = commands
        .spawn((
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(pad + 1.0)),
                row_gap: px(5.5),
                ..default()
            },
            BackgroundColor(canvas_bg),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();

    // Mini header / card bar inside canvas with accent left stripe
    let mini_card = commands
        .spawn((
            Node {
                width: percent(100),
                height: px(16),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(4)),
                column_gap: px(4),
                border: UiRect::left(px(2.5)),
                border_radius: BorderRadius::all(px(3)),
                ..default()
            },
            BackgroundColor(preview_pal.panel_header_bg),
            BorderColor {
                left: accent,
                top: Color::NONE,
                right: Color::NONE,
                bottom: Color::NONE,
            },
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();
    let mini_card_bar = commands
        .spawn((
            Node {
                width: percent(62),
                height: px(5),
                border_radius: BorderRadius::all(px(2)),
                ..default()
            },
            BackgroundColor(line_primary),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(mini_card).add_child(mini_card_bar);
    commands.entity(canvas).add_child(mini_card);

    // Subtle miniature script / content lines
    for (seg_a, col_a, seg_b, col_b) in [
        (32.0, line_keyword, 46.0, line_primary),
        (22.0, line_muted, 58.0, line_string),
        (44.0, line_primary, 26.0, accent),
        (52.0, line_muted, 0.0, Color::NONE),
    ] {
        let line_row = commands
            .spawn((
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    ..default()
                },
                Pickable::IGNORE,
            ))
            .id();
        let a = commands
            .spawn((
                Node {
                    width: percent(seg_a),
                    height: px(4.5),
                    border_radius: BorderRadius::all(px(2)),
                    ..default()
                },
                BackgroundColor(col_a),
                ThemeLockedColor,
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(line_row).add_child(a);
        if seg_b > 0.0 {
            let b = commands
                .spawn((
                    Node {
                        width: percent(seg_b),
                        height: px(4.5),
                        border_radius: BorderRadius::all(px(2)),
                        ..default()
                    },
                    BackgroundColor(col_b),
                    ThemeLockedColor,
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(line_row).add_child(b);
        }
        commands.entity(canvas).add_child(line_row);
    }

    commands.entity(body).add_children(&[sidebar, canvas]);
    commands.entity(pane).add_children(&[topbar, body]);
    pane
}

fn next_available_project_name(parent_dir: &Path, base_name: &str) -> String {
    let base = base_name.trim();
    let base = if base.is_empty() {
        "My Visual Novel"
    } else {
        base
    };
    if !parent_dir.join(preview_slug(base)).exists() {
        return base.to_string();
    }
    for idx in 2..=999 {
        let candidate = format!("{base} {idx}");
        if !parent_dir.join(preview_slug(&candidate)).exists() {
            return candidate;
        }
    }
    base.to_string()
}

fn preview_slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_whitespace() && !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "hiraku_project".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_available_project_name_avoids_existing_folder_collisions() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_start_screen_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        assert_eq!(
            next_available_project_name(&tmp, "My Visual Novel"),
            "My Visual Novel"
        );
        std::fs::create_dir_all(tmp.join("My_Visual_Novel")).unwrap();
        assert_eq!(
            next_available_project_name(&tmp, "My Visual Novel"),
            "My Visual Novel 2"
        );
        std::fs::create_dir_all(tmp.join("My_Visual_Novel_2")).unwrap();
        assert_eq!(
            next_available_project_name(&tmp, "My Visual Novel"),
            "My Visual Novel 3"
        );
        assert_eq!(preview_slug("星光物语 01"), "星光物语_01");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn canvas_size_presets_cover_720p_1080p_2160p_and_custom_validation() {
        assert_eq!(CanvasSizePreset::P720.dimensions(), Some((1280, 720)));
        assert_eq!(CanvasSizePreset::P1080.dimensions(), Some((1920, 1080)));
        assert_eq!(CanvasSizePreset::P2160.dimensions(), Some((3840, 2160)));
        assert_eq!(CanvasSizePreset::Custom.dimensions(), None);

        assert_eq!(
            CanvasSizePreset::from_dimensions((1280, 720)),
            CanvasSizePreset::P720
        );
        assert_eq!(
            CanvasSizePreset::from_dimensions((1920, 1080)),
            CanvasSizePreset::P1080
        );
        assert_eq!(
            CanvasSizePreset::from_dimensions((3840, 2160)),
            CanvasSizePreset::P2160
        );
        assert_eq!(
            CanvasSizePreset::from_dimensions((1600, 900)),
            CanvasSizePreset::Custom
        );

        assert_eq!(validate_canvas_dimensions("1600", "900"), Ok((1600, 900)));
        assert!(validate_canvas_dimensions("100", "900").is_err());
        assert!(validate_canvas_dimensions("abc", "900").is_err());
    }

    #[test]
    fn theme_thumbnail_picker_spawns_all_three_cards_with_locked_preview_swatches() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>();

        let bright = EditorPalette::bright();
        let parent = app.world_mut().spawn(Node::default()).id();
        {
            let mut commands = app.world_mut().commands();
            spawn_theme_thumbnail_picker(
                &mut commands,
                parent,
                ThemePreference::FollowSystem,
                &bright,
            );
        }
        app.world_mut().flush();

        let mut q_chips = app
            .world_mut()
            .query::<(&SettingsThemeChip, &BackgroundColor, &BorderColor)>();
        let chips: Vec<(ThemePreference, Color, Color)> = q_chips
            .iter(app.world())
            .map(|(c, bg, b)| (c.0, bg.0, b.top))
            .collect();
        assert_eq!(chips.len(), 3, "Expected Dark, Bright, and FollowSystem cards");
        for (pref, bg, border) in chips {
            if pref == ThemePreference::FollowSystem {
                assert_eq!(bg, bright.row_selected_bg);
                assert_eq!(border, bright.row_selected_border);
            } else {
                assert_eq!(bg, bright.graph_port_bg);
                assert_eq!(border, bright.panel_border);
            }
        }

        let mut q_locked = app
            .world_mut()
            .query_filtered::<Entity, With<ThemeLockedColor>>();
        assert!(
            q_locked.iter(app.world()).count() >= 30,
            "Miniature Dark/Bright preview swatches and active check badge must be ThemeLockedColor"
        );
    }
}
