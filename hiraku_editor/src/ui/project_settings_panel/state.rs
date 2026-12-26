use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use super::tabs_general_dirs::{SETTINGS_DOC_PATH, build_project_settings_schema_bundle};
use super::*;

/// Top-level left-sidebar section inside the unified Preferences window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PreferencesSection {
    #[default]
    Editor,
    Project,
}

/// Request message to open the unified Preferences window on a specific sidebar section.
#[derive(Message, Clone, Copy, Debug, Default)]
pub struct OpenPreferencesRequest {
    pub section: PreferencesSection,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SettingsTab {
    #[default]
    General,
    Directories,
    InputPrinter,
    Localization,
    Preferences,
}

impl SettingsTab {
    pub(super) const ALL: [Self; 5] = [
        Self::General,
        Self::Directories,
        Self::InputPrinter,
        Self::Localization,
        Self::Preferences,
    ];

    pub(super) fn label(self) -> String {
        match self {
            Self::General => tr("project_settings.tab_general"),
            Self::Directories => tr("project_settings.tab_directories"),
            Self::InputPrinter => tr("project_settings.tab_input_printer"),
            Self::Localization => tr("project_settings.tab_localization"),
            Self::Preferences => tr("project_settings.tab_preferences"),
        }
    }

    /// Stable `SegmentChip` id used by the shared tab chips.
    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Directories => "directories",
            Self::InputPrinter => "input_printer",
            Self::Localization => "localization",
            Self::Preferences => "preferences",
        }
    }

    pub(super) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tab| tab.id() == id)
    }
}

/// Resource storing the live [`PropertySession`] (`HsonSourceBackend` over `"settings.hson"`),
/// parsed working-copy summary, and active section/tab for the unified Preferences window.
#[derive(Resource)]
pub struct ProjectSettingsPanelState {
    pub open: bool,
    pub section: PreferencesSection,
    pub dirty: bool,
    pub(super) needs_inspector_reconcile: bool,
    pub(super) active_tab: SettingsTab,
    pub(crate) doc: ProjectSettingsDocument,
    pub session: PropertySession,
    pub(super) status_message: Option<String>,
    pub(super) status_is_error: bool,
    pub(super) pending_scroll_top: bool,
    pub(super) last_synced_icon_revision: u64,
    pub(super) last_hub_revision: u64,
    pub(super) last_lang_revision: u64,
    pub(super) last_theme_revision: u64,
    pub(super) last_workspace_root: Option<PathBuf>,
    pub(super) last_hson_generation: Option<u64>,
    pub(super) last_hson_hash: u64,
    pub(super) last_catalog_assets_revision: u64,
    pub(super) last_catalog_script_count: usize,
    pub(super) last_catalog_workspace: Option<PathBuf>,
    pub(super) mounted_body_section: Option<PreferencesSection>,
    /// Tracks `(property_address, token.interaction_id)` of the currently active `scrub_preview`
    /// gesture so stale or cross-row `CancelScrub` events never cancel a newer active scrub.
    pub(super) active_scrub_owner: Option<(PropertyAddress, u64)>,
}

impl Default for ProjectSettingsPanelState {
    fn default() -> Self {
        Self {
            open: false,
            section: PreferencesSection::default(),
            dirty: false,
            needs_inspector_reconcile: false,
            active_tab: SettingsTab::default(),
            doc: ProjectSettingsDocument::default(),
            session: PropertySession::new()
                .with_schema_bundles(vec![build_project_settings_schema_bundle()]),
            status_message: None,
            status_is_error: false,
            pending_scroll_top: false,
            last_synced_icon_revision: 0,
            last_hub_revision: 0,
            last_lang_revision: 0,
            last_theme_revision: 0,
            last_workspace_root: None,
            last_hson_generation: None,
            last_hson_hash: 0,
            last_catalog_assets_revision: u64::MAX,
            last_catalog_script_count: usize::MAX,
            last_catalog_workspace: None,
            mounted_body_section: None,
            active_scrub_owner: None,
        }
    }
}

fn hash_text(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

impl ProjectSettingsPanelState {
    /// Rebuilds localized labels inside the session's `PluginSchemaBundle` when `LanguageState` changes.
    pub(super) fn refresh_schema_labels(&mut self) {
        self.session
            .set_schema_bundles(vec![build_project_settings_schema_bundle()]);
        self.needs_inspector_reconcile = true;
    }

    /// Reads the latest `"settings.hson"` working copy (`EditorProject::read_hson_text`), keeping
    /// `self.doc` synchronized with both Inspector transactions and external code-editor edits.
    ///
    /// Returns `true` whenever the working-copy workspace, generation, or text content changed.
    pub(super) fn sync_from_project_working_copy(&mut self, project: &EditorProject) -> bool {
        let settings_path = project.root.join(SETTINGS_DOC_PATH);
        let raw_res = project
            .read_hson_text(SETTINGS_DOC_PATH)
            .or_else(|_| std::fs::read_to_string(&settings_path).map_err(|e| e.to_string()));
        let current_gen = project
            .hson_document(SETTINGS_DOC_PATH)
            .map(|d| d.source_generation);

        match raw_res {
            Ok(raw) => {
                let h = hash_text(&raw);
                let changed = self.last_workspace_root.as_deref()
                    != Some(project.workspace_root.as_path())
                    || self.last_hson_generation != current_gen
                    || self.last_hson_hash != h;
                self.last_workspace_root = Some(project.workspace_root.clone());
                self.last_hson_generation = current_gen;
                self.last_hson_hash = h;

                if changed {
                    match ProjectSettingsDocument::parse(&raw) {
                        Ok(doc) => {
                            self.doc = doc;
                            if self.status_is_error
                                && self
                                    .status_message
                                    .as_deref()
                                    .is_some_and(|m| m.starts_with("Invalid settings.hson"))
                            {
                                self.status_message = None;
                                self.status_is_error = false;
                            }
                        }
                        Err(err) => {
                            self.status_message = Some(format!("Invalid settings.hson: {err}"));
                            self.status_is_error = true;
                        }
                    }
                }
                changed
            }
            Err(err) => {
                let changed = self.last_workspace_root.as_deref()
                    != Some(project.workspace_root.as_path());
                self.last_workspace_root = Some(project.workspace_root.clone());
                self.last_hson_generation = current_gen;
                if changed {
                    let mut fallback = ProjectSettingsDocument::default();
                    fallback.name = Some(project.name.clone());
                    fallback.icon = project.settings_icon.clone();
                    fallback.canvas_size = Some([project.canvas_size.0, project.canvas_size.1]);
                    fallback.startup = Some(project.startup_script.clone());
                    fallback.blend_space = project.blend_space;
                    fallback.rendering = project.rendering_settings;
                    self.doc = fallback;
                    self.status_message = Some(format!("Loaded fallback settings ({err})"));
                    self.status_is_error = true;
                }
                changed
            }
        }
    }

    /// Initializes/refreshes state from `project`'s live `"settings.hson"` working copy when
    /// opening the Project Settings modal or switching projects.
    pub(super) fn load_from_project(&mut self, project: &EditorProject) {
        if self.last_workspace_root.as_deref() != Some(project.workspace_root.as_path()) {
            self.session = PropertySession::new()
                .with_schema_bundles(vec![build_project_settings_schema_bundle()]);
        }
        // Force a fresh parse on open.
        self.active_scrub_owner = None;
        self.last_hson_hash = 0;
        self.last_hson_generation = None;
        self.status_message = None;
        self.status_is_error = false;
        let _ = self.sync_from_project_working_copy(project);
        self.dirty = true;
        self.needs_inspector_reconcile = true;
        self.pending_scroll_top = true;
        self.last_synced_icon_revision = project.settings_icon_revision;
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsBackdrop;

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsFrame;

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsHeader;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct PreferencesSidebar;

#[derive(Component, Clone, Copy)]
pub(super) struct PreferencesSectionBtn(pub(super) PreferencesSection);

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsTabsBar;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsTabChipsGroup;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsFooter;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsStatusText;

/// Persistent quick-action bar above [`ProjectSettingsInspectorRoot`] on the `General` tab
/// (e.g. `"Import Icon..."`), toggled via `Display` so `StructInspector` never despawns.
#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsActionToolbar;

/// Persistent entity hosting the Layer-4 [`StructInspector`] over `"settings.hson"`, reconciled
/// incrementally in-place without `despawn_children()` focus/scrub/popover tear-downs.
#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsInspectorRoot;
