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
    app.init_resource::<WebCjkFallbackFont>()
        .add_systems(Startup, start_web_cjk_font_fetch)
        .add_systems(Update, poll_web_cjk_font_fetch)
        .add_systems(
            PostUpdate,
            (remap_generic_fonts_for_web, attach_web_cjk_fallback_fonts)
                .chain()
                .after(bevy::app::PropagateSet::<TextFont>::default())
                .before(bevy::text::detect_text_needs_rerender)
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

/// Replaces `FontSource::Generic(_)` entries (top-level or nested inside `FontSource::List`)
/// with bundled Bevy Feathers handles for `wasm32` where `system_font_discovery` is unavailable,
/// while preserving explicit `Handle`, `Family`, and `Families` entries intact.
#[cfg_attr(not(any(target_arch = "wasm32", test)), allow(dead_code))]
fn remap_generic_font_source(
    source: &mut bevy::text::FontSource,
    load_regular: &mut impl FnMut() -> Handle<Font>,
    load_mono: &mut impl FnMut() -> Handle<Font>,
) -> bool {
    use bevy::text::{FontSource, GenericFontFamily};
    match source {
        FontSource::Generic(generic) => {
            let handle = match generic {
                GenericFontFamily::Monospace | GenericFontFamily::UiMonospace => load_mono(),
                _ => load_regular(),
            };
            *source = FontSource::Handle(handle);
            true
        }
        FontSource::List(list) => {
            let mut changed = false;
            for entry in list.iter_mut() {
                if remap_generic_font_source(entry, load_regular, load_mono) {
                    changed = true;
                }
            }
            changed
        }
        FontSource::Handle(_) | FontSource::Family(_) | FontSource::Families(_) => false,
    }
}

/// Appends `cjk_handle` as a fallback source on `text_font` (without duplicating it) and populates
/// an explicit `wght` variation matching `text_font.weight` when none is set so variable CJK fonts
/// (whose `fvar` default master may be Thin 100) render at crisp Regular/Bold weight while static
/// primary fonts safely ignore variation coordinates.
#[cfg_attr(not(any(target_arch = "wasm32", test)), allow(dead_code))]
fn append_cjk_fallback_handle(text_font: &mut TextFont, cjk_handle: &Handle<Font>) -> bool {
    use bevy::text::{FontSource, FontVariationTag, FontVariations};

    let already_present = text_font
        .font
        .flatten()
        .into_iter()
        .any(|src| matches!(src, FontSource::Handle(h) if h.id() == cjk_handle.id()));
    if already_present {
        return false;
    }

    let fallback = FontSource::Handle(cjk_handle.clone());
    match &mut text_font.font {
        FontSource::List(list) => list.push(fallback),
        other => {
            let primary = std::mem::take(other);
            *other = FontSource::List(vec![primary, fallback]);
        }
    }

    if text_font.font_variations == FontVariations::default() {
        let weight = text_font.weight.clamp().0 as f32;
        text_font.font_variations = FontVariations::builder()
            .set(FontVariationTag::WEIGHT, weight)
            .build();
    }
    true
}

/// On `wasm32`, `system_font_discovery` is unavailable, so generic system fonts (`SystemUi`,
/// `SansSerif`, `Monospace`, etc.) cannot resolve. Remap only `FontSource::Generic(_)` entries
/// to Bevy Feathers' bundled FiraSans/FiraMono handles while preserving explicit `Handle` and
/// `Family` entries (including game UI `.font(...)` and CJK fallback lists).
#[cfg(target_arch = "wasm32")]
fn remap_generic_fonts_for_web(
    asset_server: Res<AssetServer>,
    mut regular: Local<Option<Handle<Font>>>,
    mut mono: Local<Option<Handle<Font>>>,
    mut q_fonts: Query<&mut TextFont, Changed<TextFont>>,
) {
    use bevy::feathers::constants::fonts;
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
        let _ = remap_generic_font_source(&mut tf.font, &mut load_regular, &mut load_mono);
    }
}

#[cfg(target_arch = "wasm32")]
const WEB_CJK_FALLBACK_FONT_URL: &str = "./fonts/NotoSansSC-VariableFont_wght.ttf";

/// Holds the asynchronously fetched CJK fallback font handle on `wasm32` so both Editor UI
/// (`简体中文` locale, Chinese script/dialogue text) and embedded Game Viewport (`Hani` fallback)
/// render CJK glyphs crisply without bloating the `.wasm` binary.
#[cfg(target_arch = "wasm32")]
#[derive(Resource, Default)]
struct WebCjkFallbackFont {
    rx: Option<crossbeam_channel::Receiver<Result<Vec<u8>, String>>>,
    handle: Option<Handle<Font>>,
    just_loaded: bool,
}

#[cfg(target_arch = "wasm32")]
fn start_web_cjk_font_fetch(mut state: ResMut<WebCjkFallbackFont>) {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    if state.rx.is_some() || state.handle.is_some() {
        return;
    }
    let (tx, rx) = crossbeam_channel::bounded(1);
    state.rx = Some(rx);

    wasm_bindgen_futures::spawn_local(async move {
        let result: Result<Vec<u8>, String> = async {
            let window = web_sys::window().ok_or_else(|| "missing browser window".to_string())?;
            let resp_val = JsFuture::from(window.fetch_with_str(WEB_CJK_FALLBACK_FONT_URL))
                .await
                .map_err(|e| format!("fetch failed: {e:?}"))?;
            let resp: web_sys::Response = resp_val
                .dyn_into()
                .map_err(|_| "fetch result was not a Response".to_string())?;
            if !resp.ok() {
                return Err(format!("HTTP {}", resp.status()));
            }
            let buf_promise = resp
                .array_buffer()
                .map_err(|e| format!("array_buffer failed: {e:?}"))?;
            let buf_val = JsFuture::from(buf_promise)
                .await
                .map_err(|e| format!("array_buffer await failed: {e:?}"))?;
            let bytes = js_sys::Uint8Array::new(&buf_val).to_vec();
            if bytes.is_empty() {
                return Err("empty font response".to_string());
            }
            Ok(bytes)
        }
        .await;
        let _ = tx.send(result);
    });
}

#[cfg(target_arch = "wasm32")]
fn poll_web_cjk_font_fetch(
    mut state: ResMut<WebCjkFallbackFont>,
    mut fonts: ResMut<Assets<Font>>,
    mut redraw: MessageWriter<bevy::window::RequestRedraw>,
) {
    let Some(rx) = state.rx.as_ref() else {
        return;
    };
    match rx.try_recv() {
        Ok(Ok(bytes)) => {
            let len = bytes.len();
            let handle = fonts.add(Font::from_bytes(bytes));
            state.handle = Some(handle);
            state.rx = None;
            state.just_loaded = true;
            redraw.write(bevy::window::RequestRedraw);
            bevy::log::info!(
                "Loaded web CJK fallback font ({len} bytes) from {WEB_CJK_FALLBACK_FONT_URL}"
            );
        }
        Ok(Err(err)) => {
            state.rx = None;
            bevy::log::warn!(
                "Web CJK fallback font unavailable at {WEB_CJK_FALLBACK_FONT_URL}: {err}"
            );
        }
        Err(crossbeam_channel::TryRecvError::Empty) => {}
        Err(crossbeam_channel::TryRecvError::Disconnected) => {
            state.rx = None;
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[allow(clippy::type_complexity)]
fn attach_web_cjk_fallback_fonts(
    mut state: ResMut<WebCjkFallbackFont>,
    editor_camera: Option<Res<crate::layout::EditorCamera>>,
    q_target_cams: Query<&ComputedUiTargetCamera>,
    mut p_fonts: ParamSet<(
        Query<
            (Option<&ComputedUiTargetCamera>, Option<&ChildOf>, &mut TextFont),
            Without<crate::icons::LucideIconGlyph>,
        >,
        Query<
            (Option<&ComputedUiTargetCamera>, Option<&ChildOf>, &mut TextFont),
            (
                Or<(Changed<TextFont>, Changed<ComputedUiTargetCamera>, Added<TextSpan>)>,
                Without<crate::icons::LucideIconGlyph>,
            ),
        >,
    )>,
    mut redraw: MessageWriter<bevy::window::RequestRedraw>,
) {
    let Some(cjk_handle) = state.handle.clone() else {
        return;
    };
    let Some(camera) = editor_camera else {
        return;
    };
    let targets_editor = |target_cam: Option<&ComputedUiTargetCamera>, parent: Option<&ChildOf>| {
        if let Some(cam) = target_cam {
            return cam.get() == Some(camera.0);
        }
        parent
            .and_then(|p| q_target_cams.get(p.parent()).ok())
            .is_some_and(|cam| cam.get() == Some(camera.0))
    };
    let mut updated = false;
    if state.just_loaded {
        state.just_loaded = false;
        for (target_cam, parent, mut text_font) in &mut p_fonts.p0() {
            if !targets_editor(target_cam, parent) {
                continue;
            }
            if append_cjk_fallback_handle(&mut text_font, &cjk_handle) {
                updated = true;
            }
        }
    } else {
        for (target_cam, parent, mut text_font) in &mut p_fonts.p1() {
            if !targets_editor(target_cam, parent) {
                continue;
            }
            if append_cjk_fallback_handle(&mut text_font, &cjk_handle) {
                updated = true;
            }
        }
    }
    if updated {
        redraw.write(bevy::window::RequestRedraw);
    }
}

pub fn run_editor_with_options(opts: EditorLaunchOptions) -> AppExit {
    build_editor_app_with_options(opts).run()
}

#[cfg(test)]
mod web_font_tests {
    use super::*;
    use bevy::asset::AssetId;
    use bevy::text::{FontSource, FontVariationTag, FontVariations, FontWeight};

    #[test]
    fn remap_generic_font_source_only_replaces_generics_and_preserves_handles_and_families() {
        let mut fonts = Assets::<Font>::default();
        let regular = fonts.add(Font::from_bytes(b"regular".to_vec()));
        let mono = fonts.add(Font::from_bytes(b"mono".to_vec()));
        let custom = fonts.add(Font::from_bytes(b"custom".to_vec()));

        let mut load_reg = || regular.clone();
        let mut load_mono = || mono.clone();

        // Top-level Generic fonts remap to bundled regular / mono handles.
        let mut sys = FontSource::system_ui();
        assert!(remap_generic_font_source(&mut sys, &mut load_reg, &mut load_mono));
        assert_eq!(sys, FontSource::Handle(regular.clone()));

        let mut mono_generic = FontSource::ui_monospace();
        assert!(remap_generic_font_source(&mut mono_generic, &mut load_reg, &mut load_mono));
        assert_eq!(mono_generic, FontSource::Handle(mono.clone()));

        // Explicit Handle, Family, and Families stay untouched.
        let mut handle_src = FontSource::Handle(custom.clone());
        assert!(!remap_generic_font_source(&mut handle_src, &mut load_reg, &mut load_mono));
        assert_eq!(handle_src, FontSource::Handle(custom.clone()));

        let mut family_src = FontSource::family("Source Han Sans SC");
        assert!(!remap_generic_font_source(&mut family_src, &mut load_reg, &mut load_mono));
        assert_eq!(family_src, FontSource::family("Source Han Sans SC"));

        // Game UI `List([Family, Handle])` is preserved intact (no stripping of custom family).
        let mut game_list = FontSource::List(vec![
            FontSource::family("MyGameFont"),
            FontSource::Handle(Handle::default()),
        ]);
        assert!(!remap_generic_font_source(&mut game_list, &mut load_reg, &mut load_mono));
        assert_eq!(
            game_list,
            FontSource::List(vec![
                FontSource::family("MyGameFont"),
                FontSource::Handle(Handle::default()),
            ])
        );

        // Mixed list replaces ONLY generic entries in place.
        let mut mixed = FontSource::List(vec![
            FontSource::Handle(custom.clone()),
            FontSource::system_ui(),
        ]);
        assert!(remap_generic_font_source(&mut mixed, &mut load_reg, &mut load_mono));
        assert_eq!(
            mixed,
            FontSource::List(vec![
                FontSource::Handle(custom),
                FontSource::Handle(regular),
            ])
        );
    }

    #[test]
    fn append_cjk_fallback_handle_appends_once_and_sets_variable_weight() {
        let mut fonts = Assets::<Font>::default();
        let primary = fonts.add(Font::from_bytes(b"latin".to_vec()));
        let cjk = fonts.add(Font::from_bytes(b"cjk".to_vec()));

        let mut tf = TextFont {
            font: FontSource::Handle(primary.clone()),
            weight: FontWeight::BOLD,
            ..default()
        };

        assert!(append_cjk_fallback_handle(&mut tf, &cjk));
        assert_eq!(
            tf.font,
            FontSource::List(vec![
                FontSource::Handle(primary.clone()),
                FontSource::Handle(cjk.clone()),
            ])
        );
        assert_eq!(
            tf.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 700.0)
                .build()
        );

        // Idempotent on second call.
        assert!(!append_cjk_fallback_handle(&mut tf, &cjk));
    }

    #[test]
    fn petals_plugin_does_not_wipe_bevy_default_font_for_in_process_runtime() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::text::TextPlugin,
            hiraku_petals::PetalsPlugin,
        ));
        assert!(
            app.world()
                .resource::<Assets<Font>>()
                .get(AssetId::default())
                .is_some(),
            "Bevy TextPlugin default font must remain in Assets<Font> after adding PetalsPlugin"
        );
    }
}
