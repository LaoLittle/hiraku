//! Full tabbed Project Settings modal/overlay (`settings.hson` GUI editor) built with
//! Bevy 0.20 `bsn!`, `bevy_feathers`, and `crate::model::settings_doc::ProjectSettingsDocument`.
//!
//! Listens to `OpenProjectSettingsRequest` and `EditorProject::show_project_settings` to open a
//! 5-tab modal covering the complete engine `settings.hson` schema:
//! - **General**: Name, ID, Icon, custom Canvas W×H + presets, any-script Startup picker
//! - **Directories**: `texturesDir`, `charactersDir`, `backgroundsDir`, `bgmDir`,
//!   `soundeffectsDir`, `voiceDir`, `moviesDir`, `resRoot`, `fonts.path`
//! - **Input & Printer**: `keyboardFocus`, `gamepadNavigation` (Disabled / Default / Custom),
//!   and `printer` (`clearOnAdvance`, `hideDurationMs`)
//! - **Localization**: `original` language + add/edit/remove language rows with optional fallback
//!   and live validation
//! - **Preferences**: default volumes & mutes, `textInterval`, `autoDelay`, `duckBgm`,
//!   `duckBgmLevel`, `movieVolume`, `reading.*`, and `characterVoiceVolumes` add/edit/remove
//!   (while preserving unknown custom keys losslessly).

use bevy::{
    app::PropagateOver,
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersButton, FeathersTextInput, FeathersTextInputContainer,
            FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
        theme::ThemedText,
    },
    input::mouse::{MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};

use crate::i18n::{LanguageState, LocalizedText, tr};
use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::{
    EditorProject,
    project::OpenProjectSettingsRequest,
    settings_doc::{
        GamepadNavigationDoc, LanguageEntryDoc, LocalizationDoc, ProjectSettingsDocument,
    },
};
use crate::theme::{EditorPalette, ThemeManager, colors};
use crate::ui::file_dialog::{
    FileDialogFilter, FileDialogMode, FileDialogPurpose, OpenFileDialogRequest,
};
use crate::ui::multi_window::{
    DetachablePanel, DialogOpenUpdateSet, MultiWindowManager, dialog_backdrop_display,
};
use crate::ui::start_screen::{
    AppViewMode, CanvasSizePreset, HubState, spawn_editor_settings_cards,
    validate_canvas_dimensions,
};

const MAX_STARTUP_SCRIPT_CHIPS: usize = 60;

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
enum SettingsTab {
    #[default]
    General,
    Directories,
    InputPrinter,
    Localization,
    Preferences,
}

impl SettingsTab {
    const ALL: [Self; 5] = [
        Self::General,
        Self::Directories,
        Self::InputPrinter,
        Self::Localization,
        Self::Preferences,
    ];

    fn label(self) -> String {
        match self {
            Self::General => tr("project_settings.tab_general"),
            Self::Directories => tr("project_settings.tab_directories"),
            Self::InputPrinter => tr("project_settings.tab_input_printer"),
            Self::Localization => tr("project_settings.tab_localization"),
            Self::Preferences => tr("project_settings.tab_preferences"),
        }
    }
}

/// Resource storing draft edits and active section for the unified Preferences window.
#[derive(Resource, Default)]
pub struct ProjectSettingsPanelState {
    pub open: bool,
    pub section: PreferencesSection,
    active_tab: SettingsTab,
    doc: ProjectSettingsDocument,
    canvas_preset: CanvasSizePreset,
    // Raw text buffers for numeric & helper inputs so users can type partial numbers smoothly.
    canvas_w_text: String,
    canvas_h_text: String,
    startup_filter: String,
    stick_threshold_text: String,
    repeat_interval_text: String,
    printer_hide_ms_text: String,
    // Add-language draft row.
    new_lang_id: String,
    new_lang_name: String,
    new_lang_fallback: String,
    // Add-character-voice-volume draft row.
    new_char_voice_id: String,
    new_char_voice_vol: String,
    // Preference numeric buffers (empty = inherit engine default / omit key).
    pref_master_vol: String,
    pref_bgm_vol: String,
    pref_voice_vol: String,
    pref_sfx_vol: String,
    pref_movie_vol: String,
    pref_guide_vol: String,
    pref_duck_bgm_level: String,
    pref_text_interval: String,
    pref_auto_delay: String,
    pref_story_duration_scale: String,
    pref_voice_speed: String,
    pref_skip_time_scale: String,
    status_message: Option<String>,
    status_is_error: bool,
    pub dirty: bool,
    startup_chips_dirty: bool,
    pending_seed: bool,
    pending_scroll_top: bool,
    last_synced_icon_revision: u64,
    last_hub_revision: u64,
    last_lang_revision: u64,
    last_theme_revision: u64,
}

impl ProjectSettingsPanelState {
    fn load_from_project(&mut self, project: &EditorProject) {
        let settings_path = project.root.join("settings.hson");
        match ProjectSettingsDocument::load(&settings_path) {
            Ok(doc) => {
                self.doc = doc;
                self.status_message = None;
                self.status_is_error = false;
            }
            Err(err) => {
                let mut fallback = ProjectSettingsDocument::default();
                fallback.name = Some(project.name.clone());
                fallback.icon = project.settings_icon.clone();
                fallback.canvas_size = Some([project.canvas_size.0, project.canvas_size.1]);
                fallback.startup = Some(project.startup_script.clone());
                self.doc = fallback;
                self.status_message = Some(format!("Loaded fallback settings ({err})"));
                self.status_is_error = true;
            }
        }
        self.sync_buffers_from_doc();
        self.startup_filter.clear();
        self.new_lang_id.clear();
        self.new_lang_name.clear();
        self.new_lang_fallback.clear();
        self.new_char_voice_id.clear();
        self.new_char_voice_vol = "1.0".to_string();
        self.dirty = true;
        self.pending_scroll_top = true;
        self.last_synced_icon_revision = project.settings_icon_revision;
    }

    fn sync_buffers_from_doc(&mut self) {
        let [w, h] = self.doc.canvas_size.unwrap_or([1920, 1080]);
        self.canvas_preset = CanvasSizePreset::from_dimensions((w, h));
        self.canvas_w_text = w.to_string();
        self.canvas_h_text = h.to_string();

        let gp = self.doc.gamepad_navigation.config_or_default();
        self.stick_threshold_text = format!("{}", gp.stick_threshold);
        self.repeat_interval_text = gp.repeat_interval_ms.to_string();
        self.printer_hide_ms_text = self.doc.printer.hide_duration_ms.to_string();

        let p = &self.doc.user_preferences;
        self.pref_master_vol = fmt_opt_f32(p.master_volume);
        self.pref_bgm_vol = fmt_opt_f32(p.bgm_volume);
        self.pref_voice_vol = fmt_opt_f32(p.voice_volume);
        self.pref_sfx_vol = fmt_opt_f32(p.sfx_volume);
        self.pref_movie_vol = fmt_opt_f32(p.movie_volume);
        self.pref_guide_vol = fmt_opt_f32(p.guide_volume);
        self.pref_duck_bgm_level = fmt_opt_f32(p.duck_bgm_level);
        self.pref_text_interval = fmt_opt_f32(p.text_interval);
        self.pref_auto_delay = fmt_opt_f32(p.auto_delay);
        self.pref_story_duration_scale = fmt_opt_f32(p.story_duration_scale);
        self.pref_voice_speed = fmt_opt_f32(p.voice_speed);
        self.pref_skip_time_scale = fmt_opt_f32(p.reading.skip_time_scale);
    }

    /// Parses all numeric string buffers back into `self.doc` before validation/save.
    fn apply_numeric_buffers(&mut self) -> Result<(), String> {
        if let Some((w, h)) = self.canvas_preset.dimensions() {
            self.doc.canvas_size = Some([w, h]);
            self.canvas_w_text = w.to_string();
            self.canvas_h_text = h.to_string();
        } else {
            let (w, h) = validate_canvas_dimensions(&self.canvas_w_text, &self.canvas_h_text)?;
            self.doc.canvas_size = Some([w, h]);
        }

        if let GamepadNavigationDoc::Custom(ref mut cfg) = self.doc.gamepad_navigation {
            cfg.stick_threshold = self
                .stick_threshold_text
                .trim()
                .parse()
                .map_err(|_| {
                    format!(
                        "Invalid stickThreshold `{}`",
                        self.stick_threshold_text.trim()
                    )
                })?;
            cfg.repeat_interval_ms = self
                .repeat_interval_text
                .trim()
                .parse()
                .map_err(|_| {
                    format!(
                        "Invalid repeatIntervalMs `{}`",
                        self.repeat_interval_text.trim()
                    )
                })?;
        }

        let hide_trim = self.printer_hide_ms_text.trim();
        self.doc.printer.hide_duration_ms = if hide_trim.is_empty() {
            0
        } else {
            hide_trim
                .parse()
                .map_err(|_| format!("Invalid printer.hideDurationMs `{hide_trim}`"))?
        };

        let p = &mut self.doc.user_preferences;
        p.master_volume = parse_opt_f32(&self.pref_master_vol, "masterVolume")?;
        p.bgm_volume = parse_opt_f32(&self.pref_bgm_vol, "bgmVolume")?;
        p.voice_volume = parse_opt_f32(&self.pref_voice_vol, "voiceVolume")?;
        p.sfx_volume = parse_opt_f32(&self.pref_sfx_vol, "sfxVolume")?;
        p.movie_volume = parse_opt_f32(&self.pref_movie_vol, "movieVolume")?;
        p.guide_volume = parse_opt_f32(&self.pref_guide_vol, "guideVolume")?;
        p.duck_bgm_level = parse_opt_f32(&self.pref_duck_bgm_level, "duckBgmLevel")?;
        p.text_interval = parse_opt_f32(&self.pref_text_interval, "textInterval")?;
        p.auto_delay = parse_opt_f32(&self.pref_auto_delay, "autoDelay")?;
        p.story_duration_scale =
            parse_opt_f32(&self.pref_story_duration_scale, "storyDurationScale")?;
        p.voice_speed = parse_opt_f32(&self.pref_voice_speed, "voiceSpeed")?;
        p.reading.skip_time_scale =
            parse_opt_f32(&self.pref_skip_time_scale, "reading.skipTimeScale")?;

        Ok(())
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsBackdrop;

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsFrame;

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsHeader;

#[derive(Component, Default, Clone, Copy)]
struct PreferencesSidebar;

#[derive(Component, Clone, Copy)]
struct PreferencesSectionBtn(PreferencesSection);

#[derive(Component, Default, Clone, Copy)]
struct ProjectSettingsTabsBar;

#[derive(Component, Default, Clone, Copy)]
struct ProjectSettingsFooter;

#[derive(Component, Default, Clone, Copy)]
struct ProjectSettingsScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct ProjectSettingsBody;

#[derive(Component, Default, Clone, Copy)]
struct ProjectSettingsStatusText;

#[derive(Component, Default, Clone, Copy)]
struct StartupScriptChipsContainer;

#[derive(Component, Clone, Copy)]
struct SettingsTabBtn(SettingsTab);

#[derive(Component, Clone)]
struct InitialSettingsFieldValue(String);

#[derive(Component, Clone)]
struct SettingsFieldInput(SettingsFieldKey);

#[derive(Clone, Debug)]
enum SettingsFieldKey {
    Name,
    Id,
    Icon,
    CanvasW,
    CanvasH,
    Startup,
    StartupFilter,
    TexturesDir,
    CharactersDir,
    BackgroundsDir,
    BgmDir,
    SoundeffectsDir,
    VoiceDir,
    MoviesDir,
    ResRoot,
    FontsPath,
    StickThreshold,
    RepeatIntervalMs,
    PrinterHideMs,
    LocOriginal,
    LocLangId(usize),
    LocLangName(usize),
    LocLangFallback(usize),
    NewLangId,
    NewLangName,
    NewLangFallback,
    PrefMasterVol,
    PrefBgmVol,
    PrefVoiceVol,
    PrefSfxVol,
    PrefMovieVol,
    PrefGuideVol,
    PrefDuckBgmLevel,
    PrefTextInterval,
    PrefAutoDelay,
    PrefStoryDurationScale,
    PrefVoiceSpeed,
    PrefSkipTimeScale,
    CharVoiceVol(String),
    NewCharVoiceId,
    NewCharVoiceVol,
}

#[derive(Component, Clone, Copy)]
struct CanvasPresetBtn(CanvasSizePreset);

#[derive(Component, Clone)]
struct StartupScriptChip(String);

#[derive(Component, Clone, Copy)]
enum SettingsBoolToggle {
    KeyboardFocus,
    RenderingHdr,
    GpNintendoConfirmEast,
    GpLeftTriggerConfirms,
    GpRightTriggerSkips,
    GpCardinalNav,
    PrinterClearOnAdvance,
    LocalizationEnabled,
    PrefMasterMuted,
    PrefBgmMuted,
    PrefVoiceMuted,
    PrefSfxMuted,
    PrefMovieMuted,
    PrefGuideMuted,
    PrefDuckBgm,
    PrefSyncVoiceSpeed,
    PrefCutVoiceOnAdvance,
    PrefScreenEffects,
    PrefFullscreen,
    PrefHighlightRead,
    PrefSkipUnread,
    PrefSkipAfterChoice,
    PrefAutoAfterChoice,
}

#[derive(Component, Clone, Copy)]
struct TonemappingModeChip(hiraku_engine::TonemappingMode);

#[derive(Component, Clone, Copy)]
struct DebandDitherChip(Option<bool>);

#[derive(Component, Clone, Copy)]
enum GamepadModeChip {
    Disabled,
    EnabledDefault,
    Custom,
}

#[derive(Component, Clone)]
struct SetOriginalLangChip(String);

#[derive(Component, Clone, Copy)]
struct RemoveLangBtn(usize);

#[derive(Component, Clone)]
struct RemoveCharVoiceVolBtn(String);

#[derive(Component, Clone)]
struct QuickFillCharVoiceChip(String);

#[derive(Component, Clone)]
struct AutoVoiceCycleChip(Option<String>);

pub struct ProjectSettingsPanelPlugin;

impl Plugin for ProjectSettingsPanelPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ProjectSettingsPanelState>()
            .add_message::<OpenProjectSettingsRequest>()
            .add_message::<OpenPreferencesRequest>()
            .add_systems(
                Update,
                (
                    consume_open_project_settings_requests,
                    handle_project_settings_keyboard,
                    rebuild_project_settings_ui,
                    rebuild_startup_script_chips_on_filter,
                    seed_project_settings_inputs,
                    handle_project_settings_scroll,
                )
                    .chain()
                    .in_set(DialogOpenUpdateSet),
            );
    }
}

/// Full-screen centered Preferences modal overlay mounted inside `editor_root_scene`
/// (automatically detached into its own native OS window on desktop via `MultiWindowManager`).
pub fn project_settings_overlay_scene() -> impl Scene {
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
            padding: UiRect::all(px(18)),
        }
        ZIndex(165)
        ProjectSettingsBackdrop
        BackgroundColor({Color::srgba(0.02, 0.025, 0.035, 0.72)})
        Pickable::default()
        Children [
            Node {
                width: px(920),
                max_width: percent(94),
                height: px(660),
                max_height: percent(90),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                overflow: Overflow::clip(),
            }
            ProjectSettingsFrame
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.55))
            Pickable::default()
            Children [
                // Modal Header (hidden automatically when running inside native secondary OS window)
                Node {
                    width: percent(100),
                    height: px(42),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(16)),
                    border: UiRect::bottom(px(1)),
                    border_radius: BorderRadius::top(px(7)),
                }
                ProjectSettingsHeader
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
                        @{icons::icon(Icon::SlidersHorizontal, 15.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("Preferences")
                        LocalizedText("preferences.title")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(14.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 14.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Close (Esc)")
                    on(on_settings_close_clicked)
                ]
                --
                // Main split: Left Sidebar (Editor / Project) + Right Content Column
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
                    // Left category sidebar
                    Node {
                        width: px(184),
                        height: percent(100),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(10)),
                        row_gap: px(4),
                        border: UiRect::right(px(1)),
                    }
                    PreferencesSidebar
                    BackgroundColor({colors::TOOLBAR_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    --
                    // Right content area (sub-tabs + scroll body + project footer)
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        height: percent(100),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Stretch,
                        overflow: Overflow::clip(),
                    }
                    Children [
                        // Project sub-tabs bar (hidden when on Editor section)
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            flex_wrap: FlexWrap::Wrap,
                            align_items: AlignItems::Center,
                            padding: UiRect::axes(px(16), px(9)),
                            column_gap: px(6),
                            row_gap: px(6),
                            border: UiRect::bottom(px(1)),
                        }
                        BackgroundColor({colors::TOOLBAR_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        ProjectSettingsTabsBar
                        --
                        // Scrollable body
                        Node {
                            width: percent(100),
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_height: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::all(px(20)),
                            overflow: Overflow {
                                x: OverflowAxis::Clip,
                                y: OverflowAxis::Scroll,
                            },
                        }
                        ProjectSettingsScrollArea
                        ScrollPosition::default()
                        Pickable::default()
                        Children [
                            Node {
                                width: percent(100),
                                flex_shrink: 0.0,
                                display: Display::Flex,
                                flex_direction: FlexDirection::Column,
                                row_gap: px(14),
                            }
                            ProjectSettingsBody
                        ]
                        --
                        // Footer (shown on Project section: status/validation + Reload / Cancel / Save Settings)
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::SpaceBetween,
                            padding: UiRect::axes(px(16), px(10)),
                            column_gap: px(10),
                            border: UiRect::top(px(1)),
                        }
                        ProjectSettingsFooter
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
                                ProjectSettingsStatusText
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(12.0),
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
                                    @caption: bsn! {
                                        Text("Reload")
                                        LocalizedText("preferences.reload")
                                        TextFont {
                                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                                            font_size: size::COMPACT_FONT,
                                        }
                                        ~{PropagateOver::<TextFont>::default()}
                                        ThemedText
                                        Pickable::IGNORE
                                    },
                                    @variant: ButtonVariant::Plain,
                                }
                                on(on_settings_reload_clicked)
                                --
                                @FeathersButton {
                                    @caption: bsn! {
                                        Text("Close")
                                        LocalizedText("preferences.close")
                                        TextFont {
                                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                                            font_size: size::COMPACT_FONT,
                                        }
                                        ~{PropagateOver::<TextFont>::default()}
                                        ThemedText
                                        Pickable::IGNORE
                                    },
                                    @variant: ButtonVariant::Normal,
                                }
                                on(on_settings_close_clicked)
                                --
                                @FeathersButton {
                                    @caption: bsn! {
                                        Text("Save Settings")
                                        LocalizedText("preferences.save_project_settings")
                                        TextFont {
                                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                                            font_size: size::COMPACT_FONT,
                                        }
                                        ~{PropagateOver::<TextFont>::default()}
                                        ThemedText
                                        Pickable::IGNORE
                                    },
                                    @variant: ButtonVariant::Primary,
                                }
                                on(on_settings_save_clicked)
                            ]
                        ]
                    ]
                ]
            ]
        ]
    }
}

// ---------------------------------------------------------------------------
// Systems
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn consume_open_project_settings_requests(
    view_mode: Res<AppViewMode>,
    mut project_requests: MessageReader<OpenProjectSettingsRequest>,
    mut pref_requests: MessageReader<OpenPreferencesRequest>,
    hub: Option<Res<HubState>>,
    lang: Option<Res<LanguageState>>,
    theme: Option<Res<ThemeManager>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut requested_section: Option<PreferencesSection> = None;
    for req in pref_requests.read() {
        requested_section = Some(req.section);
    }
    if project_requests.read().count() > 0 {
        requested_section = Some(PreferencesSection::Project);
    }

    if let Some(sec) = requested_section {
        let effective_sec = if *view_mode == AppViewMode::Workbench {
            sec
        } else {
            PreferencesSection::Editor
        };
        let section_changed = state.section != effective_sec;
        state.section = effective_sec;
        project.show_project_settings = true;
        if !state.open {
            state.open = true;
            if *view_mode == AppViewMode::Workbench {
                state.load_from_project(&project);
            }
            state.dirty = true;
            redraw.write(RequestRedraw);
        } else if section_changed {
            state.dirty = true;
            state.pending_scroll_top = true;
            redraw.write(RequestRedraw);
        }
    }

    if *view_mode != AppViewMode::Workbench && state.open && state.section == PreferencesSection::Project {
        state.section = PreferencesSection::Editor;
        state.dirty = true;
        redraw.write(RequestRedraw);
    }

    if project.show_project_settings && !state.open {
        state.open = true;
        if *view_mode == AppViewMode::Workbench {
            state.load_from_project(&project);
        } else {
            state.section = PreferencesSection::Editor;
        }
        state.dirty = true;
        redraw.write(RequestRedraw);
    } else if !project.show_project_settings && state.open {
        state.open = false;
        state.dirty = true;
        redraw.write(RequestRedraw);
    } else if state.open {
        if project.settings_icon_revision != state.last_synced_icon_revision {
            state.last_synced_icon_revision = project.settings_icon_revision;
            if let Some(icon) = project.settings_icon.clone() {
                state.doc.icon = Some(icon);
                state.dirty = true;
                redraw.write(RequestRedraw);
            }
        }
        if let Some(hub) = hub.as_deref()
            && hub.revision != state.last_hub_revision
        {
            state.last_hub_revision = hub.revision;
            if state.section == PreferencesSection::Editor {
                state.dirty = true;
                redraw.write(RequestRedraw);
            }
        }
        if let Some(lang) = lang.as_deref()
            && lang.revision != state.last_lang_revision
        {
            state.last_lang_revision = lang.revision;
            state.dirty = true;
            redraw.write(RequestRedraw);
        }
        if let Some(theme) = theme.as_deref()
            && theme.revision != state.last_theme_revision
        {
            state.last_theme_revision = theme.revision;
            state.dirty = true;
            redraw.write(RequestRedraw);
        }
    }
}

fn handle_project_settings_keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.open {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        state.open = false;
        project.show_project_settings = false;
        state.dirty = true;
        redraw.write(RequestRedraw);
        return;
    }
    let modifier = keys.pressed(KeyCode::SuperLeft)
        || keys.pressed(KeyCode::SuperRight)
        || keys.pressed(KeyCode::ControlLeft)
        || keys.pressed(KeyCode::ControlRight);
    if modifier && keys.just_pressed(KeyCode::KeyS) {
        save_settings_to_project(&mut state, &mut project);
        redraw.write(RequestRedraw);
    }
}

fn handle_project_settings_scroll(
    state: Res<ProjectSettingsPanelState>,
    hover_map: Res<HoverMap>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<ProjectSettingsScrollArea>,
    >,
    q_body: Query<&ComputedNode, (With<ProjectSettingsBody>, Without<ProjectSettingsScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.open {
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
            ent == scroll_entity || parents.iter_ancestors(ent).any(|anc| anc == scroll_entity)
        })
    });
    if hovered {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 40.0).max(1.0);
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

fn seed_project_settings_inputs(
    mut state: ResMut<ProjectSettingsPanelState>,
    mut q_inputs: Query<(Entity, &InitialSettingsFieldValue, &mut EditableText)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.open || !state.pending_seed {
        return;
    }
    let mut seeded_any = false;
    for (ent, init, mut editable) in &mut q_inputs {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(init.0.clone().into()));
        editable.queue_edit(TextEdit::LineStart(false));
        commands.entity(ent).remove::<InitialSettingsFieldValue>();
        seeded_any = true;
    }
    if seeded_any {
        state.pending_seed = false;
        redraw.write(RequestRedraw);
    }
}

fn active_palette(theme: Option<&ThemeManager>) -> EditorPalette {
    theme
        .map(|t| t.active.clone())
        .unwrap_or_else(EditorPalette::dark)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn rebuild_project_settings_ui(
    multi: Option<Res<MultiWindowManager>>,
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    view_mode: Res<AppViewMode>,
    project: Res<EditorProject>,
    hub: Option<Res<HubState>>,
    theme: Option<Res<ThemeManager>>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut q_backdrop: Query<
        &mut Node,
        (
            With<ProjectSettingsBackdrop>,
            Without<ProjectSettingsTabsBar>,
            Without<ProjectSettingsFooter>,
        ),
    >,
    q_sidebar: Query<Entity, With<PreferencesSidebar>>,
    mut q_tabs: Query<
        (Entity, &mut Node),
        (
            With<ProjectSettingsTabsBar>,
            Without<ProjectSettingsBackdrop>,
            Without<ProjectSettingsFooter>,
        ),
    >,
    mut q_footer: Query<
        &mut Node,
        (
            With<ProjectSettingsFooter>,
            Without<ProjectSettingsBackdrop>,
            Without<ProjectSettingsTabsBar>,
        ),
    >,
    q_body: Query<Entity, With<ProjectSettingsBody>>,
    mut q_status: Query<(&mut Text, &mut TextColor), With<ProjectSettingsStatusText>>,
    mut q_scroll: Query<&mut ScrollPosition, With<ProjectSettingsScrollArea>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.dirty {
        return;
    }
    state.dirty = false;
    redraw.write(RequestRedraw);

    if let Ok(mut node) = q_backdrop.single_mut() {
        node.display = dialog_backdrop_display(
            state.open,
            DetachablePanel::Preferences,
            multi.as_deref(),
            headless.is_some(),
        );
    }
    if !state.open {
        return;
    }

    let palette = active_palette(theme.as_deref());
    let in_workbench = *view_mode == AppViewMode::Workbench;
    let is_project_section = state.section == PreferencesSection::Project;

    // 1. Rebuild left sidebar (`Editor` / `Project`)
    if let Ok(sidebar_ent) = q_sidebar.single() {
        commands.entity(sidebar_ent).despawn_children();
        let sections: &[(PreferencesSection, Icon, String)] = if in_workbench {
            &[
                (
                    PreferencesSection::Editor,
                    Icon::SlidersHorizontal,
                    tr("preferences.editor_tab"),
                ),
                (
                    PreferencesSection::Project,
                    Icon::FolderCog,
                    tr("preferences.project_tab"),
                ),
            ]
        } else {
            &[(
                PreferencesSection::Editor,
                Icon::SlidersHorizontal,
                tr("preferences.editor_tab"),
            )]
        };
        for (sec, icon, label) in sections {
            let active = state.section == *sec;
            let bg = if active {
                palette.tab_active_bg
            } else {
                Color::NONE
            };
            let border = if active {
                palette.tab_active_border
            } else {
                Color::NONE
            };
            let fg = if active {
                palette.text_primary
            } else {
                palette.text_muted
            };
            let label = label.clone();
            let item = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        height: px(36),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::horizontal(px(12)),
                        column_gap: px(9),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(6)),
                    }
                    BackgroundColor({bg})
                    BorderColor::all(border)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Children [
                        @{icons::icon(*icon, 15.0, fg)}
                        --
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(13.0),
                        }
                        TextColor({fg})
                        Pickable::IGNORE
                    ]
                })
                .insert(PreferencesSectionBtn(*sec))
                .observe(on_preferences_section_clicked)
                .id();
            commands.entity(sidebar_ent).add_child(item);
        }
    }

    // 2. Toggle Project sub-tabs bar & footer visibility
    if let Ok((tabs_entity, mut tabs_node)) = q_tabs.single_mut() {
        tabs_node.display = if is_project_section && in_workbench {
            Display::Flex
        } else {
            Display::None
        };
        commands.entity(tabs_entity).despawn_children();
        if is_project_section && in_workbench {
            for tab in SettingsTab::ALL {
                let active = state.active_tab == tab;
                let bg = if active {
                    palette.tab_active_bg
                } else {
                    palette.tab_inactive_bg
                };
                let border = if active {
                    palette.tab_active_border
                } else {
                    palette.panel_border
                };
                let fg = if active {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                let tab_label = tab.label();
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(12), px(5)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BackgroundColor({bg})
                        BorderColor::all(border)
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Children [
                            Text({tab_label})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({fg})
                            Pickable::IGNORE
                        ]
                    })
                    .insert(SettingsTabBtn(tab))
                    .observe(on_settings_tab_clicked)
                    .id();
                commands.entity(tabs_entity).add_child(chip);
            }
        }
    }

    if let Ok(mut footer_node) = q_footer.single_mut() {
        footer_node.display = if is_project_section && in_workbench {
            Display::Flex
        } else {
            Display::None
        };
    }

    if is_project_section
        && let Ok((mut status_text, mut status_color)) = q_status.single_mut()
    {
        if let Some(msg) = &state.status_message {
            status_text.0 = msg.clone();
            status_color.0 = if state.status_is_error {
                colors::ERROR_RED
            } else {
                colors::PLAY_GREEN
            };
        } else {
            status_text.0 = format!("Editing {}", project.root.join("settings.hson").display());
            status_color.0 = palette.text_muted;
        }
    }

    // 3. Rebuild active section/tab body
    let Ok(body_entity) = q_body.single() else {
        return;
    };
    commands.entity(body_entity).despawn_children();
    let mut spawned_inputs = false;

    match state.section {
        PreferencesSection::Editor => {
            if let Some(hub) = hub.as_deref() {
                let heading = tr("settings.title");
                let text_primary = palette.text_primary;
                let border_col = palette.hub_row_border;
                let header = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            max_width: px(720),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::bottom(px(8)),
                            border: UiRect::bottom(px(1)),
                        }
                        BorderColor::all(border_col)
                        Children [
                            Text({heading})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(18.0),
                            }
                            TextColor({text_primary})
                        ]
                    })
                    .id();
                commands.entity(body_entity).add_child(header);
                spawn_editor_settings_cards(&mut commands, body_entity, &hub.config, &palette);
            }
        }
        PreferencesSection::Project => {
            if !in_workbench {
                let msg = tr("preferences.no_project_open");
                let text_muted = palette.text_muted;
                let empty = commands
                    .spawn_scene(bsn! {
                        Text({msg})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(13.0),
                        }
                        TextColor({text_muted})
                    })
                    .id();
                commands.entity(body_entity).add_child(empty);
            } else {
                match state.active_tab {
                    SettingsTab::General => {
                        build_general_tab(
                            &mut commands,
                            body_entity,
                            &project,
                            &state,
                            &palette,
                            &mut spawned_inputs,
                        );
                    }
                    SettingsTab::Directories => {
                        build_directories_tab(
                            &mut commands,
                            body_entity,
                            &state,
                            &palette,
                            &mut spawned_inputs,
                        );
                    }
                    SettingsTab::InputPrinter => {
                        build_input_printer_tab(
                            &mut commands,
                            body_entity,
                            &state,
                            &palette,
                            &mut spawned_inputs,
                        );
                    }
                    SettingsTab::Localization => {
                        build_localization_tab(
                            &mut commands,
                            body_entity,
                            &state,
                            &palette,
                            &mut spawned_inputs,
                        );
                    }
                    SettingsTab::Preferences => {
                        build_preferences_tab(
                            &mut commands,
                            body_entity,
                            &project,
                            &state,
                            &palette,
                            &mut spawned_inputs,
                        );
                    }
                }
            }
        }
    }

    state.pending_seed = spawned_inputs;

    if state.pending_scroll_top
        && let Ok(mut scroll) = q_scroll.single_mut()
    {
        scroll.y = 0.0;
        state.pending_scroll_top = false;
    }
}

// ---------------------------------------------------------------------------
// Tab Builders
// ---------------------------------------------------------------------------

fn build_general_tab(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) {
    let tab_active_bg = palette.tab_active_bg;
    let tab_active_border = palette.tab_active_border;
    let graph_port_bg = palette.graph_port_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;

    let meta_sec = spawn_section_card(commands, "Project Metadata", palette);
    spawn_labeled_text_row(
        commands,
        meta_sec,
        "Project Name",
        state.doc.name.as_deref().unwrap_or(""),
        SettingsFieldKey::Name,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        meta_sec,
        "Project ID",
        state.doc.id.as_deref().unwrap_or(""),
        SettingsFieldKey::Id,
        palette,
        spawned_inputs,
    );

    // Icon path + Browse Icon button
    let icon_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(8),
            ..default()
        })
        .id();
    let icon_lbl = spawn_field_label(commands, "Icon Path", 130.0, palette);
    let icon_inp = spawn_text_input(
        commands,
        state.doc.icon.as_deref().unwrap_or(""),
        SettingsFieldKey::Icon,
        palette,
        spawned_inputs,
    );
    let browse_btn = commands
        .spawn_scene(bsn! {
            @FeathersButton {
                @caption: bsn! { @caption("Import Icon...") },
                @variant: ButtonVariant::Normal,
            }
            on(on_browse_icon_clicked)
        })
        .id();
    commands
        .entity(icon_row)
        .add_children(&[icon_lbl, icon_inp, browse_btn]);
    commands.entity(meta_sec).add_child(icon_row);
    commands.entity(parent).add_child(meta_sec);

    // Canvas size section (720p / 1080p / 2160p / Custom)
    let res_title = tr("project_settings.canvas_resolution");
    let res_sec = spawn_section_card(commands, &res_title, palette);
    let preset_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(6),
            row_gap: px(6),
            ..default()
        })
        .id();
    for preset in CanvasSizePreset::ALL {
        let active = state.canvas_preset == preset;
        let preset_label = preset.label();
        let pill = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(11), px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({preset_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(CanvasPresetBtn(preset))
            .observe(on_canvas_preset_clicked)
            .id();
        commands.entity(preset_row).add_child(pill);
    }
    commands.entity(res_sec).add_child(preset_row);

    if state.canvas_preset == CanvasSizePreset::Custom {
        let custom_row = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
                ..default()
            })
            .id();
        let w_lbl_str = tr("new_project.width");
        let h_lbl_str = tr("new_project.height");
        let w_lbl = spawn_field_label(commands, &w_lbl_str, 70.0, palette);
        let w_inp = spawn_text_input(
            commands,
            &state.canvas_w_text,
            SettingsFieldKey::CanvasW,
            palette,
            spawned_inputs,
        );
        let h_lbl = spawn_field_label(commands, &h_lbl_str, 56.0, palette);
        let h_inp = spawn_text_input(
            commands,
            &state.canvas_h_text,
            SettingsFieldKey::CanvasH,
            palette,
            spawned_inputs,
        );
        commands
            .entity(custom_row)
            .add_children(&[w_lbl, w_inp, h_lbl, h_inp]);
        commands.entity(res_sec).add_child(custom_row);
    }
    commands.entity(parent).add_child(res_sec);

    // 3D Rendering (optional HDR + Tonemapping)
    let render_sec = spawn_section_card(commands, "3D Rendering (HDR & Tonemapping)", palette);
    spawn_bool_toggle_row(
        commands,
        render_sec,
        "hdr (16-bit float 3D pipeline)",
        state.doc.rendering.hdr,
        SettingsBoolToggle::RenderingHdr,
        palette,
    );
    let tm_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            column_gap: px(6),
            row_gap: px(6),
            ..default()
        })
        .id();
    let tm_lbl = spawn_field_label(commands, "Tonemapping", 120.0, palette);
    commands.entity(tm_row).add_child(tm_lbl);
    for (mode, label) in [
        (hiraku_engine::TonemappingMode::None, "None"),
        (hiraku_engine::TonemappingMode::AgX, "AgX"),
        (hiraku_engine::TonemappingMode::TonyMcMapface, "TonyMcMapface"),
        (hiraku_engine::TonemappingMode::AcesFitted, "ACES Fitted"),
        (hiraku_engine::TonemappingMode::BlenderFilmic, "Blender Filmic"),
        (hiraku_engine::TonemappingMode::Reinhard, "Reinhard"),
        (hiraku_engine::TonemappingMode::ReinhardLuminance, "Reinhard Lum"),
        (hiraku_engine::TonemappingMode::SomewhatBoringDisplayTransform, "SBDT"),
    ] {
        let active = state.doc.rendering.tonemapping == mode;
        let lbl = label.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(9), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(TonemappingModeChip(mode))
            .observe(on_tonemapping_chip_clicked)
            .id();
        commands.entity(tm_row).add_child(chip);
    }
    commands.entity(render_sec).add_child(tm_row);

    let dither_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(6),
            ..default()
        })
        .id();
    let dither_lbl = spawn_field_label(commands, "Deband Dither", 120.0, palette);
    commands.entity(dither_row).add_child(dither_lbl);
    for (value, label) in [(None, "Auto"), (Some(true), "On"), (Some(false), "Off")] {
        let active = state.doc.rendering.deband_dither == value;
        let lbl = label.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(9), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(DebandDitherChip(value))
            .observe(on_deband_dither_chip_clicked)
            .id();
        commands.entity(dither_row).add_child(chip);
    }
    commands.entity(render_sec).add_child(dither_row);
    commands.entity(parent).add_child(render_sec);

    // Startup script picker (any non-UI script, including nested subfolders)
    let startup_sec = spawn_section_card(
        commands,
        "Startup Script (Any Story Script or Subfolder)",
        palette,
    );
    let current_startup = state.doc.effective_startup().unwrap_or("");
    spawn_labeled_text_row(
        commands,
        startup_sec,
        "Startup Path",
        current_startup,
        SettingsFieldKey::Startup,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        startup_sec,
        "Filter Scripts",
        &state.startup_filter,
        SettingsFieldKey::StartupFilter,
        palette,
        spawned_inputs,
    );

    let chips_row = commands
        .spawn((
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(5),
                row_gap: px(5),
                ..default()
            },
            StartupScriptChipsContainer,
        ))
        .id();
    populate_startup_script_chips(
        commands,
        chips_row,
        project,
        current_startup,
        &state.startup_filter,
        palette,
    );
    commands.entity(startup_sec).add_child(chips_row);
    commands.entity(parent).add_child(startup_sec);
}

fn populate_startup_script_chips(
    commands: &mut Commands,
    chips_row: Entity,
    project: &EditorProject,
    current_startup: &str,
    filter: &str,
    palette: &EditorPalette,
) {
    let tab_active_bg = palette.tab_active_bg;
    let tab_active_border = palette.tab_active_border;
    let graph_port_bg = palette.graph_port_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;

    let needle = filter.trim().to_ascii_lowercase();
    let mut shown = 0usize;
    let mut hidden = 0usize;
    for (path, doc) in &project.documents {
        if doc.is_ui_script {
            continue;
        }
        if !needle.is_empty() && !path.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        if shown >= MAX_STARTUP_SCRIPT_CHIPS {
            hidden += 1;
            continue;
        }
        let active = current_startup == path.as_str();
        let path_label = path.clone();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({path_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(StartupScriptChip(path.clone()))
            .observe(on_startup_script_chip_clicked)
            .id();
        commands.entity(chips_row).add_child(chip);
        shown += 1;
    }
    if hidden > 0 {
        let note = spawn_muted_note(
            commands,
            &format!("+{hidden} more scripts — use Filter Scripts above to narrow"),
            palette,
        );
        commands.entity(chips_row).add_child(note);
    }
}

fn rebuild_startup_script_chips_on_filter(
    project: Res<EditorProject>,
    theme: Option<Res<ThemeManager>>,
    mut state: ResMut<ProjectSettingsPanelState>,
    q_chips_container: Query<Entity, With<StartupScriptChipsContainer>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.open || !state.startup_chips_dirty {
        return;
    }
    state.startup_chips_dirty = false;
    if let Ok(container) = q_chips_container.single() {
        let palette = active_palette(theme.as_deref());
        commands.entity(container).despawn_children();
        let current_startup = state.doc.effective_startup().unwrap_or("").to_string();
        populate_startup_script_chips(
            &mut commands,
            container,
            &project,
            &current_startup,
            &state.startup_filter,
            &palette,
        );
        redraw.write(RequestRedraw);
    }
}

fn build_directories_tab(
    commands: &mut Commands,
    parent: Entity,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) {
    let sec = spawn_section_card(
        commands,
        "Asset Directory Overrides (leave blank for engine default)",
        palette,
    );
    let rows: &[(&str, Option<&str>, SettingsFieldKey)] = &[
        (
            "texturesDir (textures)",
            state.doc.textures_dir.as_deref(),
            SettingsFieldKey::TexturesDir,
        ),
        (
            "charactersDir (characters)",
            state.doc.characters_dir.as_deref(),
            SettingsFieldKey::CharactersDir,
        ),
        (
            "backgroundsDir (legacy)",
            state.doc.backgrounds_dir.as_deref(),
            SettingsFieldKey::BackgroundsDir,
        ),
        (
            "bgmDir (bgm)",
            state.doc.bgm_dir.as_deref(),
            SettingsFieldKey::BgmDir,
        ),
        (
            "soundeffectsDir (soundeffects)",
            state.doc.soundeffects_dir.as_deref(),
            SettingsFieldKey::SoundeffectsDir,
        ),
        (
            "voiceDir (voice)",
            state.doc.voice_dir.as_deref(),
            SettingsFieldKey::VoiceDir,
        ),
        (
            "moviesDir (movies)",
            state.doc.movies_dir.as_deref(),
            SettingsFieldKey::MoviesDir,
        ),
        (
            "resRoot (optional)",
            state.doc.res_root.as_deref(),
            SettingsFieldKey::ResRoot,
        ),
        (
            "fonts.path (fonts)",
            state.doc.fonts_path.as_deref(),
            SettingsFieldKey::FontsPath,
        ),
    ];
    for (label, val, key) in rows {
        spawn_labeled_text_row(
            commands,
            sec,
            label,
            val.unwrap_or(""),
            key.clone(),
            palette,
            spawned_inputs,
        );
    }
    commands.entity(parent).add_child(sec);
}

fn build_input_printer_tab(
    commands: &mut Commands,
    parent: Entity,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) {
    let tab_active_bg = palette.tab_active_bg;
    let tab_active_border = palette.tab_active_border;
    let graph_port_bg = palette.graph_port_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;

    let input_sec = spawn_section_card(commands, "Keyboard & Gamepad Navigation", palette);
    spawn_bool_toggle_row(
        commands,
        input_sec,
        "keyboardFocus (Physical keyboard UI focus)",
        state.doc.keyboard_focus,
        SettingsBoolToggle::KeyboardFocus,
        palette,
    );

    let gp_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(6),
            ..default()
        })
        .id();
    let gp_lbl = spawn_field_label(commands, "gamepadNavigation", 160.0, palette);
    commands.entity(gp_row).add_child(gp_lbl);

    for (mode, label) in [
        (GamepadModeChip::Disabled, "Disabled"),
        (GamepadModeChip::EnabledDefault, "Enabled (Default)"),
        (GamepadModeChip::Custom, "Custom Table"),
    ] {
        let active = matches!(
            (mode, state.doc.gamepad_navigation),
            (GamepadModeChip::Disabled, GamepadNavigationDoc::Disabled)
                | (
                    GamepadModeChip::EnabledDefault,
                    GamepadNavigationDoc::EnabledDefault
                )
                | (GamepadModeChip::Custom, GamepadNavigationDoc::Custom(_))
        );
        let mode_label = label.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(10), px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({mode_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(mode)
            .observe(on_gamepad_mode_clicked)
            .id();
        commands.entity(gp_row).add_child(chip);
    }
    commands.entity(input_sec).add_child(gp_row);

    if let GamepadNavigationDoc::Custom(cfg) = state.doc.gamepad_navigation {
        spawn_bool_toggle_row(
            commands,
            input_sec,
            "nintendoConfirmEast",
            cfg.nintendo_confirm_east,
            SettingsBoolToggle::GpNintendoConfirmEast,
            palette,
        );
        spawn_bool_toggle_row(
            commands,
            input_sec,
            "leftTriggerConfirms",
            cfg.left_trigger_confirms,
            SettingsBoolToggle::GpLeftTriggerConfirms,
            palette,
        );
        spawn_bool_toggle_row(
            commands,
            input_sec,
            "rightTriggerSkips",
            cfg.right_trigger_skips,
            SettingsBoolToggle::GpRightTriggerSkips,
            palette,
        );
        spawn_bool_toggle_row(
            commands,
            input_sec,
            "cardinalNavigation",
            cfg.cardinal_navigation,
            SettingsBoolToggle::GpCardinalNav,
            palette,
        );
        spawn_labeled_text_row(
            commands,
            input_sec,
            "stickThreshold (0 < x <= 1)",
            &state.stick_threshold_text,
            SettingsFieldKey::StickThreshold,
            palette,
            spawned_inputs,
        );
        spawn_labeled_text_row(
            commands,
            input_sec,
            "repeatIntervalMs (> 0)",
            &state.repeat_interval_text,
            SettingsFieldKey::RepeatIntervalMs,
            palette,
            spawned_inputs,
        );
    }
    commands.entity(parent).add_child(input_sec);

    let printer_sec = spawn_section_card(commands, "Dialogue Printer (printer)", palette);
    spawn_bool_toggle_row(
        commands,
        printer_sec,
        "clearOnAdvance (Clear text box when advancing)",
        state.doc.printer.clear_on_advance,
        SettingsBoolToggle::PrinterClearOnAdvance,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        printer_sec,
        "hideDurationMs (ms)",
        &state.printer_hide_ms_text,
        SettingsFieldKey::PrinterHideMs,
        palette,
        spawned_inputs,
    );
    commands.entity(parent).add_child(printer_sec);
}

fn build_localization_tab(
    commands: &mut Commands,
    parent: Entity,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) {
    let tab_active_bg = palette.tab_active_bg;
    let tab_active_border = palette.tab_active_border;
    let graph_port_bg = palette.graph_port_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;

    let sec = spawn_section_card(
        commands,
        "Multi-Language Localization (localization)",
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        sec,
        "Enable Multi-Language Localization",
        state.doc.localization.is_some(),
        SettingsBoolToggle::LocalizationEnabled,
        palette,
    );

    if let Some(ref loc) = state.doc.localization {
        // Validation badge
        let (val_msg, val_color) = match loc.validate() {
            Ok(()) => ("Localization schema valid".to_string(), colors::PLAY_GREEN),
            Err(err) => (format!("Validation error: {err}"), colors::ERROR_RED),
        };
        let badge = commands
            .spawn_scene(bsn! {
                Text({val_msg})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(12.0),
                }
                TextColor({val_color})
            })
            .id();
        commands.entity(sec).add_child(badge);

        // Original language input + quick chips
        spawn_labeled_text_row(
            commands,
            sec,
            "Original Language ID",
            &loc.original,
            SettingsFieldKey::LocOriginal,
            palette,
            spawned_inputs,
        );
        if !loc.languages.is_empty() {
            let orig_row = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                    row_gap: px(5),
                    ..default()
                })
                .id();
            let note = spawn_muted_note(commands, "Set original:", palette);
            commands.entity(orig_row).add_child(note);
            for lang in &loc.languages {
                let active = loc.original == lang.id;
                let lang_id_label = lang.id.clone();
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(8), px(3)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                        BorderColor::all(if active { tab_active_border } else { panel_border })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Children [
                            Text({lang_id_label})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.5),
                            }
                            TextColor({if active { text_primary } else { text_muted }})
                            Pickable::IGNORE
                        ]
                    })
                    .insert(SetOriginalLangChip(lang.id.clone()))
                    .observe(on_set_original_lang_clicked)
                    .id();
                commands.entity(orig_row).add_child(chip);
            }
            commands.entity(sec).add_child(orig_row);
        }

        // Declared languages table
        let hdr = spawn_muted_note(
            commands,
            "Declared Languages (ID | Display Name | Fallback ID)",
            palette,
        );
        commands.entity(sec).add_child(hdr);

        for (idx, lang) in loc.languages.iter().enumerate() {
            let row = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                    ..default()
                })
                .id();
            let id_inp = spawn_text_input(
                commands,
                &lang.id,
                SettingsFieldKey::LocLangId(idx),
                palette,
                spawned_inputs,
            );
            let name_inp = spawn_text_input(
                commands,
                &lang.name,
                SettingsFieldKey::LocLangName(idx),
                palette,
                spawned_inputs,
            );
            let fb_inp = spawn_text_input(
                commands,
                lang.fallback.as_deref().unwrap_or(""),
                SettingsFieldKey::LocLangFallback(idx),
                palette,
                spawned_inputs,
            );
            let rm_btn = commands
                .spawn_scene(bsn! {
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Trash2, 12.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Remove Language")
                })
                .insert(RemoveLangBtn(idx))
                .observe(on_remove_lang_clicked)
                .id();
            commands
                .entity(row)
                .add_children(&[id_inp, name_inp, fb_inp, rm_btn]);
            commands.entity(sec).add_child(row);
        }

        // Add new language row
        let add_hdr = spawn_muted_note(
            commands,
            "Add Language (ID, Name, Optional Fallback)",
            palette,
        );
        commands.entity(sec).add_child(add_hdr);
        let add_row = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                ..default()
            })
            .id();
        let new_id = spawn_text_input(
            commands,
            &state.new_lang_id,
            SettingsFieldKey::NewLangId,
            palette,
            spawned_inputs,
        );
        let new_name = spawn_text_input(
            commands,
            &state.new_lang_name,
            SettingsFieldKey::NewLangName,
            palette,
            spawned_inputs,
        );
        let new_fb = spawn_text_input(
            commands,
            &state.new_lang_fallback,
            SettingsFieldKey::NewLangFallback,
            palette,
            spawned_inputs,
        );
        let add_btn = commands
            .spawn_scene(bsn! {
                @FeathersButton {
                    @caption: bsn! { @caption("+ Add") },
                    @variant: ButtonVariant::Normal,
                }
                on(on_add_lang_clicked)
            })
            .id();
        commands
            .entity(add_row)
            .add_children(&[new_id, new_name, new_fb, add_btn]);
        commands.entity(sec).add_child(add_row);
    }

    commands.entity(parent).add_child(sec);
}

fn build_preferences_tab(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) {
    let tab_active_bg = palette.tab_active_bg;
    let tab_active_border = palette.tab_active_border;
    let graph_port_bg = palette.graph_port_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;

    let p = &state.doc.user_preferences;

    let vol_sec = spawn_section_card(
        commands,
        "Default Audio Volumes (0.0 - 1.0, blank = default)",
        palette,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "masterVolume",
        &state.pref_master_vol,
        SettingsFieldKey::PrefMasterVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "bgmVolume",
        &state.pref_bgm_vol,
        SettingsFieldKey::PrefBgmVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "voiceVolume",
        &state.pref_voice_vol,
        SettingsFieldKey::PrefVoiceVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "sfxVolume",
        &state.pref_sfx_vol,
        SettingsFieldKey::PrefSfxVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "movieVolume",
        &state.pref_movie_vol,
        SettingsFieldKey::PrefMovieVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "guideVolume",
        &state.pref_guide_vol,
        SettingsFieldKey::PrefGuideVol,
        palette,
        spawned_inputs,
    );
    spawn_bool_toggle_row(
        commands,
        vol_sec,
        "duckBgm (Duck BGM during voice playback)",
        p.duck_bgm.unwrap_or(false),
        SettingsBoolToggle::PrefDuckBgm,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "duckBgmLevel (0.0 - 1.0)",
        &state.pref_duck_bgm_level,
        SettingsFieldKey::PrefDuckBgmLevel,
        palette,
        spawned_inputs,
    );
    commands.entity(parent).add_child(vol_sec);

    // Default Mute toggles
    let mute_sec = spawn_section_card(commands, "Default Channel Mutes & Display", palette);
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "masterMuted",
        p.master_muted.unwrap_or(false),
        SettingsBoolToggle::PrefMasterMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "bgmMuted",
        p.bgm_muted.unwrap_or(false),
        SettingsBoolToggle::PrefBgmMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "voiceMuted",
        p.voice_muted.unwrap_or(false),
        SettingsBoolToggle::PrefVoiceMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "sfxMuted",
        p.sfx_muted.unwrap_or(false),
        SettingsBoolToggle::PrefSfxMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "movieMuted",
        p.movie_muted.unwrap_or(false),
        SettingsBoolToggle::PrefMovieMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "guideMuted",
        p.guide_muted.unwrap_or(false),
        SettingsBoolToggle::PrefGuideMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "screenEffects",
        p.screen_effects.unwrap_or(true),
        SettingsBoolToggle::PrefScreenEffects,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "fullscreen",
        p.fullscreen.unwrap_or(false),
        SettingsBoolToggle::PrefFullscreen,
        palette,
    );
    commands.entity(parent).add_child(mute_sec);

    // Pacing & Reading preferences
    let pace_sec = spawn_section_card(commands, "Text Pacing & Reading Defaults", palette);
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "textInterval (sec/char, 0..10)",
        &state.pref_text_interval,
        SettingsFieldKey::PrefTextInterval,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "autoDelay (sec, 0..10)",
        &state.pref_auto_delay,
        SettingsFieldKey::PrefAutoDelay,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "storyDurationScale (0..2)",
        &state.pref_story_duration_scale,
        SettingsFieldKey::PrefStoryDurationScale,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "voiceSpeed (1..3)",
        &state.pref_voice_speed,
        SettingsFieldKey::PrefVoiceSpeed,
        palette,
        spawned_inputs,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "syncVoiceSpeed",
        p.sync_voice_speed.unwrap_or(false),
        SettingsBoolToggle::PrefSyncVoiceSpeed,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "cutVoiceOnAdvance",
        p.cut_voice_on_advance.unwrap_or(false),
        SettingsBoolToggle::PrefCutVoiceOnAdvance,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "reading.skipTimeScale (0..1)",
        &state.pref_skip_time_scale,
        SettingsFieldKey::PrefSkipTimeScale,
        palette,
        spawned_inputs,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "reading.highlightRead",
        p.reading.highlight_read.unwrap_or(false),
        SettingsBoolToggle::PrefHighlightRead,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "reading.skipUnread",
        p.reading.skip_unread.unwrap_or(false),
        SettingsBoolToggle::PrefSkipUnread,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "reading.skipAfterChoice",
        p.reading.skip_after_choice.unwrap_or(false),
        SettingsBoolToggle::PrefSkipAfterChoice,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "reading.autoAfterChoice",
        p.reading.auto_after_choice.unwrap_or(true),
        SettingsBoolToggle::PrefAutoAfterChoice,
        palette,
    );

    // reading.autoVoice selector
    let av_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            column_gap: px(5),
            ..default()
        })
        .id();
    let av_lbl = spawn_field_label(commands, "reading.autoVoice", 160.0, palette);
    commands.entity(av_row).add_child(av_lbl);
    for (opt_val, label) in [
        (None, "Default"),
        (Some("always"), "always"),
        (Some("nextVoiced"), "nextVoiced"),
        (Some("never"), "never"),
    ] {
        let active = p.reading.auto_voice.as_deref() == opt_val;
        let av_label = label.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({av_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(AutoVoiceCycleChip(opt_val.map(ToString::to_string)))
            .observe(on_auto_voice_chip_clicked)
            .id();
        commands.entity(av_row).add_child(chip);
    }
    commands.entity(pace_sec).add_child(av_row);
    commands.entity(parent).add_child(pace_sec);

    // characterVoiceVolumes section
    let cv_sec = spawn_section_card(
        commands,
        "Character Voice Volumes (characterVoiceVolumes)",
        palette,
    );
    if p.character_voice_volumes.is_empty() {
        let note = spawn_muted_note(
            commands,
            "No per-character voice volume overrides configured yet.",
            palette,
        );
        commands.entity(cv_sec).add_child(note);
    } else {
        for (char_id, vol) in &p.character_voice_volumes {
            let row = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                    ..default()
                })
                .id();
            let lbl = spawn_field_label(commands, char_id, 160.0, palette);
            let inp = spawn_text_input(
                commands,
                &format!("{vol}"),
                SettingsFieldKey::CharVoiceVol(char_id.clone()),
                palette,
                spawned_inputs,
            );
            let rm_btn = commands
                .spawn_scene(bsn! {
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Trash2, 12.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Remove Character Volume Override")
                })
                .insert(RemoveCharVoiceVolBtn(char_id.clone()))
                .observe(on_remove_char_voice_vol_clicked)
                .id();
            commands.entity(row).add_children(&[lbl, inp, rm_btn]);
            commands.entity(cv_sec).add_child(row);
        }
    }

    // Add character voice volume row
    let add_cv_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(6),
            ..default()
        })
        .id();
    let new_ch_inp = spawn_text_input(
        commands,
        &state.new_char_voice_id,
        SettingsFieldKey::NewCharVoiceId,
        palette,
        spawned_inputs,
    );
    let new_vol_inp = spawn_text_input(
        commands,
        &state.new_char_voice_vol,
        SettingsFieldKey::NewCharVoiceVol,
        palette,
        spawned_inputs,
    );
    let add_cv_btn = commands
        .spawn_scene(bsn! {
            @FeathersButton {
                @caption: bsn! { @caption("+ Add") },
                @variant: ButtonVariant::Normal,
            }
            on(on_add_char_voice_vol_clicked)
        })
        .id();
    commands
        .entity(add_cv_row)
        .add_children(&[new_ch_inp, new_vol_inp, add_cv_btn]);
    commands.entity(cv_sec).add_child(add_cv_row);

    // Quick-fill chips from existing project characters (bounded to 12)
    let quick_chars: Vec<&str> = project
        .assets
        .engine_catalog
        .characters
        .iter()
        .map(|c| c.id.as_str())
        .filter(|id| !p.character_voice_volumes.contains_key(*id))
        .take(12)
        .collect();
    if !quick_chars.is_empty() {
        let qrow = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: px(5),
                row_gap: px(5),
                ..default()
            })
            .id();
        let lbl = spawn_muted_note(commands, "Quick add:", palette);
        commands.entity(qrow).add_child(lbl);
        for cid in quick_chars {
            let chip_label = format!("+ {cid}");
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(8), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({graph_port_bg})
                    BorderColor::all(panel_border)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Children [
                        Text({chip_label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({text_primary})
                        Pickable::IGNORE
                    ]
                })
                .insert(QuickFillCharVoiceChip(cid.to_string()))
                .observe(on_quick_fill_char_voice_clicked)
                .id();
            commands.entity(qrow).add_child(chip);
        }
        commands.entity(cv_sec).add_child(qrow);
    }

    if !p.extra.is_empty() || !p.reading.extra.is_empty() {
        let extra_count = p.extra.len() + p.reading.extra.len();
        let note = spawn_muted_note(
            commands,
            &format!("{extra_count} custom userPreferences key(s) will be preserved losslessly on save."),
            palette,
        );
        commands.entity(cv_sec).add_child(note);
    }

    commands.entity(parent).add_child(cv_sec);
}

// ---------------------------------------------------------------------------
// Reusable UI Widget Helpers
// ---------------------------------------------------------------------------

fn spawn_section_card(commands: &mut Commands, title: &str, palette: &EditorPalette) -> Entity {
    let title_text = title.to_string();
    let bg = palette.toolbar_bg;
    let border = palette.panel_border;
    let fg = palette.text_primary;
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(14)),
                row_gap: px(9),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(7)),
            }
            BackgroundColor({bg})
            BorderColor::all(border)
            Children [
                Text({title_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({fg})
            ]
        })
        .id()
}

fn spawn_field_label(
    commands: &mut Commands,
    label: &str,
    width_px: f32,
    palette: &EditorPalette,
) -> Entity {
    let label_text = label.to_string();
    let fg = palette.text_muted;
    commands
        .spawn_scene(bsn! {
            Node {
                width: px(width_px),
                flex_shrink: 0.0,
                overflow: Overflow::clip(),
            }
            Children [
                Text({label_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(12.0),
                }
                TextColor({fg})
            ]
        })
        .id()
}

fn spawn_muted_note(commands: &mut Commands, text: &str, palette: &EditorPalette) -> Entity {
    let note_text = text.to_string();
    let fg = palette.text_muted;
    commands
        .spawn_scene(bsn! {
            Text({note_text})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(11.5),
            }
            TextColor({fg})
        })
        .id()
}

fn spawn_text_input(
    commands: &mut Commands,
    initial_value: &str,
    key: SettingsFieldKey,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) -> Entity {
    *spawned_inputs = true;
    let border = palette.panel_border;
    let container = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(70),
                min_height: px(28),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BorderColor::all(border)
        })
        .id();
    let input = commands
        .spawn_scene(bsn! {
            @FeathersTextInput
            InheritableFont {
                font: fonts::MONO,
                font_size: FontSize::Px(12.0),
            }
            on(on_settings_field_changed)
        })
        .insert((
            SettingsFieldInput(key),
            InitialSettingsFieldValue(initial_value.to_string()),
        ))
        .id();
    commands.entity(container).add_child(input);
    container
}

fn spawn_labeled_text_row(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    initial_value: &str,
    key: SettingsFieldKey,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) {
    let row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(8),
            ..default()
        })
        .id();
    let lbl = spawn_field_label(commands, label, 195.0, palette);
    let inp = spawn_text_input(commands, initial_value, key, palette, spawned_inputs);
    commands.entity(row).add_children(&[lbl, inp]);
    commands.entity(parent).add_child(row);
}

fn spawn_bool_toggle_row(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    enabled: bool,
    toggle: SettingsBoolToggle,
    palette: &EditorPalette,
) {
    let label_text = label.to_string();
    let state_text = if enabled { "Enabled" } else { "Off" };
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;
    let pill_bg = if enabled {
        palette.tab_active_bg
    } else {
        palette.graph_port_bg
    };
    let pill_border = if enabled {
        palette.tab_active_border
    } else {
        palette.panel_border
    };
    let pill_fg = if enabled { text_primary } else { text_muted };
    let row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            column_gap: px(8),
            ..default()
        })
        .id();
    let lbl = commands
        .spawn_scene(bsn! {
            Text({label_text})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(12.0),
            }
            TextColor({text_primary})
        })
        .id();
    let pill = commands
        .spawn_scene(bsn! {
            Node {
                min_width: px(72),
                padding: UiRect::axes(px(10), px(4)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({pill_bg})
            BorderColor::all(pill_border)
            EntityCursor::System(SystemCursorIcon::Pointer)
            Children [
                Text({state_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({pill_fg})
                Pickable::IGNORE
            ]
        })
        .insert(toggle)
        .observe(on_bool_toggle_clicked)
        .id();
    commands.entity(row).add_children(&[lbl, pill]);
    commands.entity(parent).add_child(row);
}

// ---------------------------------------------------------------------------
// Observers & Event Handlers
// ---------------------------------------------------------------------------

fn on_settings_close_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    state.open = false;
    project.show_project_settings = false;
    state.dirty = true;
}

fn on_settings_reload_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    state.load_from_project(&project);
    state.status_message = Some("Reloaded settings.hson from disk".to_string());
    state.status_is_error = false;
}

fn on_settings_save_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    save_settings_to_project(&mut state, &mut project);
}

fn save_settings_to_project(
    state: &mut ProjectSettingsPanelState,
    project: &mut EditorProject,
) {
    if let Err(err) = state.apply_numeric_buffers() {
        state.status_message = Some(err);
        state.status_is_error = true;
        state.dirty = true;
        return;
    }

    if let Err(errs) = state.doc.validate() {
        state.status_message = Some(format!("Validation failed: {}", errs.join("; ")));
        state.status_is_error = true;
        state.dirty = true;
        return;
    }

    let settings_path = project.root.join("settings.hson");
    if let Err(err) = state.doc.save(&settings_path) {
        state.status_message = Some(err);
        state.status_is_error = true;
        state.dirty = true;
        return;
    }

    // Sync live EditorProject fields immediately.
    if let Some(name) = state.doc.name.as_deref().filter(|s| !s.trim().is_empty()) {
        project.name = name.trim().to_string();
    }
    project.settings_icon = state.doc.icon.clone();
    if let Some([w, h]) = state.doc.canvas_size {
        project.canvas_size = (w, h);
    }
    if let Some(startup) = state.doc.effective_startup() {
        project.startup_script = startup.to_string();
    }
    project.refresh_assets();
    project.rebuild_graph();
    project.run_diagnostics();
    project.log_info("Saved project/settings.hson");
    project.bump();

    state.status_message = Some("Saved settings.hson".to_string());
    state.status_is_error = false;
    state.dirty = true;
}

fn on_settings_tab_clicked(
    mut press: On<PointerPress>,
    q_tabs: Query<&SettingsTabBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&SettingsTabBtn(tab)) = q_tabs.get(press.event_target()) {
        if state.active_tab != tab {
            let _ = state.apply_numeric_buffers();
            state.active_tab = tab;
            state.pending_scroll_top = true;
            state.dirty = true;
        }
        press.propagate(false);
    }
}

fn on_browse_icon_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Project Icon (.png, .ico, .icns)".to_string(),
        mode: FileDialogMode::OpenFile,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Icon Images",
            &["png", "ico", "icns", "webp", "jpg", "jpeg"],
        )],
        purpose: FileDialogPurpose::AssetImportIcon,
    });
}

fn on_preferences_section_clicked(
    mut press: On<PointerPress>,
    q_btns: Query<&PreferencesSectionBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&PreferencesSectionBtn(sec)) = q_btns.get(press.event_target()) {
        if state.section != sec {
            state.section = sec;
            state.dirty = true;
            state.pending_scroll_top = true;
        }
        press.propagate(false);
    }
}

fn on_canvas_preset_clicked(
    mut press: On<PointerPress>,
    q_btns: Query<&CanvasPresetBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&CanvasPresetBtn(preset)) = q_btns.get(press.event_target()) {
        state.canvas_preset = preset;
        if let Some((w, h)) = preset.dimensions() {
            state.doc.canvas_size = Some([w, h]);
            state.canvas_w_text = w.to_string();
            state.canvas_h_text = h.to_string();
        }
        state.dirty = true;
        press.propagate(false);
    }
}

fn on_startup_script_chip_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&StartupScriptChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(StartupScriptChip(path)) = q_chips.get(press.event_target()) {
        state.doc.startup = Some(path.clone());
        state.doc.boot_startup = None;
        state.dirty = true;
        press.propagate(false);
    }
}

fn on_gamepad_mode_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&GamepadModeChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&mode) = q_chips.get(press.event_target()) {
        let prev_cfg = state.doc.gamepad_navigation.config_or_default();
        state.doc.gamepad_navigation = match mode {
            GamepadModeChip::Disabled => GamepadNavigationDoc::Disabled,
            GamepadModeChip::EnabledDefault => GamepadNavigationDoc::EnabledDefault,
            GamepadModeChip::Custom => GamepadNavigationDoc::Custom(prev_cfg),
        };
        state.sync_buffers_from_doc();
        state.dirty = true;
        press.propagate(false);
    }
}

fn on_bool_toggle_clicked(
    mut press: On<PointerPress>,
    q_toggles: Query<&SettingsBoolToggle>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&toggle) = q_toggles.get(press.event_target()) else {
        return;
    };
    press.propagate(false);

    match toggle {
        SettingsBoolToggle::KeyboardFocus => {
            state.doc.keyboard_focus = !state.doc.keyboard_focus;
        }
        SettingsBoolToggle::RenderingHdr => {
            state.doc.rendering.hdr = !state.doc.rendering.hdr;
        }
        SettingsBoolToggle::GpNintendoConfirmEast => {
            if let GamepadNavigationDoc::Custom(ref mut cfg) = state.doc.gamepad_navigation {
                cfg.nintendo_confirm_east = !cfg.nintendo_confirm_east;
            }
        }
        SettingsBoolToggle::GpLeftTriggerConfirms => {
            if let GamepadNavigationDoc::Custom(ref mut cfg) = state.doc.gamepad_navigation {
                cfg.left_trigger_confirms = !cfg.left_trigger_confirms;
            }
        }
        SettingsBoolToggle::GpRightTriggerSkips => {
            if let GamepadNavigationDoc::Custom(ref mut cfg) = state.doc.gamepad_navigation {
                cfg.right_trigger_skips = !cfg.right_trigger_skips;
            }
        }
        SettingsBoolToggle::GpCardinalNav => {
            if let GamepadNavigationDoc::Custom(ref mut cfg) = state.doc.gamepad_navigation {
                cfg.cardinal_navigation = !cfg.cardinal_navigation;
            }
        }
        SettingsBoolToggle::PrinterClearOnAdvance => {
            state.doc.printer.clear_on_advance = !state.doc.printer.clear_on_advance;
        }
        SettingsBoolToggle::LocalizationEnabled => {
            if state.doc.localization.is_some() {
                state.doc.localization = None;
            } else {
                state.doc.localization = Some(LocalizationDoc {
                    original: "en".to_string(),
                    languages: vec![LanguageEntryDoc {
                        id: "en".to_string(),
                        name: "English".to_string(),
                        fallback: None,
                    }],
                });
            }
        }
        SettingsBoolToggle::PrefMasterMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.master_muted, false);
        }
        SettingsBoolToggle::PrefBgmMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.bgm_muted, false);
        }
        SettingsBoolToggle::PrefVoiceMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.voice_muted, false);
        }
        SettingsBoolToggle::PrefSfxMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.sfx_muted, false);
        }
        SettingsBoolToggle::PrefMovieMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.movie_muted, false);
        }
        SettingsBoolToggle::PrefGuideMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.guide_muted, false);
        }
        SettingsBoolToggle::PrefDuckBgm => {
            toggle_opt_bool(&mut state.doc.user_preferences.duck_bgm, false);
        }
        SettingsBoolToggle::PrefSyncVoiceSpeed => {
            toggle_opt_bool(&mut state.doc.user_preferences.sync_voice_speed, false);
        }
        SettingsBoolToggle::PrefCutVoiceOnAdvance => {
            toggle_opt_bool(&mut state.doc.user_preferences.cut_voice_on_advance, false);
        }
        SettingsBoolToggle::PrefScreenEffects => {
            toggle_opt_bool(&mut state.doc.user_preferences.screen_effects, true);
        }
        SettingsBoolToggle::PrefFullscreen => {
            toggle_opt_bool(&mut state.doc.user_preferences.fullscreen, false);
        }
        SettingsBoolToggle::PrefHighlightRead => {
            toggle_opt_bool(
                &mut state.doc.user_preferences.reading.highlight_read,
                false,
            );
        }
        SettingsBoolToggle::PrefSkipUnread => {
            toggle_opt_bool(&mut state.doc.user_preferences.reading.skip_unread, false);
        }
        SettingsBoolToggle::PrefSkipAfterChoice => {
            toggle_opt_bool(
                &mut state.doc.user_preferences.reading.skip_after_choice,
                false,
            );
        }
        SettingsBoolToggle::PrefAutoAfterChoice => {
            toggle_opt_bool(
                &mut state.doc.user_preferences.reading.auto_after_choice,
                true,
            );
        }
    }
    state.dirty = true;
}

fn on_tonemapping_chip_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&TonemappingModeChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&TonemappingModeChip(mode)) = q_chips.get(press.event_target()) {
        state.doc.rendering.tonemapping = mode;
        state.dirty = true;
        press.propagate(false);
    }
}

fn on_deband_dither_chip_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&DebandDitherChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&DebandDitherChip(value)) = q_chips.get(press.event_target()) {
        state.doc.rendering.deband_dither = value;
        state.dirty = true;
        press.propagate(false);
    }
}

fn on_set_original_lang_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&SetOriginalLangChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(SetOriginalLangChip(id)) = q_chips.get(press.event_target())
        && let Some(ref mut loc) = state.doc.localization
    {
        loc.original = id.clone();
        state.dirty = true;
        press.propagate(false);
    }
}

fn on_remove_lang_clicked(
    activate: On<Activate>,
    q_btns: Query<&RemoveLangBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if let Ok(&RemoveLangBtn(idx)) = q_btns.get(activate.event_target())
        && let Some(ref mut loc) = state.doc.localization
        && idx < loc.languages.len()
    {
        loc.languages.remove(idx);
        state.dirty = true;
    }
}

fn on_add_lang_clicked(_: On<Activate>, mut state: ResMut<ProjectSettingsPanelState>) {
    let id = state.new_lang_id.trim().to_string();
    let name = state.new_lang_name.trim().to_string();
    let fb = non_empty_opt(&state.new_lang_fallback);
    if id.is_empty() || name.is_empty() {
        state.status_message = Some("Enter both a language ID and display name.".to_string());
        state.status_is_error = true;
        state.dirty = true;
        return;
    }
    if let Some(ref mut loc) = state.doc.localization {
        loc.languages.push(LanguageEntryDoc {
            id,
            name,
            fallback: fb,
        });
        state.new_lang_id.clear();
        state.new_lang_name.clear();
        state.new_lang_fallback.clear();
        state.status_message = None;
        state.status_is_error = false;
        state.dirty = true;
    }
}

fn on_auto_voice_chip_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&AutoVoiceCycleChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(AutoVoiceCycleChip(val)) = q_chips.get(press.event_target()) {
        state.doc.user_preferences.reading.auto_voice = val.clone();
        state.dirty = true;
        press.propagate(false);
    }
}

fn on_add_char_voice_vol_clicked(_: On<Activate>, mut state: ResMut<ProjectSettingsPanelState>) {
    let cid = state.new_char_voice_id.trim().to_string();
    if cid.is_empty() {
        state.status_message = Some("Enter a character ID for voice volume.".to_string());
        state.status_is_error = true;
        state.dirty = true;
        return;
    }
    let vol: f32 = match state.new_char_voice_vol.trim().parse::<f32>() {
        Ok(v) if v.is_finite() && (0.0..=1.0).contains(&v) => v,
        _ => {
            state.status_message =
                Some("Character voice volume must be a number between 0.0 and 1.0.".to_string());
            state.status_is_error = true;
            state.dirty = true;
            return;
        }
    };
    state
        .doc
        .user_preferences
        .character_voice_volumes
        .insert(cid, vol);
    state.new_char_voice_id.clear();
    state.new_char_voice_vol = "1.0".to_string();
    state.status_message = None;
    state.status_is_error = false;
    state.dirty = true;
}

fn on_quick_fill_char_voice_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickFillCharVoiceChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(QuickFillCharVoiceChip(cid)) = q_chips.get(press.event_target()) {
        state
            .doc
            .user_preferences
            .character_voice_volumes
            .insert(cid.clone(), 1.0);
        state.dirty = true;
        press.propagate(false);
    }
}

fn on_remove_char_voice_vol_clicked(
    activate: On<Activate>,
    q_btns: Query<&RemoveCharVoiceVolBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if let Ok(RemoveCharVoiceVolBtn(cid)) = q_btns.get(activate.event_target()) {
        state
            .doc
            .user_preferences
            .character_voice_volumes
            .remove(cid);
        state.dirty = true;
    }
}

fn on_settings_field_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_inputs: Query<(&EditableText, &SettingsFieldInput)>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if state.pending_seed || focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((editable, SettingsFieldInput(key))) = q_inputs.get(change.event_target()) else {
        return;
    };
    let val = editable.value().to_string();

    match key {
        SettingsFieldKey::Name => state.doc.name = non_empty_opt(&val),
        SettingsFieldKey::Id => state.doc.id = non_empty_opt(&val),
        SettingsFieldKey::Icon => state.doc.icon = non_empty_opt(&val),
        SettingsFieldKey::CanvasW => state.canvas_w_text = val,
        SettingsFieldKey::CanvasH => state.canvas_h_text = val,
        SettingsFieldKey::Startup => {
            state.doc.startup = non_empty_opt(&val);
            state.doc.boot_startup = None;
        }
        SettingsFieldKey::StartupFilter => {
            if state.startup_filter != val {
                state.startup_filter = val;
                state.startup_chips_dirty = true;
            }
        }
        SettingsFieldKey::TexturesDir => state.doc.textures_dir = non_empty_opt(&val),
        SettingsFieldKey::CharactersDir => state.doc.characters_dir = non_empty_opt(&val),
        SettingsFieldKey::BackgroundsDir => state.doc.backgrounds_dir = non_empty_opt(&val),
        SettingsFieldKey::BgmDir => state.doc.bgm_dir = non_empty_opt(&val),
        SettingsFieldKey::SoundeffectsDir => state.doc.soundeffects_dir = non_empty_opt(&val),
        SettingsFieldKey::VoiceDir => state.doc.voice_dir = non_empty_opt(&val),
        SettingsFieldKey::MoviesDir => state.doc.movies_dir = non_empty_opt(&val),
        SettingsFieldKey::ResRoot => state.doc.res_root = non_empty_opt(&val),
        SettingsFieldKey::FontsPath => state.doc.fonts_path = non_empty_opt(&val),
        SettingsFieldKey::StickThreshold => state.stick_threshold_text = val,
        SettingsFieldKey::RepeatIntervalMs => state.repeat_interval_text = val,
        SettingsFieldKey::PrinterHideMs => state.printer_hide_ms_text = val,
        SettingsFieldKey::LocOriginal => {
            if let Some(ref mut loc) = state.doc.localization {
                loc.original = val.trim().to_string();
            }
        }
        SettingsFieldKey::LocLangId(idx) => {
            if let Some(ref mut loc) = state.doc.localization
                && let Some(entry) = loc.languages.get_mut(*idx)
            {
                entry.id = val.trim().to_string();
            }
        }
        SettingsFieldKey::LocLangName(idx) => {
            if let Some(ref mut loc) = state.doc.localization
                && let Some(entry) = loc.languages.get_mut(*idx)
            {
                entry.name = val;
            }
        }
        SettingsFieldKey::LocLangFallback(idx) => {
            if let Some(ref mut loc) = state.doc.localization
                && let Some(entry) = loc.languages.get_mut(*idx)
            {
                entry.fallback = non_empty_opt(&val);
            }
        }
        SettingsFieldKey::NewLangId => state.new_lang_id = val,
        SettingsFieldKey::NewLangName => state.new_lang_name = val,
        SettingsFieldKey::NewLangFallback => state.new_lang_fallback = val,
        SettingsFieldKey::PrefMasterVol => state.pref_master_vol = val,
        SettingsFieldKey::PrefBgmVol => state.pref_bgm_vol = val,
        SettingsFieldKey::PrefVoiceVol => state.pref_voice_vol = val,
        SettingsFieldKey::PrefSfxVol => state.pref_sfx_vol = val,
        SettingsFieldKey::PrefMovieVol => state.pref_movie_vol = val,
        SettingsFieldKey::PrefGuideVol => state.pref_guide_vol = val,
        SettingsFieldKey::PrefDuckBgmLevel => state.pref_duck_bgm_level = val,
        SettingsFieldKey::PrefTextInterval => state.pref_text_interval = val,
        SettingsFieldKey::PrefAutoDelay => state.pref_auto_delay = val,
        SettingsFieldKey::PrefStoryDurationScale => state.pref_story_duration_scale = val,
        SettingsFieldKey::PrefVoiceSpeed => state.pref_voice_speed = val,
        SettingsFieldKey::PrefSkipTimeScale => state.pref_skip_time_scale = val,
        SettingsFieldKey::CharVoiceVol(cid) => {
            if let Ok(parsed) = val.trim().parse::<f32>()
                && parsed.is_finite()
            {
                state
                    .doc
                    .user_preferences
                    .character_voice_volumes
                    .insert(cid.clone(), parsed);
            }
        }
        SettingsFieldKey::NewCharVoiceId => state.new_char_voice_id = val,
        SettingsFieldKey::NewCharVoiceVol => state.new_char_voice_vol = val,
    }
}

// ---------------------------------------------------------------------------
// Small Formatting / Parsing Utilities
// ---------------------------------------------------------------------------

fn non_empty_opt(s: &str) -> Option<String> {
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn fmt_opt_f32(v: Option<f32>) -> String {
    v.map(|f| format!("{f}")).unwrap_or_default()
}

fn parse_opt_f32(raw: &str, field: &str) -> Result<Option<f32>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val: f32 = trimmed
        .parse()
        .map_err(|_| format!("Invalid number for `{field}`: `{trimmed}`"))?;
    Ok(Some(val))
}

fn toggle_opt_bool(slot: &mut Option<bool>, default_val: bool) {
    let current = slot.unwrap_or(default_val);
    *slot = Some(!current);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> App {
        let mut app = App::new();
        app.insert_resource(AppViewMode::Workbench)
            .insert_resource(EditorProject::load_embedded_demo())
            .init_resource::<ProjectSettingsPanelState>()
            .add_message::<OpenProjectSettingsRequest>()
            .add_message::<OpenPreferencesRequest>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, consume_open_project_settings_requests);
        app
    }

    #[test]
    fn open_project_settings_request_opens_idempotently() {
        let mut app = test_app();

        // Single request opens Preferences directly on the Project section.
        app.world_mut().write_message(OpenProjectSettingsRequest);
        app.update();
        assert!(app.world().resource::<EditorProject>().show_project_settings);
        assert!(app.world().resource::<ProjectSettingsPanelState>().open);
        assert_eq!(
            app.world().resource::<ProjectSettingsPanelState>().section,
            PreferencesSection::Project
        );

        // Opening Preferences on Editor switches section cleanly while staying open.
        app.world_mut().write_message(OpenPreferencesRequest {
            section: PreferencesSection::Editor,
        });
        app.update();
        assert!(app.world().resource::<ProjectSettingsPanelState>().open);
        assert_eq!(
            app.world().resource::<ProjectSettingsPanelState>().section,
            PreferencesSection::Editor
        );

        // Sending another project request keeps the window open and focuses Project.
        app.world_mut().write_message(OpenProjectSettingsRequest);
        app.update();
        assert!(app.world().resource::<EditorProject>().show_project_settings);
        assert!(app.world().resource::<ProjectSettingsPanelState>().open);
        assert_eq!(
            app.world().resource::<ProjectSettingsPanelState>().section,
            PreferencesSection::Project
        );

        // Multiple requests in the same frame also open cleanly when starting closed.
        app.world_mut()
            .resource_mut::<EditorProject>()
            .show_project_settings = false;
        app.update();
        assert!(!app.world().resource::<ProjectSettingsPanelState>().open);

        app.world_mut().write_message(OpenProjectSettingsRequest);
        app.world_mut().write_message(OpenProjectSettingsRequest);
        app.update();
        assert!(app.world().resource::<EditorProject>().show_project_settings);
        assert!(app.world().resource::<ProjectSettingsPanelState>().open);
    }

    #[test]
    fn preferences_theme_switch_marks_dirty_and_rebuilds_with_active_palette_and_thumbnails() {
        use crate::theme::{ThemeLockedColor, ThemeManager, ThemePreference};
        use crate::ui::start_screen::SettingsThemeChip;

        let mut app = App::new();
        let theme_mgr = ThemeManager::new(ThemePreference::Bright);
        let bright_palette = theme_mgr.active.clone();

        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .insert_resource(AppViewMode::Workbench)
        .insert_resource(EditorProject::load_embedded_demo())
        .insert_resource(HubState::load())
        .insert_resource(theme_mgr)
        .init_resource::<ProjectSettingsPanelState>()
            .add_message::<OpenProjectSettingsRequest>()
            .add_message::<OpenPreferencesRequest>()
            .add_message::<RequestRedraw>()
            .add_systems(
                Update,
                (
                    consume_open_project_settings_requests,
                    rebuild_project_settings_ui,
                )
                    .chain(),
            );

        // Spawn minimal Preferences shell containers needed by rebuild_project_settings_ui.
        app.world_mut().spawn((
            ProjectSettingsBackdrop,
            Node {
                display: Display::None,
                ..default()
            },
        ));
        app.world_mut()
            .spawn((PreferencesSidebar, Node::default()));
        app.world_mut()
            .spawn((ProjectSettingsTabsBar, Node::default()));
        app.world_mut().spawn((
            ProjectSettingsScrollArea,
            Node::default(),
            ScrollPosition::default(),
        ));
        app.world_mut()
            .spawn((ProjectSettingsBody, Node::default()));
        app.world_mut()
            .spawn((ProjectSettingsFooter, Node::default()));
        app.world_mut().spawn((
            ProjectSettingsStatusText,
            Text::new(""),
            TextColor::default(),
        ));

        // Open Preferences directly on the Editor section while Bright theme is active.
        app.world_mut().write_message(OpenPreferencesRequest {
            section: PreferencesSection::Editor,
        });
        app.update();

        // All 3 visual theme thumbnail cards (Dark, Bright, FollowSystem) must be spawned
        // with ThemeLockedColor preview swatches and Bright-theme active typography.
        let world = app.world_mut();
        let chips: Vec<ThemePreference> = world
            .query::<&SettingsThemeChip>()
            .iter(world)
            .map(|c| c.0)
            .collect();
        assert_eq!(
            chips,
            vec![
                ThemePreference::Dark,
                ThemePreference::Bright,
                ThemePreference::FollowSystem,
            ],
            "Preferences -> Editor must render all three theme thumbnail cards"
        );
        let locked_count = world.query::<&ThemeLockedColor>().iter(world).count();
        assert!(
            locked_count >= 20,
            "Theme thumbnail preview panes must tag fixed swatches with ThemeLockedColor"
        );
        // Active sidebar item text must use Bright palette primary ink (dark), not Dark white ink.
        let has_bright_primary_text = world
            .query_filtered::<&TextColor, Without<ThemeLockedColor>>()
            .iter(world)
            .any(|tc| tc.0 == bright_palette.text_primary);
        assert!(
            has_bright_primary_text,
            "Preferences UI rebuilt in Bright mode must use Bright palette text_primary"
        );

        // Switching to Dark theme while Preferences is open must bump last_theme_revision and rebuild
        // with Dark palette text_primary (no stale black text).
        app.world_mut()
            .resource_mut::<ThemeManager>()
            .set_preference(ThemePreference::Dark);
        let dark_palette = app.world().resource::<ThemeManager>().active.clone();
        app.update();

        let world = app.world_mut();
        assert_eq!(
            world.resource::<ProjectSettingsPanelState>().last_theme_revision,
            world.resource::<ThemeManager>().revision,
            "Preferences state must track ThemeManager revision across live switches"
        );
        let has_dark_primary_text = world
            .query_filtered::<&TextColor, Without<ThemeLockedColor>>()
            .iter(world)
            .any(|tc| tc.0 == dark_palette.text_primary);
        assert!(
            has_dark_primary_text,
            "Preferences UI rebuilt after Bright -> Dark switch must use Dark palette text_primary"
        );
        let has_stale_bright_ink = world
            .query_filtered::<&TextColor, Without<ThemeLockedColor>>()
            .iter(world)
            .any(|tc| tc.0 == bright_palette.text_primary);
        assert!(
            !has_stale_bright_ink,
            "No stale Bright-mode dark text should remain after switching to Dark theme"
        );
    }
}
