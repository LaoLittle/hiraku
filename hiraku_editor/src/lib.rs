//! Standalone visual novel editor for the Hiraku engine.
//!
//! Built with Bevy 0.20, official `bevy_feathers` widgets & theming, `bsn!` declarative UI,
//! and GPU-accelerated cubic Bezier node-graph wires adapted from Jackdaw.

rust_i18n::i18n!("locales", fallback = "en");

pub mod automation;
pub mod i18n;
pub mod icons;
#[cfg(not(target_arch = "wasm32"))]
pub mod ipc_host;
#[cfg(not(target_arch = "wasm32"))]
pub mod ipc_runner;
pub mod layout;
pub mod model;
pub mod theme;
pub mod ui;

use std::path::PathBuf;
use std::time::Duration;

use bevy::{
    app::ScheduleRunnerPlugin,
    asset::{AssetMetaCheck, AssetPlugin},
    feathers::{FeathersPlugins, theme::UiTheme},
    prelude::*,
    window::{ExitCondition, WindowPlugin},
    winit::{WinitPlugin, WinitSettings},
};
use hiraku_engine::runtime_control::{HostCheckpointRecording, RuntimeExitPolicy};
#[cfg(target_arch = "wasm32")]
use hiraku_engine::{HirakuPluginGroup, RuntimeLaunchConfig, configure_runtime_app};

use crate::automation::{AutomationConfig, AutomationPlugin, HeadlessRenderTarget};

use crate::i18n::{EditorI18nPlugin, EditorLanguage, LanguageState};
use crate::layout::{EditorLayoutPlugin, EditorLayoutState};
use crate::model::EditorProject;
#[cfg(not(target_arch = "wasm32"))]
use crate::model::ensure_silent_standby_project;
use crate::theme::{EditorThemePlugin, ThemeManager, editor_theme_for};
use crate::ui::{
    about_window::AboutWindowPlugin,
    asset_browser::AssetBrowserPlugin,
    autocomplete::AutocompletePlugin,
    character_preview::CharacterPreviewPlugin,
    command_list::CommandListPlugin,
    file_dialog::FileDialogPlugin,
    inspector::InspectorPlugin,
    ui_editor::UiEditorPlugin,
    log_window::LogWindowPlugin,
    multi_window::MultiWindowPlugin,
    node_graph::StoryGraphPlugin,
    project_settings_panel::ProjectSettingsPanelPlugin,
    quick_jump::QuickJumpPlugin,
    script_editor::ScriptEditorPlugin,
    start_screen::{AppViewMode, HubState, StartScreenPlugin},
    toolbar::ToolbarPlugin,
    viewport::{ViewportPlaybackState, ViewportPlugin},
    window_chrome::{WindowChromePlugin, configure_editor_window},
};

pub const HUB_WINDOW_SIZE: (u32, u32) = (980, 640);
pub const WORKBENCH_WINDOW_SIZE: (u32, u32) = (1540, 920);

#[derive(Clone, Debug, Default)]
pub struct EditorLaunchOptions {
    pub project_root: Option<PathBuf>,
    pub initial_script: Option<String>,
    pub headless: bool,
    pub automation_socket: Option<PathBuf>,
}

/// Builds the configured Bevy `App` for `hiraku_editor`.
///
/// - When `project_root` is `None`, launches into the Unity Hub-style **Hiraku Hub** Start Screen.
/// - When `project_root` is `Some(dir)`, opens that project directly in the Editor Workbench
///   and registers it in `hub.hson`.
pub fn build_editor_app_with_options(opts: EditorLaunchOptions) -> App {
    #[cfg(target_arch = "wasm32")]
    console_error_panic_hook::set_once();

    let project_root = opts.project_root;
    let initial_script = opts.initial_script;
    let headless = opts.headless;
    let automation_socket = opts.automation_socket;
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut hub_state = HubState::load();
    let load_start = bevy::platform::time::Instant::now();

    let window_title = "Hiraku Editor".to_string();
    #[cfg(target_arch = "wasm32")]
    let (initial_view_mode, project, initial_paused, startup_summary) = {
        let _ = (project_root, initial_script);
        let project = EditorProject::load_embedded_demo();
        let load_ms = load_start.elapsed().as_millis();
        let summary = format!(
            "Loaded bundled web project \"{}\" ({} scripts, {} graph nodes, {} edges) in {}ms",
            project.name,
            project.documents.len(),
            project.graph.nodes.len(),
            project.graph.edges.len(),
            load_ms,
        );
        (AppViewMode::Workbench, project, true, summary)
    };
    #[cfg(not(target_arch = "wasm32"))]
    let (initial_view_mode, project, initial_paused, startup_summary) =
        if let Some(dir) = project_root {
            let dir = model::canonicalize_clean(&dir);
            let mut project = EditorProject::load_directory(&dir);
            if !project.structure.workspace_session_path().is_file() {
                project.show_line_numbers = hub_state.config.show_line_numbers;
                project.show_call_wires = hub_state.config.show_call_wires;
                project.expand_all_if_blocks = hub_state.config.expand_all_if_blocks;
            }
            if let Some(script) = initial_script.as_deref() {
                project.open_script(script);
            }
            hub_state.config.register_project(&project.workspace_root);
            let _ = hub_state.config.save();
            let load_ms = load_start.elapsed().as_millis();
            let summary = format!(
                "Loaded project \"{}\" ({} scripts, {} graph nodes, {} edges) in {}ms",
                project.name,
                project.documents.len(),
                project.graph.nodes.len(),
                project.graph.edges.len(),
                load_ms,
            );
            (AppViewMode::Workbench, project, true, summary)
        } else {
            let standby = ensure_silent_standby_project();
            let project = EditorProject::load_directory(&standby);
            let summary = format!(
                "Started Hiraku Editor ({} registered projects)",
                hub_state.config.projects.len()
            );
            (AppViewMode::Hub, project, true, summary)
        };

    let initial_layout = EditorLayoutState {
        left_width: project.initial_session.left_width,
        right_width: project.initial_session.right_width,
        viewport_ratio: project.initial_session.viewport_ratio,
        left_split_ratio: 0.62,
        viewport_maximized: false,
        active_drag: None,
    };

    let asset_root = project.root.to_string_lossy().into_owned();
    #[cfg(not(target_arch = "wasm32"))]
    let (ipc_project_root, ipc_storage_dir) = (
        project.root.clone(),
        Some(project.structure.temp_dir.clone()),
    );

    let mut app = App::new();
    std::cfg_select! {
        target_arch = "wasm32" => {
            let mut launch = RuntimeLaunchConfig::directory(asset_root.clone())
                .with_storage_root(project.structure.temp_dir.clone())
                .with_initial_overlay(project.build_vfs_overlay());
            launch.window_title = window_title.clone();
            configure_runtime_app(&mut app, launch);
        }
        _ => {
            ipc_host::configure_host_app(&mut app, project.root.clone());
        }
    }

    let initial_resolution = match initial_view_mode {
        AppViewMode::Hub => HUB_WINDOW_SIZE,
        AppViewMode::Workbench => WORKBENCH_WINDOW_SIZE,
    };

    if headless {
        let mut virtual_window = configure_editor_window(window_title, initial_resolution);
        virtual_window.resolution.set_scale_factor_override(Some(1.0));
        app.add_plugins((
            DefaultPlugins
                .build()
                .disable::<WinitPlugin>()
                .set(AssetPlugin {
                    file_path: asset_root,
                    meta_check: AssetMetaCheck::Never,
                    ..default()
                })
                .set(WindowPlugin {
                    primary_window: Some(virtual_window),
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                }),
            ScheduleRunnerPlugin::run_loop(Duration::from_millis(16)),
            FeathersPlugins,
            hiraku_petals::PetalsPlugin,
        ));
        let rt = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            HeadlessRenderTarget::allocate(&mut images, initial_resolution.0, initial_resolution.1)
        };
        app.insert_resource(rt);
    } else {
        app.add_plugins((
            DefaultPlugins
                .set(AssetPlugin {
                    file_path: asset_root,
                    meta_check: AssetMetaCheck::Never,
                    ..default()
                })
                .set(WindowPlugin {
                    primary_window: Some(configure_editor_window(window_title, initial_resolution)),
                    exit_condition: ExitCondition::OnPrimaryClosed,
                    ..default()
                }),
            FeathersPlugins,
            hiraku_petals::PetalsPlugin,
        ))
        .insert_resource(std::cfg_select! {
            target_arch = "wasm32" => { WinitSettings::game() }
            _ => { WinitSettings::desktop_app() }
        });
    }

    let initial_lang = EditorLanguage::from_code(&hub_state.config.language);
    let initial_theme_pref = hub_state.config.theme;
    let initial_theme_mgr = ThemeManager::new(initial_theme_pref);
    let initial_clear = initial_theme_mgr.active.workspace_bg;

    app.insert_resource(UiTheme(editor_theme_for(initial_theme_pref)))
        .insert_resource(ClearColor(initial_clear))
        .insert_resource(LanguageState::new(initial_lang))
        .insert_resource(initial_theme_mgr)
        .insert_resource(RuntimeExitPolicy::NotifyHost)
        .insert_resource(HostCheckpointRecording::ENABLED)
        .insert_resource(initial_view_mode)
        .insert_resource(hub_state)
        .insert_resource(project);

    if headless || automation_socket.is_some() {
        app.insert_resource(AutomationConfig {
            headless,
            socket_path: automation_socket,
        })
        .add_plugins(AutomationPlugin);
    }

    // Embedded live Hiraku runtime:
    // - wasm32: in-process `HirakuPluginGroup` (unchanged).
    // - native: isolated multi-process `EngineIpcHostPlugin` + standalone preview plugins.
    std::cfg_select! {
        target_arch = "wasm32" => {
            app.add_plugins(HirakuPluginGroup);
        }
        _ => {
            app.add_plugins((
                hiraku_engine::toon::HirakuToonPlugin,
                hiraku_video::HirakuVideoPlugin,
                hiraku_uastc::UastcPlugin,
                ipc_host::EngineIpcHostPlugin::new(
                    ipc_project_root,
                    ipc_storage_dir,
                    initial_paused,
                ),
            ));
        }
    }

    // Embed GPU shaders & Lucide icon font at crate root so URIs resolve to `embedded://hiraku_editor/...`.
    bevy::asset::embedded_asset!(&mut app, "shaders/connection.wesl");
    bevy::asset::embedded_asset!(&mut app, "shaders/graph_grid.wesl");
    // Lucide icon font is registered by `hiraku_petals::PetalsPlugin` from `lucide_icons::LUCIDE_FONT_BYTES`.

    // Editor workbench & Start Screen plugins.
    app.add_plugins((
        WindowChromePlugin,
        EditorLayoutPlugin,
        StartScreenPlugin,
        ToolbarPlugin,
        AssetBrowserPlugin,
        CharacterPreviewPlugin,
        UiEditorPlugin,
        LogWindowPlugin,
        AutocompletePlugin,
        QuickJumpPlugin,
        FileDialogPlugin,
        CommandListPlugin,
        ViewportPlugin,
        StoryGraphPlugin,
        InspectorPlugin,
    ))
    .add_plugins((
        ScriptEditorPlugin,
        MultiWindowPlugin,
        ProjectSettingsPanelPlugin,
        AboutWindowPlugin,
        EditorI18nPlugin,
        EditorThemePlugin,
        ui::widgets::EditorWidgetsPlugin,
        ui::preferences::EditorPreferencesPlugin,
    ))
    .insert_resource(initial_layout)
    .insert_resource(ViewportPlaybackState {
        paused: initial_paused,
        focused: false,
        hovered: false,
    });

    app.add_systems(Startup, move || {
        bevy::log::info!("{startup_summary}");
    });
    app.add_systems(Startup, preload_editor_fonts);

    #[cfg(target_arch = "wasm32")]
    app.add_systems(
        PostUpdate,
        remap_generic_fonts_for_web
            .after(bevy::app::PropagateSet::<TextFont>::default())
            .before(bevy::ui::UiSystems::Content),
    );

    app
}

/// Keeps strong handles to all bundled editor UI fonts alive from startup so switching
/// panels or commands never triggers a 1-frame lazy font load flash.
#[derive(Resource)]
struct PreloadedEditorFonts(#[allow(dead_code)] Vec<Handle<Font>>);

fn preload_editor_fonts(mut commands: Commands, asset_server: Res<AssetServer>) {
    use bevy::feathers::constants::fonts;
    commands.insert_resource(PreloadedEditorFonts(vec![
        asset_server.load(fonts::REGULAR),
        asset_server.load(fonts::BOLD),
        asset_server.load(fonts::MONO),
        asset_server.load(icons::LUCIDE_FONT),
    ]));
}

/// On `wasm32`, `system_font_discovery` is unavailable, so generic system fonts (`SystemUi`,
/// `SansSerif`, `Monospace`, etc.) would fail to render. Remap any newly spawned or mutated
/// `TextFont` using a generic family to Bevy Feathers' bundled FiraSans/FiraMono handles,
/// while preserving any explicit `FontSource::Handle(_)` entries (including inside `List`).
#[cfg(target_arch = "wasm32")]
fn remap_generic_fonts_for_web(
    asset_server: Res<AssetServer>,
    mut regular: Local<Option<Handle<Font>>>,
    mut mono: Local<Option<Handle<Font>>>,
    mut q_fonts: Query<&mut TextFont, Changed<TextFont>>,
) {
    use bevy::{feathers::constants::fonts, text::FontSource};
    let mut load_mono = || {
        mono.get_or_insert_with(|| asset_server.load(fonts::MONO))
            .clone()
    };
    let mut load_regular = || {
        regular
            .get_or_insert_with(|| asset_server.load(fonts::REGULAR))
            .clone()
    };
    for mut tf in &mut q_fonts {
        match &tf.font {
            FontSource::Handle(_) => continue,
            FontSource::List(list) => {
                if let Some(first_handle) = list
                    .iter()
                    .find(|src| matches!(src, FontSource::Handle(_)))
                    .cloned()
                {
                    tf.font = first_handle;
                } else if list
                    .iter()
                    .any(|src| *src == FontSource::monospace() || *src == FontSource::ui_monospace())
                {
                    tf.font = FontSource::Handle(load_mono());
                } else {
                    tf.font = FontSource::Handle(load_regular());
                }
            }
            src if *src == FontSource::monospace() || *src == FontSource::ui_monospace() => {
                tf.font = FontSource::Handle(load_mono());
            }
            _ => {
                tf.font = FontSource::Handle(load_regular());
            }
        }
    }
}

pub fn run_editor_with_options(opts: EditorLaunchOptions) -> AppExit {
    build_editor_app_with_options(opts).run()
}
