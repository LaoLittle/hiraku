use super::*;
use super::new_project_modal::next_available_project_name;

pub(super) const HUB_CANVAS_BG: Color = colors::HUB_CANVAS_BG;
pub(super) const HUB_CARD_BG: Color = colors::HUB_CARD_BG;
pub(super) const HUB_CARD_BORDER: Color = colors::HUB_CARD_BORDER;
pub(super) const HUB_SIDEBAR_ACTIVE: Color = colors::HUB_SIDEBAR_ACTIVE;
pub(super) const HUB_ROW_BORDER: Color = colors::HUB_ROW_BORDER;
pub(super) const HUB_BLUE_ACCENT: Color = Color::srgb(0.24, 0.52, 0.94);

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
        tr(self.i18n_key())
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::P720 => "new_project.preset_720p",
            Self::P1080 => "new_project.preset_1080p",
            Self::P2160 => "new_project.preset_2160p",
            Self::Custom => "new_project.preset_custom",
        }
    }

    /// Stable segment id used by segmented chip groups.
    pub const fn id(self) -> &'static str {
        match self {
            Self::P720 => "720p",
            Self::P1080 => "1080p",
            Self::P2160 => "2160p",
            Self::Custom => "custom",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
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
pub(super) struct HubSyncState {
    pub(super) last_revision: u64,
    pub(super) last_lang_revision: u64,
    pub(super) last_theme_revision: u64,
    pub(super) last_view_mode: Option<AppViewMode>,
    /// Inputs the Settings view was last built from; `None` forces a rebuild.
    pub(super) settings_key: Option<HubSettingsKey>,
}

/// Settings cards are rebuilt only when localized labels or Hub-only values change;
/// shared preference cards keep themselves in sync otherwise.
#[derive(Clone, PartialEq)]
pub(super) struct HubSettingsKey {
    pub(super) container: Entity,
    pub(super) lang_revision: u64,
    pub(super) projects_dir: PathBuf,
    pub(super) canvas: (u32, u32),
}

#[derive(Resource, Default)]
pub(super) struct HubIconCache {
    handles: HashMap<PathBuf, Option<Handle<Image>>>,
}

impl HubIconCache {
    pub(super) fn get_or_load(&mut self, path: &Path, images: &mut Assets<Image>) -> Option<Handle<Image>> {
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
pub(super) struct HubNavItem(pub(super) HubTab);

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubProjectsView;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubSettingsView;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubSearchInput;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubStatusBanner;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubStatusBannerLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubProjectsTableHeader;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubProjectsScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubProjectsListContainer;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubSettingsContainer;

/// New Project backdrop root. Visibility and Escape are owned by [`DialogShell`].
#[derive(Component, Default, Clone, Copy)]
#[require(DialogShell = DialogShell {
    host: DialogHost::InWindow,
    open: false,
    close_on_backdrop: false,
    close_on_escape: true,
})]
pub(super) struct HubNewProjectModal;

/// Slot that receives the canvas preset segmented chips once spawned.
#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubNewResolutionSlot;

/// Segmented chip group holding the New Project canvas presets.
#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubNewResolutionChips;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubNewNameInput;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubNewLocationInput;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubNewCustomCanvasRow;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubNewCustomWidthInput;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubNewCustomHeightInput;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubNewPreviewLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct HubNewModalErrorLabel;

#[derive(Component, Default, Clone)]
pub(super) struct HubProjectRow {
    pub(super) path: PathBuf,
    pub(super) exists: bool,
}

#[derive(Component, Default, Clone)]
pub(super) struct HubStarButton(pub(super) PathBuf);

#[derive(Component, Default, Clone)]
pub(super) struct HubRemoveButton(pub(super) PathBuf);

#[derive(Component, Default, Clone, Copy)]
pub struct SettingsLanguageChip(pub EditorLanguage);

#[derive(Component, Default, Clone, Copy)]
pub struct SettingsThemeChip(pub ThemePreference);

#[derive(Component, Default, Clone, Copy)]
pub struct SettingsWordWrapToggle;

pub(super) fn active_palette(theme: Option<&ThemeManager>) -> EditorPalette {
    theme
        .map(|t| t.active.clone())
        .unwrap_or_else(EditorPalette::dark)
}
