#![warn(unreachable_pub)]
#![cfg_attr(not(test), warn(clippy::expect_used))]

mod assets;
mod audio;
pub mod authoring;
mod character;
mod data;
pub mod dependencies;
mod effect;
pub use effect::catalog::{CustomEffectState, EffectCatalog, LayerShaderSettings};
pub use effect::std140::MAX_CUSTOM_UNIFORM_BYTES;
pub use effect::composition::{CompositionBlend, CompositionCrossfadeMaterial};
pub use effect::post_process::{EffectParameters, PostProcessSettings};
pub use effect::program::{EffectInstance, EffectShader, EffectUniform, LayerEffectShaders};
pub use render::world_sprite::PictureBlendMode;
mod fonts;
mod glossary;
pub mod input;
mod localization;
pub use localization::system_locale;
pub mod memory;
mod movie;
mod proto;
mod redraw;
pub use redraw::RuntimeRedrawDeadline;
pub mod render;
pub mod runtime_control;
pub use runtime_control::{HirakuExit, SeekOutcome};

#[cfg(all(test, not(target_arch = "wasm32"), not(target_os = "android")))]
mod runtime_benchmarks;
mod scene;
pub mod display;
pub use scene::DialogueHistoryState;
pub use scene::clock::SceneClock;
pub use scene::playback::FastForward;
pub mod script;
pub mod stage;
pub mod stage_inspect;
pub use stage_inspect::{
    HostPauseState, StageCamera3dSnapshot, StageEditCommand, StageEditOverlayFlags,
    StageInspectElement, StageInspectSnapshot, StageInspectTarget, StagePickResult,
    StageProvenance,
};
mod state;
mod storage;
pub use storage::{AutoVoice, PreferenceChange, ReadingPreferences, StorageError, UserSettings};
#[cfg(target_arch = "wasm32")]
pub mod storage_worker;
mod texture;
pub mod toon;
mod ui;
mod vfs;

pub use audio::{EngineAudioLoader, EngineAudioSource};
pub use script::bytecode_bundle::{
    BYTECODE_BUNDLE_PATH, compile_project_bytecode_bundle,
    compile_project_bytecode_bundle_with_modules,
};
pub use script::custom_modules::{
    CustomNativeModule, CustomNativeModuleError, CustomNativeModules, CustomStoryCallContext,
    CustomStoryFunction, CustomStoryHandler, CustomUiCallContext, CustomUiFunction,
    CustomUiHandler, FunctionSignature, HirakuNativeModulesAppExt, NativeAuthoringMeta,
    NativeEffect, NativeError, NativeParamAuthoringMeta, NativeReplayPolicy, ScriptType, Value,
};
pub use script::{ui::{UiContext, UiIntent, UiPayload}};
pub use state::{ClipState, InputMode, MovieSnapshot, PictureState, StoredValue, StoryRuntimeSnapshot};
pub use ui::{UiModels, UiSafeAreaInsets};

/// Type-check a standalone story source against the engine capability schema.
/// This does not launch Bevy, access assets, or execute script/native functions.
pub fn validate_story_source(path: &str, source: &str) -> Result<(), String> {
    crate::script::story::compile_story_bytecode(path, source).map(|_| ())
}

/// Type-check a standalone story source against built-ins plus host-registered
/// [`CustomNativeModules`].
pub fn validate_story_source_with_modules(
    path: &str,
    source: &str,
    modules: &CustomNativeModules,
) -> Result<(), String> {
    crate::script::story::compile_story_bytecode_with_modules(path, source, modules).map(|_| ())
}

/// Compile and link the project's story modules without starting the game.
pub fn validate_story_project(
    root: &std::path::Path,
    settings: &str,
    entry: &str,
) -> Result<(), String> {
    let vfs = vfs::HdpVfs::new_with_config(root, settings, entry);
    crate::script::project::validate_full_story_project(&vfs, entry)
}

/// Compile and link the project's story modules with host-registered [`CustomNativeModules`].
pub fn validate_story_project_with_modules(
    root: &std::path::Path,
    settings: &str,
    entry: &str,
    modules: &CustomNativeModules,
) -> Result<(), String> {
    let vfs = vfs::HdpVfs::new_with_config(root, settings, entry)
        .with_custom_modules(modules.clone());
    crate::script::project::validate_full_story_project(&vfs, entry)
}

pub use vfs::VfsOverlay;
pub use vfs::settings::{BlendSpace, RenderingSettings, TonemappingMode};

/// Validate the entry the desktop runtime would actually start. The fallback
/// is consulted only when the project settings do not select a startup script.
pub fn validate_configured_story_project(
    root: &std::path::Path,
    settings: &str,
    fallback: &str,
) -> Result<(), String> {
    let vfs = vfs::HdpVfs::new_with_config(root, settings, fallback);
    let entry = vfs.load_startup_script_path().map_err(|error| error.to_string())?;
    crate::script::project::validate_full_story_project(&vfs, &entry)
}

/// Validate the configured story project with host-registered [`CustomNativeModules`].
pub fn validate_configured_story_project_with_modules(
    root: &std::path::Path,
    settings: &str,
    fallback: &str,
    modules: &CustomNativeModules,
) -> Result<(), String> {
    let vfs = vfs::HdpVfs::new_with_config(root, settings, fallback)
        .with_custom_modules(modules.clone());
    let entry = vfs.load_startup_script_path().map_err(|error| error.to_string())?;
    crate::script::project::validate_full_story_project(&vfs, &entry)
}

/// Validate a story project with an in-memory [`VfsOverlay`] applied on top of `root`
/// (optionally checking an explicit `entry_override` script instead of the configured startup).
pub fn validate_configured_story_project_with_overlay(
    root: &std::path::Path,
    settings: &str,
    fallback: &str,
    overlay: VfsOverlay,
    entry_override: Option<&str>,
) -> Result<(), String> {
    let vfs = vfs::HdpVfs::new_with_config(root, settings, fallback).with_overlay(overlay);
    let entry = match entry_override {
        Some(target) => vfs.resolve_path(Some(""), target),
        None => vfs
            .load_startup_script_path()
            .map_err(|error| error.to_string())?,
    };
    crate::script::project::validate_full_story_project(&vfs, &entry)
}

/// A translatable text literal, typed exactly as the story or UI runtime types it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectText {
    /// Project-relative script path.
    pub path: String,
    /// Byte offset of the literal's opening quote.
    pub start: usize,
    pub id: Option<String>,
    /// Decoded template text in the original language.
    pub source: String,
    /// `#env` paths the text may reference, e.g. `player.name`.
    pub env_paths: Vec<String>,
}

/// The project's declared languages and every translatable text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectLocalization {
    /// The scripts' own language; `None` when `settings.hson` declares no `localization`.
    pub original: Option<String>,
    /// Catalog columns: every declared language except the original.
    pub translations: Vec<String>,
    /// Distinct translatable texts (deduplicated by `id`), ordered by first occurrence `(path, start)`.
    pub texts: Vec<ProjectText>,
}

/// Lists translatable texts of all story and UI scripts without starting the game.
///
/// Texts are deduplicated by `id` across all story and UI modules. Returns an error
/// if the same `id` maps to different clean source texts across modules or across the
/// Story/UI boundary.
pub fn project_localization(
    root: &std::path::Path,
    settings: &str,
    fallback: &str,
) -> Result<ProjectLocalization, String> {
    let vfs = vfs::HdpVfs::new_with_config(root, settings, fallback);
    let declared = vfs.localization_settings().map_err(|error| error.to_string())?;
    let entry = vfs.load_startup_script_path().map_err(|error| error.to_string())?;
    let sources = crate::script::project::project_sources(&vfs, &entry)?;
    // Collect Story and UI modules in separate collectors so stubbed modules in one
    // pass never overwrite the real texts collected in the other pass.
    let mut story_collector = hiraku_script::TranslatableTextCollector::default();
    crate::script::project::compile_library_project_with_pass(
        sources.clone(),
        Some(&mut story_collector),
    )
    .map_err(crate::script::ui::project_error_text)?;
    let mut ui_collector = hiraku_script::TranslatableTextCollector::default();
    crate::script::ui::collect_ui_texts(sources, &mut ui_collector)?;

    let mut occurrences = std::collections::BTreeMap::new();
    for (path, literals) in story_collector
        .modules
        .into_iter()
        .chain(ui_collector.modules)
    {
        // Embedded engine libraries are not project text.
        if path.contains("://") {
            continue;
        }
        for text in literals {
            occurrences
                .entry((path.clone(), text.span.start))
                .or_insert_with(|| ProjectText {
                    path: path.clone(),
                    start: text.span.start,
                    id: text.id,
                    source: text.source,
                    env_paths: text.env_paths,
                });
        }
    }

    let mut texts: Vec<ProjectText> = Vec::new();
    let mut by_id: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut conflicts = Vec::new();
    for text in occurrences.into_values() {
        if let Some(id) = text.id.clone() {
            if let Some(&existing_idx) = by_id.get(&id) {
                let existing = &mut texts[existing_idx];
                if existing.source != text.source {
                    conflicts.push(format!(
                        "text id `{id}` marks different text in `{}` ({:?}) and `{}` ({:?})",
                        existing.path, existing.source, text.path, text.source
                    ));
                } else {
                    for env_path in text.env_paths {
                        if !existing.env_paths.contains(&env_path) {
                            existing.env_paths.push(env_path);
                        }
                    }
                }
            } else {
                by_id.insert(id, texts.len());
                texts.push(text);
            }
        } else {
            texts.push(text);
        }
    }
    if !conflicts.is_empty() {
        return Err(conflicts.join("\n"));
    }

    Ok(ProjectLocalization {
        translations: declared
            .iter()
            .flat_map(|settings| {
                settings
                    .languages
                    .iter()
                    .filter(|language| language.id != settings.original)
                    .map(|language| language.id.clone())
            })
            .collect(),
        original: declared.map(|settings| settings.original),
        texts,
    })
}

/// Parse project audio descriptors using the runtime catalog loader, without
/// starting playback. Audio file decoding is a separate validation step.
pub fn validate_audio_catalog(root: &std::path::Path, settings: &str) -> Result<(), String> {
    let vfs = vfs::HdpVfs::new_with_config(root, settings, "startup.hks");
    audio::load_audio_catalog(&vfs)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Resolve character parts and expressions against the texture catalog without
/// spawning entities or uploading textures.
pub fn validate_character_catalog(root: &std::path::Path, settings: &str) -> Result<(), String> {
    let vfs = vfs::HdpVfs::new_with_config(root, settings, "startup.hks");
    character::load_character_catalog(&vfs)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Type-check a UI source with the standard widget module, without rendering.
pub fn validate_ui_source(path: &str, source: &str) -> Result<(), String> {
    crate::script::ui::validate_ui_source(path, source)
}

/// Type-check a UI source with built-in widgets plus host-registered [`CustomNativeModules`].
pub fn validate_ui_source_with_modules(
    path: &str,
    source: &str,
    modules: &CustomNativeModules,
) -> Result<(), String> {
    crate::script::ui::validate_ui_source_with_modules(path, source, modules)
}

/// Build a declarative UI document against loose project descriptors, without
/// rendering or dispatching its effects. Also checks textures and callbacks.
/// Standard UI models are supplied as empty data; project-specific globals
/// must be checked through the context-taking variant.
pub fn validate_ui_document(
    root: &std::path::Path,
    settings: &str,
    path: &str,
) -> Result<(), String> {
    validate_ui_documents(root, settings, [(path, StoredValue::Map(Default::default()))])
}

/// Same as [`validate_ui_document`], including host-registered [`CustomNativeModules`].
pub fn validate_ui_document_with_modules(
    root: &std::path::Path,
    settings: &str,
    path: &str,
    modules: &CustomNativeModules,
) -> Result<(), String> {
    use state::StoredValue as V;
    use std::collections::BTreeMap;
    let vfs = vfs::HdpVfs::new_with_config(root, settings, "startup.hks")
        .with_custom_modules(modules.clone());
    let localization = localization::Localization::load(&vfs, None, None).unwrap_or_default();
    let context = UiContext::new(BTreeMap::from([
        ("dialogue".into(), scene::initial_dialogue_model(None)),
        ("history".into(), scene::initial_history_model(None)),
        (
            "choice".into(),
            V::Map(BTreeMap::from([
                ("prompt".into(), V::String(String::new())),
                ("options".into(), V::Array(vec![V::String("Option".into())])),
                ("enabled".into(), V::Array(vec![V::Bool(true)])),
            ])),
        ),
    ]))
    .with_localization_state(localization)
    .with_custom_modules(modules.clone());
    let textures = texture::load_texture_catalog(&vfs).map_err(|error| error.to_string())?;
    let terms = glossary::load_term_catalog(&vfs).map_err(|error| error.to_string())?;
    check_ui_entry(
        &vfs,
        path,
        context,
        &textures,
        &terms,
        &StoredValue::Map(Default::default()),
    )
}

/// Construct multiple typed UI entries using a single VFS, texture and term catalog.
pub fn validate_ui_documents<'a>(
    root: &std::path::Path,
    settings: &str,
    documents: impl IntoIterator<Item = (&'a str, StoredValue)>,
) -> Result<(), String> {
    use state::StoredValue as V;
    use std::collections::BTreeMap;
    let vfs = vfs::HdpVfs::new_with_config(root, settings, "startup.hks");
    let localization = localization::Localization::load(&vfs, None, None).unwrap_or_default();
    let context = UiContext::new(BTreeMap::from([
        ("dialogue".into(), scene::initial_dialogue_model(None)),
        (
            "history".into(),
            scene::initial_history_model(None),
        ),
        (
            "choice".into(),
            V::Map(BTreeMap::from([
                ("prompt".into(), V::String(String::new())),
                ("options".into(), V::Array(vec![V::String("Option".into())])),
                ("enabled".into(), V::Array(vec![V::Bool(true)])),
            ])),
        ),
    ]))
    .with_localization_state(localization);
    let textures = texture::load_texture_catalog(&vfs).map_err(|error| error.to_string())?;
    let terms = glossary::load_term_catalog(&vfs).map_err(|error| error.to_string())?;
    let mut errors = Vec::new();
    for (path, arguments) in documents {
        if let Err(error) = check_ui_entry(&vfs, path, context.clone(), &textures, &terms, &arguments) {
            errors.push(format!("{path}: {error}"));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

/// Offline UI validation with explicitly supplied model data.
pub fn validate_ui_document_with_context(
    root: &std::path::Path,
    settings: &str,
    path: &str,
    context: UiContext,
) -> Result<(), String> {
    validate_ui_document_with_arguments(
        root, settings, path, context, &state::StoredValue::Map(Default::default()),
    )
}

/// Offline construction of a typed UI entry from one named input record, without mounting a scene/window.
pub fn validate_ui_document_with_arguments(
    root: &std::path::Path,
    settings: &str,
    path: &str,
    context: UiContext,
    arguments: &state::StoredValue,
) -> Result<(), String> {
    let vfs = vfs::HdpVfs::new_with_config(root, settings, "startup.hks");
    let textures = texture::load_texture_catalog(&vfs).map_err(|error| error.to_string())?;
    let terms = glossary::load_term_catalog(&vfs).map_err(|error| error.to_string())?;
    check_ui_entry(&vfs, path, context, &textures, &terms, arguments)
}

fn check_ui_entry(
    vfs: &vfs::HdpVfs,
    path: &str,
    context: UiContext,
    textures: &texture::TextureCatalog,
    terms: &glossary::TermCatalog,
    arguments: &StoredValue,
) -> Result<(), String> {
    let arguments = [crate::script::ui::UiPayload::from_stored(arguments)?];
    let screen = crate::script::ui::evaluate_ui_project_with_args(
        vfs, path, context, textures, terms, &arguments,
    )
    .map_err(|error| error.to_string())?;
    scene::ui_tracks::validate_document(vfs, &screen.root)
}

use std::sync::Arc;

use assets::{
    BytesAsset, BytesAssetLoader, HdpArchive, HdpArchiveLoader, HdpVolumeLoads,
    stream_requested_hdp_volumes,
};
use bevy::{
    app::PluginGroupBuilder,
    asset::{AssetApp, io::AssetSourceId},
    audio::AddAudioSource,
    camera::ClearColorConfig,
    pbr::MaterialPlugin,
    prelude::*,
};
use effect::transition::RuleTransitionMaterial;
use effect::{custom::CustomScreenEffectMaterial, post_process::PostProcessPlugin};
use render::camera::{animate_camera_shake, animate_camera_transition, assign_render_layers};
use render::character_part::{AlphaMaskMaterial, MultiplyMaterial};
use scene::{
    advance_dialogue_on_input, animate_audio_fades, animate_character_motion_effects,
    animate_custom_effects, animate_dialogue_text_reveal, animate_rule_transitions,
    animate_screen_ui, animate_visual_tweens, apply_animation_cancellations,
    apply_live_audio_settings, cleanup_stale_screen_ui, complete_movie_waits, drive_story_runtime,
    handle_choice_action_input, handle_choice_buttons, handle_runtime_menu_buttons,
    handle_screen_buttons, handle_screen_image_buttons, handle_screen_scroll,
    handle_screen_toggles, step_scroll_motion, poll_pending_character_shows, poll_voice_playback, prepare_bgm_preludes,
    process_script_commands, process_ui_effects, reconcile_restored_bgm,
    reconcile_restored_characters, poll_story_completions, setup_stage, sync_scene_snapshot,
    tick_animation_waits, tick_pending_waits, update_builtin_ui_models,
    update_runtime_menu_button_visuals, update_ui_reactive_bindings, update_ui_text_bindings,
};
use script::{story::{ScriptResponseMessage, ScriptRuntimeState, StoryRuntime}};
use state::SceneSharedState;
use vfs::{HDP_SOURCE_ID, HdpArchiveStore, VfsResource, hdp_asset_source_builder};

pub use vfs::settings::HdpMetadata;
pub use vfs::{read_hdp_icon, read_hdp_metadata};
#[cfg(target_os = "android")]
pub use vfs::{AndroidPickedPackage, open_android_hdp_picker, set_android_picker_handler};

#[derive(Clone, Debug, Resource)]
pub struct RuntimeLaunchConfig {
    /// Where runtime content is loaded from. Packaged games normally use HDP,
    /// while examples and development tools can read an ordinary directory.
    pub asset_mode: RuntimeAssetMode,
    /// When `true` in `RuntimeAssetMode::Hdp`, the engine waits until the host
    /// calls [`publish_hdp_archive`] instead of immediately loading `main.hdp`.
    pub defer_hdp_load: bool,
    pub asset_root: String,
    pub settings_path: String,
    pub default_startup_script: String,
    pub window_title: String,
    /// Stable project ID for browser storage, independent of window title.
    pub storage_namespace: String,
    /// Optional host override for the persistent storage root directory on native
    /// platforms (`<storage_root>/saves` and `<storage_root>/config`).
    /// When `None`, defaults to the process workspace directory.
    pub storage_root: Option<std::path::PathBuf>,
    /// Optional initial in-memory file overlay layered on top of `asset_root`.
    /// Used by web/in-memory hosts (such as the Web Editor) to serve project
    /// scripts and assets directly from memory without a host filesystem.
    pub initial_overlay: Option<vfs::VfsOverlay>,
    /// Fallback logical resolution. Project `settings.hson`'s `canvasSize`
    /// takes precedence before the canvas and its cameras are created.
    pub canvas_size: UVec2,
    pub camera_order: isize,
    pub camera_clear_color: ClearColorConfig,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RuntimeAssetMode {
    #[default]
    Hdp,
    Directory,
}

/// Fixed-resolution logical canvas and physical offscreen render target produced by
/// Hiraku's scene and UI camera.
///
/// Host games present `image` in their own window camera, which keeps the engine independent
/// from window sizing and platform-specific letterboxing.
///
/// - `size` ([`Self::logical_size`]) is the authored design resolution in logical canvas units
///   (e.g. `1280×720`, or extended `1280×960` when 4:3 mode is active). It drives camera
///   orthographic `viewport_height`, UI layout coordinates (`px`/`vw`/`vh`), story host
///   `canvasSize`, and logical pointer coordinates.
/// - `render_size` ([`Self::render_size`]) is the physical pixel extent of `image`, computed
///   from `logical_size` × `render_scale` and clamped to GPU texture dimension limits.
/// - `render_scale` ([`Self::render_scale`]) is the effective physical-to-logical scale factor
///   bound to Bevy's [`bevy::camera::ImageRenderTarget::scale_factor`].
#[derive(Clone, Debug, Resource)]
pub struct HirakuCanvas {
    pub image: Handle<Image>,
    /// Authored logical design canvas size (logical design units).
    pub size: UVec2,
    /// Physical offscreen render target dimensions in pixels.
    pub render_size: UVec2,
    /// Effective physical-to-logical render scale factor.
    pub render_scale: f32,
}

impl HirakuCanvas {
    /// Minimum supported internal render scale factor.
    pub const MIN_RENDER_SCALE: f32 = 0.25;
    /// Maximum supported internal render scale factor.
    pub const MAX_RENDER_SCALE: f32 = 4.0;
    /// Conservative upper bound on offscreen render target dimensions (pixels per axis).
    pub const MAX_RENDER_DIMENSION: u32 = 8192;

    /// Computes physical `(render_size, effective_scale)` for a logical design size and
    /// requested render scale, clamping invalid or excessive values safely.
    pub fn resolve_render_resolution(logical_size: UVec2, requested_scale: f32) -> (UVec2, f32) {
        Self::resolve_render_resolution_with_limit(
            logical_size,
            requested_scale,
            Self::MAX_RENDER_DIMENSION,
        )
    }

    /// Same as [`Self::resolve_render_resolution`], using an explicit per-axis GPU pixel limit.
    ///
    /// Anchors integer rounding on the shorter axis (which has the largest relative quantization
    /// step) and resolves `(render_size, effective_scale)` as a single consistent candidate so
    /// `render_size / effective_scale` stays tightly aligned with `logical_size` on both axes
    /// without aspect warp (e.g. `8192×3 @ 0.5×` resolves to `5461×2 @ 2/3×`, and GPU-limited
    /// `32768×7` with `max_dimension = 8192` resolves to `4681×1 @ 1/7×` rather than clamping
    /// `effective_scale` independently to `0.25×` and warping picking height from `7` to `4`).
    pub fn resolve_render_resolution_with_limit(
        logical_size: UVec2,
        requested_scale: f32,
        max_dimension: u32,
    ) -> (UVec2, f32) {
        let logical = logical_size.max(UVec2::ONE);
        let limit = max_dimension.clamp(1, Self::MAX_RENDER_DIMENSION);
        let clamped_scale = if requested_scale.is_finite() && requested_scale > 0.0 {
            requested_scale.clamp(Self::MIN_RENDER_SCALE, Self::MAX_RENDER_SCALE)
        } else {
            1.0
        };
        let short_logical = logical.min_element() as f32;
        let long_logical = logical.max_element() as f32;
        let max_scale_for_gpu = (limit as f32) / long_logical;
        let target_scale = clamped_scale.min(max_scale_for_gpu);
        let raw_short = short_logical * target_scale;

        let candidate = |short_px_f: f32| -> Option<(u32, u32, f32)> {
            let short_px = short_px_f.clamp(1.0, limit as f32);
            let scale = short_px / short_logical;
            if !scale.is_finite() || scale <= 0.0 || scale > Self::MAX_RENDER_SCALE {
                return None;
            }
            let long_px = (long_logical * scale).round();
            if long_px < 1.0 || long_px > limit as f32 {
                return None;
            }
            Some((short_px as u32, long_px as u32, scale))
        };

        // Tier 1: consistent candidate honoring `[MIN_RENDER_SCALE, MAX_RENDER_SCALE]` and GPU limit.
        let preferred = [raw_short.round(), raw_short.ceil(), raw_short.floor()]
            .into_iter()
            .filter_map(candidate)
            .find(|&(_, _, scale)| scale >= Self::MIN_RENDER_SCALE);

        // Tier 2: when GPU `max_dimension` forces a scale below `MIN_RENDER_SCALE`, still pick a
        // consistent `(short_px, long_px, scale)` tuple instead of snapping `scale` independently.
        let gpu_fallback = preferred.or_else(|| {
            [
                raw_short.round(),
                raw_short.floor(),
                (raw_short.floor() - 1.0).max(1.0),
                raw_short.ceil(),
            ]
            .into_iter()
            .find_map(candidate)
        });

        // Tier 3: extreme aspect ratios (`long_logical / short_logical > limit`) where even a
        // 1px short axis exceeds `limit` on the long axis; clamp to `(1, limit)` and anchor
        // `effective_scale` to the long axis.
        let (short_px, long_px, effective_scale) =
            gpu_fallback.unwrap_or((1, limit, max_scale_for_gpu));

        let render_size = if logical.x <= logical.y {
            UVec2::new(short_px, long_px)
        } else {
            UVec2::new(long_px, short_px)
        };
        (render_size, effective_scale)
    }

    /// Constructs a `HirakuCanvas` at `1.0x` render scale (`render_size == logical_size`).
    pub fn new(image: Handle<Image>, logical_size: UVec2) -> Self {
        let logical = logical_size.max(UVec2::ONE);
        Self {
            image,
            size: logical,
            render_size: logical,
            render_scale: 1.0,
        }
    }

    /// Constructs a `HirakuCanvas` with the requested render scale (clamped to valid limits).
    pub fn with_render_scale(
        image: Handle<Image>,
        logical_size: UVec2,
        requested_scale: f32,
    ) -> Self {
        let logical = logical_size.max(UVec2::ONE);
        let (render_size, render_scale) =
            Self::resolve_render_resolution(logical, requested_scale);
        Self {
            image,
            size: logical,
            render_size,
            render_scale,
        }
    }

    /// Authored logical design size (in logical canvas units).
    #[inline]
    pub fn logical_size(&self) -> UVec2 {
        self.size
    }

    /// Physical offscreen render target extent (in GPU texture pixels).
    #[inline]
    pub fn render_size(&self) -> UVec2 {
        self.render_size
    }

    /// Effective physical-to-logical render scale factor.
    #[inline]
    pub fn render_scale(&self) -> f32 {
        self.render_scale
    }

    /// Builds the Bevy [`bevy::camera::ImageRenderTarget`] matching this canvas's image and scale.
    #[inline]
    pub fn image_render_target(&self) -> bevy::camera::ImageRenderTarget {
        bevy::camera::ImageRenderTarget {
            handle: self.image.clone(),
            scale_factor: self.render_scale,
        }
    }

    /// Builds a Bevy [`bevy::render::view::screenshot::Screenshot`] targeting this canvas's exact
    /// [`bevy::camera::ImageRenderTarget`] (including `scale_factor`) so screenshots match the
    /// active camera's normalized render-target key at any render scale.
    #[inline]
    pub fn screenshot(&self) -> bevy::render::view::screenshot::Screenshot {
        bevy::render::view::screenshot::Screenshot(bevy::camera::RenderTarget::Image(
            self.image_render_target(),
        ))
    }

    /// Logical viewport size as seen by Bevy's UI picking backend (`render_size / render_scale`).
    ///
    /// Equal to `logical_size()` whenever `logical_size * render_scale` is integer, and keeps
    /// `uv * picking_logical_size() * render_scale <= render_size` for fractional scales so
    /// boundary samples are never clipped by `Camera::physical_viewport_rect()`.
    #[inline]
    pub(crate) fn picking_logical_size(&self) -> Vec2 {
        let scale = if self.render_scale.is_finite() && self.render_scale > 0.0 {
            self.render_scale
        } else {
            1.0
        };
        self.render_size.max(UVec2::ONE).as_vec2() / scale
    }
}

#[derive(Clone, Debug, Resource)]
pub(crate) struct HirakuInputTarget(pub Handle<Image>);

impl Default for RuntimeLaunchConfig {
    fn default() -> Self {
        Self {
            asset_mode: RuntimeAssetMode::Hdp,
            defer_hdp_load: false,
            asset_root: vfs::DEFAULT_ASSET_ROOT.to_string(),
            settings_path: vfs::DEFAULT_SETTINGS_PATH.to_string(),
            default_startup_script: vfs::DEFAULT_STARTUP_SCRIPT.to_string(),
            window_title: "hiraku".to_string(),
            storage_namespace: "hiraku".to_string(),
            storage_root: None,
            initial_overlay: None,
            canvas_size: UVec2::new(1920, 1080),
            camera_order: -1,
            camera_clear_color: ClearColorConfig::Default,
        }
    }
}

impl RuntimeLaunchConfig {
    /// Overrides the native persistent storage directory (`saves/` and `config/`).
    pub fn with_storage_root(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.storage_root = Some(root.into());
        self
    }

    /// Layers an initial in-memory [`vfs::VfsOverlay`] onto both VFS and Bevy's asset reader.
    pub fn with_initial_overlay(mut self, overlay: vfs::VfsOverlay) -> Self {
        self.initial_overlay = Some(overlay);
        self
    }

    /// Creates a development configuration that reads loose files directly
    /// from `asset_root` instead of waiting for or loading an HDP archive.
    pub fn directory(asset_root: impl Into<String>) -> Self {
        Self {
            asset_mode: RuntimeAssetMode::Directory,
            asset_root: asset_root.into(),
            settings_path: "settings.hson".to_string(),
            default_startup_script: "startup.hks".to_string(),
            ..Self::default()
        }
    }
}

pub struct HirakuPluginGroup;

impl PluginGroup for HirakuPluginGroup {
    fn build(self) -> PluginGroupBuilder {
        PluginGroupBuilder::start::<Self>().add(HirakuPlugin)
    }
}

pub struct HirakuAssetSourcePlugin;

impl Plugin for HirakuAssetSourcePlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<RuntimeLaunchConfig>().clone();
        let archive_store = app.world().resource::<HdpArchiveStore>().clone();
        app.register_asset_source(
            AssetSourceId::Name(HDP_SOURCE_ID.into()),
            hdp_asset_source_builder(config.asset_root, archive_store),
        );
    }
}

pub struct HirakuPlugin;

impl HirakuPlugin {
    /// Builds a [`HirakuConfiguredPlugin`] that installs `modules` alongside [`HirakuPlugin`].
    pub fn with_native_modules(modules: CustomNativeModules) -> HirakuConfiguredPlugin {
        HirakuConfiguredPlugin { modules }
    }
}

/// Configured variant of [`HirakuPlugin`] carrying host-registered [`CustomNativeModules`].
pub struct HirakuConfiguredPlugin {
    modules: CustomNativeModules,
}

impl Plugin for HirakuConfiguredPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.modules.clone());
        HirakuPlugin.build(app);
    }
}

#[derive(Resource)]
#[expect(
    dead_code,
    reason = "keeps the archive loaded for the HDP asset source"
)]
struct HdpArchiveHandle(Handle<HdpArchive>);

/// Host synchronization points. Input through Reconcile run in Update;
/// layout-dependent Reconcile, Snapshot and Capture run in PostUpdate.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimePhase {
    Input,
    Completions,
    StoryStep,
    Dispatch,
    Animate,
    Reconcile,
    Snapshot,
    Capture,
}

fn configure_runtime_phases(app: &mut App) {
    use RuntimePhase::*;
    app.configure_sets(Update, (Input, Completions, StoryStep, Dispatch, Animate, Reconcile).chain())
        .configure_sets(PostUpdate, (Reconcile, Snapshot, Capture).chain())
        .configure_sets(Update, hiraku_video::VideoPlaybackSystems.in_set(Animate))
        .configure_sets(PostUpdate, Snapshot
            .after(bevy::app::AnimationSystems)
            .after(bevy::transform::TransformSystems::Propagate)
            .after(bevy::camera::visibility::VisibilitySystems::CheckVisibility));
}

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
struct HirakuRuntimeSystems;

impl Plugin for HirakuPlugin {
    fn build(&self, app: &mut App) {
        configure_runtime_phases(app);
        runtime_control::install(app);
        scene::screen_ui::configure_screen_ui_phases(app);
        scene::screen_ui::deferred_image::install(app);
        scene::frontend::install(app);
        app.add_plugins((stage::StagePlugin, toon::HirakuToonPlugin));
        render::ui_quad::register(app);
        render::text_wipe::register(app);
        app.add_plugins(texture::ArtworkPlugin);
        effect::custom::load_internal_shaders(app);
        effect::transition::load_internal_shaders(app);
        effect::composition::load_internal_shaders(app);
        render::character_part::load_internal_shaders(app);
        app.add_plugins((
            hiraku_uastc::UastcPlugin,
            hiraku_video::HirakuVideoPlugin,
            MaterialPlugin::<CustomScreenEffectMaterial>::default(),
            MaterialPlugin::<RuleTransitionMaterial>::default(),
            MaterialPlugin::<CompositionCrossfadeMaterial>::default(),
            MaterialPlugin::<AlphaMaskMaterial>::default(),
            MaterialPlugin::<MultiplyMaterial>::default(),
            PostProcessPlugin,
        ));
        render::world_sprite::install(app);
        effect::reading_hold::install(app);
        scene::picture_ready::install(app);
        scene::character_composite::install(app);
        stage_inspect::install(app);
        fonts::install(app);

        let archive_path = archive_path_from_config(app.world().resource::<RuntimeLaunchConfig>());
        let archive_store = app.world().resource::<HdpArchiveStore>().clone();
        let archive_root =
            std::path::PathBuf::from(&app.world().resource::<RuntimeLaunchConfig>().asset_root);

        app.init_asset::<HdpArchive>()
            .init_resource::<RuntimeRedrawDeadline>()
            .init_asset::<scene::ui_tracks::UiTracks>()
            .init_asset_loader::<scene::ui_tracks::UiTracksLoader>()
            .init_asset::<BytesAsset>()
            .init_asset::<TextureAtlasLayout>()
            .add_audio_source::<audio::PreludeLoopAudio>()
            .add_audio_source::<audio::EngineAudioSource>()
            .add_audio_source::<audio::tempo::VoiceAudio>()
            .init_asset_loader::<audio::EngineAudioLoader>()
            .init_resource::<HdpVolumeLoads>()
            .add_message::<input::HirakuPointerInput>()
            .add_message::<input::HirakuScrollInput>()
            .add_message::<input::ScrollMotionEvent>()
            .add_message::<input::HirakuActionInput>()
            .add_message::<input::HirakuTextInput>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<scene::UiEffectMessage>()
            .add_message::<scene::widgets::UiCallbackRequest>()
            .init_resource::<input::touch_hold::TouchHold>()
            .init_resource::<input::touch_hold::HoldVisual>()
            .init_resource::<input::CanvasPointerState>()
            .init_resource::<input::HirakuTextFocus>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<dependencies::ScriptDependencies>()
            .init_resource::<memory::MemoryDiagnostics>()
            .init_resource::<dependencies::LoadingScreen>()
            .init_resource::<UiModels>()
            .init_resource::<CustomNativeModules>()
            .init_resource::<localization::Localization>()
            .init_resource::<scene::PendingMovieWaits>()
            .init_resource::<scene::effect_wait::SceneEffectOwners>()
            .init_resource::<scene::playback::FastForward>()
            .init_resource::<Time<scene::clock::SceneClock>>()
            .init_resource::<scene::save_preview::SavePreview>()
            .init_resource::<scene::save_preview::SavePreviewCache>()
            .init_resource::<scene::save_preview::SlotMutationQueue>()
            .register_asset_loader(HdpArchiveLoader::new(archive_store, archive_root))
            .init_asset_loader::<BytesAssetLoader>()
            .init_resource::<ProjectCanvasStatus>()
            .init_resource::<BootRuntimeState>()
            .init_resource::<BootRuntimeCompileTask>()
            .add_systems(First, input::touch_hold::update
                .run_if(runtime_initialized)
                .after(bevy::time::TimeSystems)
                .after(display::DisplayAspectSync)
                .after(input::HirakuHostInput)
                .before(input::bridge_virtual_pointers))
            .add_systems(First, input::bridge_virtual_pointers
                .after(bevy::time::TimeSystems)
                .after(display::DisplayAspectSync)
                .after(input::HirakuHostInput)
                .before(bevy::picking::PickingSystems::Input))
            .add_systems(First, storage::poll_runtime_storage)
            .add_systems(
                PreStartup,
                (
                    sync_custom_native_modules,
                    storage::initialize_runtime_storage
                        .run_if(|config: Res<RuntimeLaunchConfig>| !config.defer_hdp_load),
                ),
            )
            .add_systems(Last, (input::cleanup_touch_pointers, input::request_input_redraw))
            .add_systems(Update, stream_requested_hdp_volumes
                .before(prepare_project_canvas)
                .before(RuntimePhase::Input))
            .add_systems(Update, prepare_project_canvas.run_if(runtime_content_ready))
            .add_systems(Update, (scene::frontend::setup_frontend, setup_stage)
                .chain()
                .after(prepare_project_canvas)
                .before(RuntimePhase::Input)
                .run_if(project_canvas_ready)
                .run_if(runtime_content_ready)
                .run_if(scene::frontend::ready)
                .run_if(storage::storage_ready)
                .run_if(runtime_not_initialized))
            .configure_sets(PreUpdate, HirakuRuntimeSystems.run_if(runtime_initialized))
            .configure_sets(Update, HirakuRuntimeSystems.run_if(runtime_initialized))
            .configure_sets(PostUpdate, HirakuRuntimeSystems.run_if(runtime_initialized));
        register_runtime_frame(app);

        if app.world().resource::<RuntimeLaunchConfig>().asset_mode == RuntimeAssetMode::Hdp
            && !app.world().resource::<RuntimeLaunchConfig>().defer_hdp_load
        {
            let archive = app.world().resource::<AssetServer>().load(archive_path);
            app.insert_resource(HdpArchiveHandle(archive));
        }
    }
}

/// Publishes an already-opened HDP archive into a deferred runtime so the engine
/// initializes storage, project canvas, scripts, and presentation.
pub fn publish_hdp_archive(
    world: &mut World,
    archive: Arc<hiraku_hdp::Archive>,
    archive_path: std::path::PathBuf,
    storage_namespace: Option<String>,
    storage_root: Option<std::path::PathBuf>,
) -> Result<(), String> {
    let store = world.resource::<HdpArchiveStore>().clone();
    if store.is_ready() {
        return Err("an HDP archive is already loaded".to_string());
    }
    if let Some(ref root) = storage_root {
        let _ = std::fs::create_dir_all(root);
        storage::set_storage_base_path(Some(root.clone()));
    } else {
        storage::set_storage_base_path(None);
    }
    let namespace = {
        let mut config = world.resource_mut::<RuntimeLaunchConfig>();
        config.storage_root = storage_root;
        if let Some(ns) = storage_namespace {
            config.storage_namespace = ns;
        }
        config.storage_namespace.clone()
    };
    storage::initialize_runtime_storage_for_namespace(&namespace);
    store
        .publish(archive, archive_path)
        .map_err(|_| "an HDP archive is already loaded".to_string())?;
    world.write_message(bevy::window::RequestRedraw);
    Ok(())
}

fn clear_messages<M: bevy::ecs::message::Message>(world: &mut World) {
    if let Some(mut messages) = world.get_resource_mut::<Messages<M>>() {
        messages.clear();
    }
}

/// Cleanly tears down an active Hiraku game session without touching host-owned
/// entities (such as `PrimaryWindow` or launcher UI/cameras), returning the
/// engine to deferred-HDP idle state so another (or the same) package can be
/// published later via [`publish_hdp_archive`].
pub fn unload_runtime_session(world: &mut World) {
    scene::clear_session_world(world);
    stage::clear_world(world);
    toon::clear_world(world);
    display::clear_world(world);
    input::touch_hold::clear_world(world);
    runtime_control::clear_session_world(world);
    stage_inspect::clear_world(world);
    effect::reading_hold::clear_world(world);

    let engine_cameras: Vec<Entity> = world
        .query_filtered::<
            Entity,
            Or<(
                With<render::camera::WorldCamera>,
                With<render::camera::WorldCamera3d>,
            )>,
        >()
        .iter(world)
        .collect();
    for entity in engine_cameras {
        if let Ok(entity_mut) = world.get_entity_mut(entity) {
            entity_mut.despawn();
        }
    }

    if let Some(mut gpu) = world.get_resource_mut::<effect::stage_composition::CompositionGpu>() {
        gpu.clear();
    }

    world.remove_resource::<HirakuCanvas>();
    world.remove_resource::<HirakuInputTarget>();
    world.remove_resource::<HdpArchiveHandle>();
    world.remove_resource::<input::HirakuKeyboardFocus>();
    world.remove_resource::<input::HirakuGamepadNavigation>();

    if let Some(mut runtime) = world.get_resource_mut::<ScriptRuntimeState>() {
        *runtime = ScriptRuntimeState::default();
    }
    if let Some(mut boot) = world.get_resource_mut::<BootRuntimeState>() {
        *boot = BootRuntimeState::default();
    }
    if let Some(mut boot_task) = world.get_resource_mut::<BootRuntimeCompileTask>() {
        boot_task.0 = None;
    }
    if let Some(mut canvas_status) = world.get_resource_mut::<ProjectCanvasStatus>() {
        *canvas_status = ProjectCanvasStatus::default();
    }
    if let Some(mut shared) = world.get_resource_mut::<SceneSharedState>() {
        *shared = SceneSharedState::default();
    }
    if let Some(mut clear_color) = world.get_resource_mut::<ClearColor>() {
        *clear_color = ClearColor(Color::BLACK);
    }
    if let Some(mut deps) = world.get_resource_mut::<dependencies::ScriptDependencies>() {
        *deps = dependencies::ScriptDependencies::default();
    }
    if let Some(mut loading) = world.get_resource_mut::<dependencies::LoadingScreen>() {
        *loading = dependencies::LoadingScreen::default();
    }
    if let Some(mut loads) = world.get_resource_mut::<HdpVolumeLoads>() {
        *loads = HdpVolumeLoads::default();
    }
    if let Some(mut localization) = world.get_resource_mut::<localization::Localization>() {
        *localization = localization::Localization::default();
    }
    if let Some(mut text_focus) = world.get_resource_mut::<input::HirakuTextFocus>() {
        *text_focus = input::HirakuTextFocus::default();
    }
    if let Some(mut pointer_state) = world.get_resource_mut::<input::CanvasPointerState>() {
        pointer_state.clear();
    }
    if let Some(mut modifiers) = world.get_resource_mut::<input::shortcut::ClickModifiers>() {
        *modifiers = input::shortcut::ClickModifiers::default();
    }
    if let Some(mut blend_space) = world.get_resource_mut::<BlendSpace>() {
        *blend_space = BlendSpace::default();
    }
    if let Some(mut rendering) = world.get_resource_mut::<RenderingSettings>() {
        *rendering = RenderingSettings::default();
    }
    if let Some(mut deadline) = world.get_resource_mut::<RuntimeRedrawDeadline>() {
        *deadline = RuntimeRedrawDeadline::default();
    }
    if let Some(mut diag) = world.get_resource_mut::<memory::MemoryDiagnostics>() {
        *diag = memory::MemoryDiagnostics::default();
    }
    if let Some(mut preview_cache) =
        world.get_resource_mut::<scene::save_preview::SavePreviewCache>()
    {
        preview_cache.clear();
    }
    if let Some(mut image_cursor) =
        world.get_resource_mut::<scene::screen_ui::deferred_image::ImageEventCursor>()
    {
        *image_cursor = scene::screen_ui::deferred_image::ImageEventCursor::default();
    }
    if let Some(mut uploads) =
        world.get_resource_mut::<scene::screen_ui::deferred_image::UploadedImages>()
    {
        uploads.drain_receipts();
    }

    let (asset_root, settings_path, default_startup_script) =
        if let Some(mut config) = world.get_resource_mut::<RuntimeLaunchConfig>() {
            let defaults = RuntimeLaunchConfig::default();
            config.asset_mode = RuntimeAssetMode::Hdp;
            config.defer_hdp_load = true;
            config.settings_path = defaults.settings_path;
            config.default_startup_script = defaults.default_startup_script;
            config.window_title = defaults.window_title;
            config.storage_namespace = defaults.storage_namespace;
            config.storage_root = None;
            config.initial_overlay = None;
            config.canvas_size = defaults.canvas_size;
            (
                config.asset_root.clone(),
                config.settings_path.clone(),
                config.default_startup_script.clone(),
            )
        } else {
            (
                vfs::DEFAULT_ASSET_ROOT.to_string(),
                vfs::DEFAULT_SETTINGS_PATH.to_string(),
                vfs::DEFAULT_STARTUP_SCRIPT.to_string(),
            )
        };

    let custom_modules = world
        .get_resource::<CustomNativeModules>()
        .cloned()
        .unwrap_or_default();
    if let Some(store) = world.get_resource::<HdpArchiveStore>().cloned() {
        store.clear();
        let fresh_vfs = vfs::HdpVfs::new_with_config_and_store(
            std::path::PathBuf::from(asset_root),
            settings_path,
            default_startup_script,
            store,
        )
        .with_custom_modules(custom_modules.clone());
        if let Some(mut vfs_res) = world.get_resource_mut::<VfsResource>() {
            vfs_res.0 = Arc::new(fresh_vfs);
        }
    }
    if let Some(mut models) = world.get_resource_mut::<UiModels>() {
        models.set_custom_modules(custom_modules);
    }

    storage::reset_runtime_storage();

    clear_messages::<input::HirakuPointerInput>(world);
    clear_messages::<input::HirakuScrollInput>(world);
    clear_messages::<input::ScrollMotionEvent>(world);
    clear_messages::<input::HirakuActionInput>(world);
    clear_messages::<input::HirakuTextInput>(world);
    clear_messages::<ScriptResponseMessage>(world);
    clear_messages::<scene::UiEffectMessage>(world);
    clear_messages::<scene::widgets::UiCallbackRequest>(world);
    clear_messages::<runtime_control::RuntimeControl>(world);
    clear_messages::<runtime_control::TaggedRuntimeControl>(world);
    clear_messages::<runtime_control::RuntimeStepFrame>(world);
    clear_messages::<runtime_control::RuntimeProjectSwitchEvent>(world);
    clear_messages::<stage_inspect::StageEditCommand>(world);
    clear_messages::<stage_inspect::StagePickResult>(world);
}

fn register_runtime_frame(app: &mut App) {
    app.init_resource::<BlendSpace>()
        .init_resource::<RenderingSettings>()
        .add_plugins(bevy::render::extract_resource::ExtractResourcePlugin::<BlendSpace>::default());
    display::install(app);
    app.configure_sets(Update, HirakuRuntimeSystems.run_if(scene::clock::foreground));
    app.add_systems(Update, (
        scene::clock::pause_voices.before(poll_voice_playback),
        scene::clock::pause_background_audio,
        scene::sync_movie_clock.before(hiraku_video::VideoPlaybackSystems),
    ).in_set(RuntimePhase::Animate).run_if(runtime_initialized));
    app.init_resource::<scene::focus::Selection>();
    app.add_systems(PreUpdate, (
        scene::focus::route
            .after(input::HirakuHostInput)
            .after(bevy::picking::PickingSystems::Last),
        scene::focus::invalidate_visuals,
        scene::playback::update_fast_forward
            .after(input::HirakuHostInput)
            .after(bevy::picking::PickingSystems::Last),
        scene::clock::advance,
        scene::clock::advance_story_timers,
    ).chain().in_set(HirakuRuntimeSystems));

    app.add_systems(Update, (
        cleanup_stale_screen_ui,
        scene::ui_tracks::attach,
        scene::widgets::input_events,
        scene::ui_timers::pressed_changes,
        scene::ui_hover::changes::dispatch,
        scene::ui_timers::actions,
        handle_screen_buttons,
        handle_screen_image_buttons,
        handle_screen_scroll,
        step_scroll_motion,
        handle_screen_toggles,
        handle_choice_buttons,
        handle_choice_action_input,
        scene::ui_timers::tick,
        scene::ui_timers::update,
    ).chain().in_set(RuntimePhase::Input).in_set(HirakuRuntimeSystems));

    app.add_systems(Update, (
        (
            boot_runtime.run_if(storage::storage_ready),
            reconcile_restored_characters,
            reconcile_restored_bgm,
        ).chain().run_if(scene::clock::foreground),
        // Keep admitted IO, media receipts and exit durability moving even when
        // focus pauses presentation. Only story execution and interaction stop.
        scene::save_preview::tick_captures,
        tick_pending_waits,
        tick_animation_waits,
        complete_movie_waits,
        (
            handle_runtime_menu_buttons,
            advance_dialogue_on_input,
            process_ui_effects,
        ).chain().run_if(scene::clock::foreground),
        poll_story_completions,
    ).chain().in_set(RuntimePhase::Completions).run_if(runtime_initialized));

    app.add_systems(Update, drive_story_runtime
        .in_set(RuntimePhase::StoryStep).in_set(HirakuRuntimeSystems));
    app.add_systems(Update, (
        process_script_commands,
        scene::screen_ui::retire_unclaimed_handoff_screen_ui,
        apply_animation_cancellations,
        scene::fast_forward_extra_lines_in_frame.run_if(scene::clock::foreground),
        localization::Localization::follow_preference.run_if(resource_exists::<storage::UserSettings>),
    )
        .chain().in_set(RuntimePhase::Dispatch).in_set(HirakuRuntimeSystems));

    app.add_systems(Update, (
        (
            poll_pending_character_shows,
            scene::composition::update
                .after(scene::pictures::sync_pictures)
                .after(poll_pending_character_shows)
                .after(effect::catalog::sync_layer_shaders)
                .after(animate_visual_tweens),
            scene::curtain::update_curtains.before(animate_visual_tweens),
            animate_visual_tweens.after(poll_pending_character_shows),
            scene::curtain::complete_curtain_waits
                .after(animate_visual_tweens).after(scene::curtain::update_curtains),
            animate_custom_effects,
            animate_rule_transitions,
            animate_character_motion_effects.after(poll_pending_character_shows),
            scene::actor_motion::animate.after(animate_character_motion_effects),
            animate_camera_transition.before(animate_camera_shake),
            animate_camera_shake,
            effect::catalog::sync_layer_shaders.after(animate_camera_shake),
            scene::effect_wait::finish_clicked_pictures.before(scene::pictures::sync_pictures),
            scene::pictures::sync_pictures.after(animate_camera_shake),
            scene::effect_wait::complete.after(scene::pictures::sync_pictures)
                .after(poll_pending_character_shows),
        ),
        (
            scene::prepare_voices.before(poll_voice_playback),
            scene::update_bgm_duck.after(poll_voice_playback).before(apply_live_audio_settings),
            // Resolve cached music preludes before applying this frame's bus/fade level.
            apply_live_audio_settings.after(poll_voice_playback).after(prepare_bgm_preludes).before(animate_audio_fades)
                .before(hiraku_video::VideoPlaybackSystems),
            prepare_bgm_preludes.before(scene::poll_bgm_playback),
            animate_audio_fades,
            scene::poll_sfx_playback,
            scene::poll_bgm_playback,
            scene::playback::skip_voices.before(poll_voice_playback),
            poll_voice_playback,
            animate_dialogue_text_reveal,
        ),
    ).in_set(RuntimePhase::Animate).in_set(HirakuRuntimeSystems));

    app.add_systems(Update, (
        scene::screen_ui::cleanup_ui_sounds,
        update_builtin_ui_models,
        scene::recompose_screen_ui.in_set(scene::screen_ui::ScreenUiPhase::Structure),
        (
            scene::widgets::sync_inputs,
            scene::widgets::sync_toggles,
            update_ui_text_bindings,
            scene::screen_ui::update_ui_geometry,
            update_ui_reactive_bindings,
            scene::rich_text::update,
            animate_screen_ui,
            scene::screen_ui::sync_allowed_overlays,
            scene::screen_ui::deferred_image::promote,
            scene::ui_keyframes::tick,
            render::ui_quad::sync_ui_quad_pointer,
            scene::ui_hover::animate_hover,
            update_runtime_menu_button_visuals,
            input::touch_hold::render,
            assign_render_layers,
        ).chain().in_set(scene::screen_ui::ScreenUiPhase::Content),
    ).chain().in_set(RuntimePhase::Reconcile).in_set(HirakuRuntimeSystems));

    app.add_systems(PostUpdate, (
        dependencies::update_resource_window,
        dependencies::loading_screen,
        scene::loading::sync,
    ).chain().in_set(RuntimePhase::Reconcile));
    app.add_systems(PostUpdate, (
        (scene::ui_visuals::tick, scene::ui_visuals::apply).chain(),
        scene::expire_overlays,
        scene::screen_ui::printer_visibility::tick,
        scene::prune_completed_animations,
    ).in_set(RuntimePhase::Reconcile).in_set(HirakuRuntimeSystems).run_if(scene::clock::foreground));
    app.init_resource::<ui::UiSafeAreaInsets>();
    app.add_systems(PostUpdate, (
        scene::screen_ui::sync_safe_area_insets,
        scene::screen_ui::compose_ui_transforms,
    ).before(bevy::ui::UiSystems::Layout).in_set(RuntimePhase::Reconcile));
    app.add_systems(
        PostUpdate,
        scene::screen_ui::sync_ui_image_intrinsic_measure
            .after(bevy::ui::UiSystems::Content)
            .before(bevy::ui::UiSystems::Layout)
            .in_set(RuntimePhase::Reconcile),
    );
    app.add_systems(PostUpdate, (
        scene::screen_ui::sync_ui_image_content_fit,
        scene::screen_ui::clamp_scroll_bounds,
        scene::screen_ui::initialize_scroll_anchors,
    ).chain().after(bevy::ui::UiSystems::Layout).in_set(RuntimePhase::Reconcile));
    app.add_systems(PostUpdate, (
        scene::fit_screen_text,
        scene::screen_ui::update_text_underlines,
        scene::rich_text::reveal_glyphs,
        scene::rich_text::position_ruby,
        scene::text_visibility::sync,
    ).chain()
        .after(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate)
        .after(bevy::ui::widget::text_system)
        .before(bevy::camera::visibility::VisibilitySystems::CheckVisibility)
        .in_set(RuntimePhase::Reconcile));
    scene::speech::install(app);
    register_runtime_capture(app);
    app.add_systems(PostUpdate, memory::sample
        .after(scene::save_preview::capture_snapshots).in_set(RuntimePhase::Capture));
}

fn register_runtime_capture(app: &mut App) {
    app.add_systems(
        PostUpdate,
        (
            sync_scene_snapshot,
            scene::story_loops::capture,
            script::entry_baseline::capture_script_entry_baseline,
            scene::history::capture_checkpoint,
        )
            .chain()
            .in_set(RuntimePhase::Snapshot)
            .in_set(HirakuRuntimeSystems),
    );
    app.add_systems(PostUpdate, scene::save_preview::capture_snapshots
        .in_set(RuntimePhase::Capture).in_set(HirakuRuntimeSystems));
}


#[cfg(not(target_arch = "wasm32"))]
fn init_runtime_task_pools() {
    use bevy::tasks::{
        AsyncComputeTaskPool, ComputeTaskPool, IoTaskPool, TaskPoolBuilder, available_parallelism,
    };
    // Match the 8 MiB main-thread / HKS compiler stack budget so large HKS/UI
    // compilations and BSN scene spawns never overflow 1-2 MiB OS worker defaults.
    const WORKER_STACK_SIZE: usize = 8 * 1024 * 1024;
    let total = available_parallelism().max(1);
    let quarter = ((total as f32 * 0.25) + 0.5) as usize;
    let io_threads = quarter.min(total).clamp(1, 4);
    let rem_after_io = total.saturating_sub(io_threads);
    let async_threads = quarter.min(rem_after_io).clamp(1, 4);
    let compute_threads = rem_after_io.saturating_sub(async_threads).max(1);

    IoTaskPool::get_or_init(|| {
        TaskPoolBuilder::default()
            .num_threads(io_threads)
            .stack_size(WORKER_STACK_SIZE)
            .thread_name("IO Task Pool".to_string())
            .build()
    });
    AsyncComputeTaskPool::get_or_init(|| {
        TaskPoolBuilder::default()
            .num_threads(async_threads)
            .stack_size(WORKER_STACK_SIZE)
            .thread_name("Async Compute Task Pool".to_string())
            .build()
    });
    ComputeTaskPool::get_or_init(|| {
        TaskPoolBuilder::default()
            .num_threads(compute_threads)
            .stack_size(WORKER_STACK_SIZE)
            .thread_name("Compute Task Pool".to_string())
            .build()
    });
}

/// Prepare an app for Hiraku before adding Bevy's `DefaultPlugins`.
///
/// This registers Hiraku's custom asset sources, which Bevy requires before
/// `AssetPlugin` is built. After adding `DefaultPlugins`, add
/// [`HirakuPluginGroup`] to install Hiraku's materials and runtime systems.
pub fn configure_runtime_app(app: &mut App, mut config: RuntimeLaunchConfig) {
    #[cfg(not(target_arch = "wasm32"))]
    init_runtime_task_pools();

    if let Some(root) = &config.storage_root {
        #[cfg(not(target_arch = "wasm32"))]
        let _ = std::fs::create_dir_all(root);
        storage::set_storage_base_path(Some(root.clone()));
    }
    let initial_overlay = config.initial_overlay.take();
    let asset_root_path = std::path::PathBuf::from(&config.asset_root);
    let asset_mode = config.asset_mode;
    let archive_store = vfs::HdpArchiveStore::default();
    let mut vfs_inner = vfs::HdpVfs::new_with_config_and_store(
        asset_root_path,
        config.settings_path.clone(),
        config.default_startup_script.clone(),
        archive_store.clone(),
    );
    if let Some(overlay) = initial_overlay {
        vfs_inner = vfs_inner.with_overlay(overlay);
    }
    let initial_overlay_arc = vfs_inner.overlay();
    vfs::register_platform_asset_source(
        app,
        &config.asset_root,
        config.asset_mode == RuntimeAssetMode::Directory,
        Some(initial_overlay_arc),
    );
    let vfs = Arc::new(vfs_inner);

    app.insert_resource(config);
    app.insert_resource(archive_store);
    app.insert_resource(VfsResource(vfs));
    app.insert_resource(SceneSharedState::default());
    app.insert_resource(ClearColor(Color::BLACK));
    if asset_mode == RuntimeAssetMode::Hdp {
        app.add_plugins(HirakuAssetSourcePlugin);
    }
}

fn sync_custom_native_modules(
    modules: Option<Res<CustomNativeModules>>,
    mut vfs: Option<ResMut<VfsResource>>,
    mut models: Option<ResMut<UiModels>>,
) {
    let Some(modules) = modules else {
        return;
    };
    if modules.is_empty() {
        return;
    }
    if let Some(vfs) = vfs.as_deref_mut() {
        vfs.0 = Arc::new(vfs.0.with_custom_modules(modules.clone()));
    }
    if let Some(models) = models.as_deref_mut() {
        models.set_custom_modules(modules.clone());
    }
}

fn archive_path_from_config(config: &RuntimeLaunchConfig) -> String {
    vfs::split_hdp_asset_path(&config.settings_path)
        .map(|(archive, _)| archive)
        .unwrap_or_else(|| "main.hdp".to_string())
}

fn hdp_archive_ready(archive_store: Res<HdpArchiveStore>) -> bool {
    archive_store.is_ready()
}

fn runtime_content_ready(
    config: Res<RuntimeLaunchConfig>,
    archive_store: Res<HdpArchiveStore>,
) -> bool {
    config.asset_mode == RuntimeAssetMode::Directory || hdp_archive_ready(archive_store)
}

fn runtime_not_initialized(frontend: Option<Res<scene::FrontendState>>) -> bool {
    frontend.is_none()
}

/// Wait for the package bootstrap on every platform; do not read the desktop
/// filesystem in the presentation host or resize an already-created target.
#[derive(Resource, Default)]
struct ProjectCanvasStatus(
    Option<bool>,
    Option<storage::StorageTask<vfs::PresentationSettings>>,
);

fn project_canvas_ready(status: Res<ProjectCanvasStatus>) -> bool {
    status.0 == Some(true)
}

fn prepare_project_canvas(
    mut commands: Commands,
    vfs: Res<VfsResource>,
    archives: Res<HdpArchiveStore>,
    mut config: ResMut<RuntimeLaunchConfig>,
    mut status: ResMut<ProjectCanvasStatus>,
    mut redraw: redraw::Redraw,
    exit: Option<Res<runtime_control::ExitDrain>>,
) {
    if exit.is_some_and(|exit| exit.is_pending()) {
        status.1 = None;
        status.0 = Some(false);
        return;
    }
    if status.0.is_some() {
        return;
    }
    if config.asset_mode == RuntimeAssetMode::Hdp && !archives.is_ready() {
        return;
    }
    if status.1.is_none() {
        let vfs = vfs.clone();
        status.1 = Some(storage::StorageTask::spawn(async move {
            vfs.0.presentation_settings().map_err(|error| error.to_string())
        }));
        if !hiraku_storage::has_runtime_waker() { redraw.request(); }
        return;
    }
    let Some(result) = status.1.as_mut().and_then(storage::StorageTask::take) else {
        if !hiraku_storage::has_runtime_waker() { redraw.request(); }
        return;
    };
    status.1 = None;
    match result {
        Ok(settings) => {
            commands.insert_resource(settings.blend_space);
            commands.insert_resource(settings.rendering);
            if settings.keyboard_focus { commands.insert_resource(input::HirakuKeyboardFocus); }
            if let Some(navigation) = settings.gamepad_navigation { commands.insert_resource(navigation); }
            if let Some([width, height]) = settings.canvas_size {
                config.canvas_size = UVec2::new(width, height);
            }
            status.0 = Some(true);
            redraw.request();
        }
        Err(error) => {
            crate::script::emit_script_diagnostic(
                "failed to configure project canvas",
                &error,
            );
            status.0 = Some(false);
            redraw.request();
        }
    }
}

#[cfg(test)]
mod project_canvas_tests {
    use super::*;

    #[test]
    fn waits_for_package_settings_before_consumers_observe_project_dimensions() {
        #[derive(Resource)]
        struct Observed(UVec2);
        for (settings, expected, valid) in [
            (".{canvasSize: (800, 1200)}", UVec2::new(800, 1200), true),
            (".{}", UVec2::new(640, 480), true),
            (".{canvasSize: (0, 1200)}", UVec2::new(640, 480), false),
        ] {
            let store = HdpArchiveStore::default();
            let vfs = vfs::HdpVfs::new_with_config_and_store(
                "unused-fixture-root",
                "hdp://fixture.hdp/settings.hson",
                "startup.hks",
                store.clone(),
            );
            let mut app = App::new();
            app.add_plugins(MinimalPlugins)
                .add_message::<bevy::window::RequestRedraw>()
                .insert_resource(VfsResource(Arc::new(vfs)))
                .insert_resource(store.clone())
                .insert_resource(RuntimeLaunchConfig {
                    canvas_size: UVec2::new(640, 480),
                    ..default()
                })
                .init_resource::<ProjectCanvasStatus>()
                .add_systems(Update, prepare_project_canvas)
                .add_systems(
                    Update,
                    (|mut commands: Commands, config: Res<RuntimeLaunchConfig>| {
                        commands.insert_resource(Observed(config.canvas_size));
                    })
                    .after(prepare_project_canvas)
                    .run_if(project_canvas_ready),
                );
            app.update();
            assert!(
                !app.world().contains_resource::<Observed>(),
                "must wait for asynchronous package availability"
            );
            let mut package = hiraku_hdp::PackageBuilder::new();
            package
                .add_file("settings.hson", settings.as_bytes())
                .expect("settings fixture");
            let packed = package
                .build(hiraku_hdp::PackOptions::default())
                .expect("fixture package");
            let archive =
                hiraku_hdp::Archive::from_bytes(Arc::<[u8]>::from(packed.volumes[0].clone()))
                    .expect("archive");
            store
                .publish(Arc::new(archive), "fixture.hdp".into())
                .expect("publish");
            app.update();
            assert!(!app.world().contains_resource::<Observed>(),
                "consumers must also wait for asynchronous settings decoding");
            let mut redraw_cursor =
                bevy::ecs::message::MessageCursor::<bevy::window::RequestRedraw>::default();
            let mut saw_completion_redraw = false;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while app.world().resource::<ProjectCanvasStatus>().0.is_none() {
                assert!(std::time::Instant::now() < deadline, "canvas preparation did not complete");
                std::thread::sleep(std::time::Duration::from_millis(1));
                app.update();
                if app.world().resource::<ProjectCanvasStatus>().0.is_some() {
                    saw_completion_redraw = redraw_cursor
                        .read(app.world().resource::<Messages<bevy::window::RequestRedraw>>())
                        .next()
                        .is_some();
                } else {
                    let _ = redraw_cursor
                        .read(app.world().resource::<Messages<bevy::window::RequestRedraw>>())
                        .count();
                }
            }
            assert!(
                saw_completion_redraw,
                "prepare_project_canvas must request a redraw when publishing canvas readiness"
            );
            assert_eq!(
                app.world().resource::<RuntimeLaunchConfig>().canvas_size,
                expected
            );
            if valid {
                assert_eq!(app.world().resource::<Observed>().0, expected);
            } else {
                assert!(
                    !app.world().contains_resource::<Observed>(),
                    "invalid configuration must not create a canvas"
                );
            }
        }
    }

    #[test]
    fn prepare_project_canvas_applies_project_blend_space_resource() {
        for (settings, expected_space, valid) in [
            (".{}", BlendSpace::Linear, true),
            (".{ blendSpace: .linear }", BlendSpace::Linear, true),
            (".{ blendSpace: .srgb }", BlendSpace::Srgb, true),
            (r#".{ blendSpace: "srgb" }"#, BlendSpace::Srgb, true),
            (".{ blendSpace: .invalidSpace }", BlendSpace::Linear, false),
        ] {
            let store = HdpArchiveStore::default();
            let vfs = vfs::HdpVfs::new_with_config_and_store(
                "unused-fixture-root",
                "hdp://fixture.hdp/settings.hson",
                "startup.hks",
                store.clone(),
            );
            let mut app = App::new();
            app.add_plugins(MinimalPlugins)
                .add_message::<bevy::window::RequestRedraw>()
                .insert_resource(VfsResource(Arc::new(vfs)))
                .insert_resource(store.clone())
                .insert_resource(RuntimeLaunchConfig::default())
                .init_resource::<BlendSpace>()
                .init_resource::<ProjectCanvasStatus>()
                .add_systems(Update, prepare_project_canvas);

            let mut package = hiraku_hdp::PackageBuilder::new();
            package
                .add_file("settings.hson", settings.as_bytes())
                .expect("settings fixture");
            let packed = package
                .build(hiraku_hdp::PackOptions::default())
                .expect("fixture package");
            let archive =
                hiraku_hdp::Archive::from_bytes(Arc::<[u8]>::from(packed.volumes[0].clone()))
                    .expect("archive");
            store
                .publish(Arc::new(archive), "fixture.hdp".into())
                .expect("publish");

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while app.world().resource::<ProjectCanvasStatus>().0.is_none() {
                assert!(std::time::Instant::now() < deadline, "canvas preparation timed out");
                std::thread::sleep(std::time::Duration::from_millis(1));
                app.update();
            }
            assert_eq!(app.world().resource::<ProjectCanvasStatus>().0, Some(valid));
            assert_eq!(*app.world().resource::<BlendSpace>(), expected_space, "{settings}");
        }
    }
}

fn runtime_initialized(frontend: Option<Res<scene::FrontendState>>) -> bool {
    frontend.is_some()
}

#[derive(Resource, Default)]
pub(crate) struct BootRuntimeState {
    pub(crate) finished: bool,
}

#[derive(Resource, Default)]
struct BootRuntimeCompileTask(
    Option<(String, storage::StorageTask<script::story::StoryProgram>)>,
);

/// Index the source snapshot and compile the startup entry off the frame thread.
#[allow(clippy::too_many_arguments)]
fn boot_runtime(
    vfs: Res<VfsResource>,
    assets: Res<AssetServer>,
    mut dependencies: ResMut<dependencies::ScriptDependencies>,
    user_settings: Res<storage::UserSettings>,
    mut script_runtime: ResMut<ScriptRuntimeState>,
    (mut host_seek, host_pause, control_status, mut boot_state, mut boot_task): (
        Option<ResMut<runtime_control::HostSeekTarget>>,
        Option<Res<stage_inspect::HostPauseState>>,
        Option<Res<runtime_control::RuntimeControlStatus>>,
        Option<ResMut<BootRuntimeState>>,
        Option<ResMut<BootRuntimeCompileTask>>,
    ),
    mut fallback_booted: Local<bool>,
    mut fallback_compiling: Local<Option<(String, storage::StorageTask<script::story::StoryProgram>)>>,
    mut redraw: redraw::Redraw,
) {
    let finished = match boot_state.as_deref_mut() {
        Some(state) => &mut state.finished,
        None => &mut *fallback_booted,
    };
    let compiling = match boot_task.as_deref_mut() {
        Some(task) => &mut task.0,
        None => &mut *fallback_compiling,
    };
    if *finished {
        return;
    }
    if script_runtime.story().is_some()
        || control_status
            .as_deref()
            .is_some_and(|s| s.restart != runtime_control::RestartState::Idle)
    {
        *compiling = None;
        *finished = true;
        return;
    }
    if compiling.is_none() {
        let startup_script = match vfs.0.load_startup_script_path() {
            Ok(startup_script) => startup_script,
            Err(error) => {
                crate::script::emit_script_diagnostic("failed to resolve startup script:", &error.to_string());
                *finished = true;
                return;
            }
        };
        match dependencies.prepare(&vfs.0, &assets, &startup_script) {
            Ok(false) => return,
            Err(error) => {
                crate::script::emit_script_diagnostic("failed to preload startup:", &error);
                *finished = true;
                return;
            }
            Ok(true) => (),
        }
        info!("startup script: {startup_script}");
        let (vfs, path) = (vfs.0.clone(), startup_script.clone());
        *compiling = Some((startup_script, storage::StorageTask::spawn(async move {
            crate::script::story::compile_story_program(&vfs, &path)
        })));
    }
    let Some(result) = compiling.as_mut().and_then(|(_, task)| task.take()) else {
        if !hiraku_storage::has_runtime_waker() {
            redraw.request();
        }
        return;
    };
    let Some((startup_script, _)) = compiling.take() else {
        return;
    };
    *finished = true;
    let story = result.and_then(|program| {
        let mut story = StoryRuntime::new_with_modules(program, vfs.0.custom_modules())
            .map_err(|error| error.to_string())?;
        story
            .set_globals(crate::script::capabilities::engine_globals(&user_settings))
            .map_err(|error| error.to_string())?;
        Ok(story)
    });
    match story {
        Ok(story) => {
            script_runtime.start_story(story);
            script_runtime.replay = Some(crate::script::replay::ReplayJournal::recording(
                startup_script.clone(),
            ));
            let entry_script = script_runtime
                .story()
                .and_then(StoryRuntime::entry_path)
                .map(str::to_owned)
                .unwrap_or_else(|| startup_script.clone());
            script_runtime.current_script = Some(startup_script);
            script_runtime.schedule_entry_capture(entry_script);
            if host_pause.is_some_and(|p| p.paused)
                && let Some(seek) = host_seek.as_deref_mut()
            {
                seek.arm_paused_settle();
            }
            redraw.request();
        }
        Err(error) => crate::script::emit_script_diagnostic(
            &format!("failed to start HKS script `{startup_script}`:"),
            &error,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_config_uses_loose_default_document_paths() {
        let config = RuntimeLaunchConfig::directory("example-assets");
        assert_eq!(config.asset_mode, RuntimeAssetMode::Directory);
        assert_eq!(config.asset_root, "example-assets");
        assert_eq!(config.settings_path, "settings.hson");
        assert_eq!(config.default_startup_script, "startup.hks");
    }

    #[test]
    fn gpu_limit_fallback_keeps_consistent_dimensions_and_picking_logical_size() {
        // R8: For logical 32768x7 with max_dim = 8192, short_px = 2 overflows 8192 on the long
        // axis, so short_px must fall back to 1 with effective_scale = 1/7 (below MIN_RENDER_SCALE)
        // and long_px = round(32768 / 7) = 4681 — keeping picking_logical_size consistent with
        // (32768, 7) instead of restoring effective_scale = 0.25 and warping height to 4.
        for requested_scale in [0.25_f32, 0.5, 1.0, 2.0] {
            let logical = UVec2::new(32768, 7);
            let (render_size, effective_scale) =
                HirakuCanvas::resolve_render_resolution_with_limit(logical, requested_scale, 8192);
            assert_eq!(render_size, UVec2::new(4681, 1));
            assert!((effective_scale - (1.0 / 7.0)).abs() < 1e-6);
            assert!(effective_scale < HirakuCanvas::MIN_RENDER_SCALE);

            let canvas = HirakuCanvas {
                image: Handle::default(),
                size: logical,
                render_size,
                render_scale: effective_scale,
            };
            let picking = canvas.picking_logical_size();
            assert!(
                (picking.y - 7.0).abs() < 1e-4,
                "picking logical height must stay 7.0 (not 4.0), got {}",
                picking.y
            );
            assert!(
                (picking.x - 32768.0).abs() <= 4.0,
                "picking logical width must stay aligned with 32768, got {}",
                picking.x
            );
            let expected_aspect = logical.x as f32 / logical.y as f32;
            let actual_aspect = render_size.x as f32 / render_size.y as f32;
            assert!(
                ((actual_aspect - expected_aspect) / expected_aspect).abs() < 1e-3,
                "aspect ratio must remain non-distorted: expected {expected_aspect}, got {actual_aspect}"
            );
        }

        // Portrait transpose (7x32768) behaves identically.
        let (portrait_size, portrait_scale) = HirakuCanvas::resolve_render_resolution_with_limit(
            UVec2::new(7, 32768),
            1.0,
            8192,
        );
        assert_eq!(portrait_size, UVec2::new(1, 4681));
        assert!((portrait_scale - (1.0 / 7.0)).abs() < 1e-6);

        // Another GPU-limited edge case: 16384x5 @ 0.5x with max_dim = 8192 -> (6554, 2) @ 0.4x
        // (picking height = 5.0, not 4.0).
        let (size_5, scale_5) = HirakuCanvas::resolve_render_resolution_with_limit(
            UVec2::new(16384, 5),
            0.5,
            8192,
        );
        assert_eq!(size_5, UVec2::new(6554, 2));
        assert!((scale_5 - 0.4).abs() < 1e-6);
        let canvas_5 = HirakuCanvas {
            image: Handle::default(),
            size: UVec2::new(16384, 5),
            render_size: size_5,
            render_scale: scale_5,
        };
        assert!((canvas_5.picking_logical_size().y - 5.0).abs() < 1e-4);

        // Non-GPU-limited fractional case: 8192x3 @ 0.5x -> (5461, 2) @ 2/3x.
        let (size_3, scale_3) = HirakuCanvas::resolve_render_resolution_with_limit(
            UVec2::new(8192, 3),
            0.5,
            8192,
        );
        assert_eq!(size_3, UVec2::new(5461, 2));
        assert!((scale_3 - (2.0 / 3.0)).abs() < 1e-6);

        // Extreme aspect ratio (> limit:1) stays clamped safely without panicking.
        let (extreme_size, extreme_scale) = HirakuCanvas::resolve_render_resolution_with_limit(
            UVec2::new(32768, 1),
            1.0,
            8192,
        );
        assert_eq!(extreme_size, UVec2::new(8192, 1));
        assert!((extreme_scale - 0.25).abs() < 1e-6);
    }

    #[test]
    fn plugin_text_input_wakes_the_host_without_consuming_edit_commands() {
        use bevy::{ecs::message::MessageCursor, window::RequestRedraw};
        use input::HirakuTextInput;

        let mut app = App::new();
        configure_runtime_app(&mut app, RuntimeLaunchConfig::directory("unused-input-fixture"));
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::image::ImagePlugin::default(),
            bevy::mesh::MeshPlugin,
        ))
        .init_asset::<bevy::shader::Shader>()
        .add_plugins(HirakuPlugin)
        .add_message::<RequestRedraw>();
        let mut schedule = Schedule::default();
        schedule.add_systems(input::request_input_redraw);
        let mut redraws = MessageCursor::<RequestRedraw>::default();
        let mut edits = MessageCursor::<HirakuTextInput>::default();

        // The host writes through the queue installed by the actual plugin.
        app.world_mut().write_message(HirakuTextInput::Insert("入力".into()));
        schedule.run(app.world_mut());
        assert_eq!(redraws.read(app.world().resource::<Messages<RequestRedraw>>()).count(), 1);
        let commands = edits.read(app.world().resource::<Messages<HirakuTextInput>>())
            .collect::<Vec<_>>();
        assert!(matches!(commands.as_slice(), [HirakuTextInput::Insert(text)] if text == "入力"));

        schedule.run(app.world_mut());
        assert_eq!(redraws.read(app.world().resource::<Messages<RequestRedraw>>()).count(), 0);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn boot_starts_the_startup_story_while_frames_keep_running() {
        let root = std::env::temp_dir().join(format!("hiraku-boot-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("startup.hks"), "log(\"booted\")\n").unwrap();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .insert_resource(VfsResource(Arc::new(vfs::HdpVfs::new_with_config(
                root.clone(),
                "settings.hson",
                "startup.hks",
            ))))
            .init_resource::<dependencies::ScriptDependencies>()
            .init_resource::<storage::UserSettings>()
            .init_resource::<ScriptRuntimeState>()
            .add_systems(Update, boot_runtime);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.world().resource::<ScriptRuntimeState>().story().is_none() {
            assert!(std::time::Instant::now() < deadline, "boot never started the story");
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let runtime = app.world().resource::<ScriptRuntimeState>();
        assert_eq!(runtime.current_script.as_deref(), Some("startup.hks"));
        assert!(runtime.replay.is_some(), "a booted session records its replay journal");
        // Booting is one-shot: later frames must not replace the running story.
        let generation = runtime.generation();
        app.update();
        assert_eq!(app.world().resource::<ScriptRuntimeState>().generation(), generation);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn deferred_hdp_publish_exit_unload_and_second_publish_roundtrip() {
        const CHILD: &str = "HIRAKU_UNLOAD_TEST_CHILD";
        const NAME: &str = "tests::deferred_hdp_publish_exit_unload_and_second_publish_roundtrip";
        if std::env::var(CHILD).ok().as_deref() != Some(NAME) {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
                .env(CHILD, NAME)
                .status()
                .expect("isolated unload roundtrip process");
            assert!(status.success(), "isolated unload roundtrip process failed");
            return;
        }

        use bevy::window::RequestRedraw;
        use hiraku_hdp::{Archive, PackOptions, PackageBuilder};

        #[derive(Component)]
        struct HostOwnedEntity;

        let build_archive = |settings: &str, startup: &str| {
            let mut builder = PackageBuilder::new();
            builder.add_file("settings.hson", settings.as_bytes()).unwrap();
            builder.add_file("startup.hks", startup.as_bytes()).unwrap();
            let packed = builder.build(PackOptions::default()).unwrap();
            Arc::new(Archive::from_bytes(Arc::<[u8]>::from(packed.volumes[0].clone())).unwrap())
        };

        let storage_root_a =
            std::env::temp_dir().join(format!("hiraku-unload-a-{}", uuid::Uuid::new_v4()));
        let storage_root_b =
            std::env::temp_dir().join(format!("hiraku-unload-b-{}", uuid::Uuid::new_v4()));
        struct Cleanup(Vec<std::path::PathBuf>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for dir in &self.0 {
                    let _ = std::fs::remove_dir_all(dir);
                }
            }
        }
        let _cleanup = Cleanup(vec![storage_root_a.clone(), storage_root_b.clone()]);

        let mut app = App::new();
        configure_runtime_app(
            &mut app,
            RuntimeLaunchConfig {
                defer_hdp_load: true,
                window_title: "Hiraku".into(),
                ..RuntimeLaunchConfig::default()
            },
        );
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::image::ImagePlugin::default(),
            bevy::mesh::MeshPlugin,
            bevy::scene::ScenePlugin,
            bevy::text::TextPlugin,
            bevy::audio::AudioPlugin::default(),
            bevy::picking::PickingPlugin,
            bevy::picking::InteractionPlugin,
        ))
        .init_asset::<bevy::shader::Shader>()
        .init_asset::<StandardMaterial>()
        .init_asset::<AnimationGraph>()
        .init_asset::<AnimationClip>()
        .init_asset::<bevy::gltf::Gltf>()
        .add_message::<RequestRedraw>()
        .add_message::<bevy::picking::pointer::PointerInput>()
        .add_plugins(HirakuPlugin)
        .insert_resource(runtime_control::RuntimeExitPolicy::NotifyHost);

        let host_entity = app.world_mut().spawn(HostOwnedEntity).id();
        app.update();
        assert!(!app.world().contains_resource::<scene::FrontendState>());
        assert!(!app.world().resource::<HdpArchiveStore>().is_ready());

        // 1. Publish Game A whose startup script calls `exit()`.
        let archive_a = build_archive(
            ".{ canvasSize: (800, 600) }",
            "exit()\n",
        );
        let weak_a = Arc::downgrade(&archive_a);
        publish_hdp_archive(
            app.world_mut(),
            archive_a,
            "game_a.hdp".into(),
            Some("game-a".into()),
            Some(storage_root_a.clone()),
        )
        .expect("publish Game A");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut saw_hiraku_exit = false;
        let mut saw_game_a_canvas = false;
        while !saw_hiraku_exit {
            assert!(
                std::time::Instant::now() < deadline,
                "Game A never booted and emitted HirakuExit"
            );
            app.update();
            if let Some(canvas) = app.world().get_resource::<HirakuCanvas>()
                && canvas.size == UVec2::new(800, 600)
            {
                saw_game_a_canvas = true;
            }
            if !app.world().resource::<Messages<HirakuExit>>().is_empty() {
                saw_hiraku_exit = true;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(saw_game_a_canvas, "Game A must create canvas with its authored dimensions");
        assert!(
            app.world().resource::<Messages<AppExit>>().is_empty(),
            "NotifyHost must not emit AppExit on script exit()"
        );
        assert!(
            app.world().contains_resource::<scene::FrontendState>(),
            "Game A must have initialized runtime before exiting"
        );
        app.world_mut().resource_mut::<Messages<HirakuExit>>().clear();

        // 2. Unload Game A cleanly.
        unload_runtime_session(app.world_mut());
        assert!(
            app.world().get_entity(host_entity).is_ok(),
            "unload_runtime_session must preserve host-owned entities"
        );
        assert!(
            !app.world().resource::<HdpArchiveStore>().is_ready(),
            "HdpArchiveStore must be cleared"
        );
        assert!(
            weak_a.upgrade().is_none(),
            "Game A archive handle must be dropped by unload_runtime_session"
        );
        assert!(
            !app.world().contains_resource::<scene::FrontendState>(),
            "runtime_initialized must be false after unload"
        );
        assert!(!app.world().contains_resource::<HirakuCanvas>());
        assert!(!app.world().contains_resource::<storage::UserSettings>());
        assert!(app.world().resource::<RuntimeLaunchConfig>().defer_hdp_load);
        assert_eq!(
            app.world().resource::<RuntimeLaunchConfig>().asset_mode,
            RuntimeAssetMode::Hdp
        );
        let remaining_cameras = app
            .world_mut()
            .query_filtered::<Entity, With<render::camera::WorldCamera>>()
            .iter(app.world())
            .count();
        assert_eq!(remaining_cameras, 0, "engine WorldCamera must be despawned");

        // Running idle frames after unload must keep the engine uninitialized and panic-free.
        app.update();
        app.update();
        assert!(!app.world().contains_resource::<scene::FrontendState>());

        // 3. Publish Game B with different canvas size and script; verify it boots cleanly!
        let archive_b = build_archive(
            ".{ canvasSize: (1024, 768) }",
            "log(\"game-b-booted\")\n",
        );
        publish_hdp_archive(
            app.world_mut(),
            archive_b,
            "game_b.hdp".into(),
            Some("game-b".into()),
            Some(storage_root_b.clone()),
        )
        .expect("publish Game B after unload");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.world().resource::<ScriptRuntimeState>().story().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "Game B never booted after unload_runtime_session"
            );
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(
            app.world().resource::<HirakuCanvas>().size,
            UVec2::new(1024, 768),
            "Game B must use its own canvas dimensions"
        );
        assert_eq!(
            app.world()
                .resource::<ScriptRuntimeState>()
                .current_script
                .as_deref(),
            Some("hdp://main.hdp/startup.hks")
        );
        assert!(app.world().get_entity(host_entity).is_ok());
    }
}

