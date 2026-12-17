//! Host lifecycle requests use the same session transition as story navigation.
//!
//! Restart reads saved project sources; it never owns or modifies editor drafts.
//! Compilation happens off the main thread. A failed compile leaves the running
//! story, globals, scene, input waits and pending commands untouched.
use std::path::PathBuf;
use std::sync::Arc;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::{
    HirakuCanvas, RuntimeLaunchConfig,
    audio::AudioCatalog,
    character::CharacterCatalog,
    glossary::TermCatalog,
    movie::MovieCatalog,
    render::camera::{WorldCamera, WorldCamera3d},
    scene::{
        FrontendState, PendingScriptCommands, UiFonts, frontend::PreparedFrontend,
        process_script_commands,
    },
    script::{
        navigation::{NavigationKind, NavigationRequest, NavigationReset},
        story::{RuntimeCommand, ScriptCommand, ScriptRuntimeState, StoryProgram},
    },
    storage::StorageTask,
    texture::TextureCatalog,
    vfs::{HdpVfs, PresentationSettings, VfsOverlay, VfsResource},
};

mod exit;
pub use exit::RuntimeExitSystems;
pub(crate) use exit::ExitDrain;

#[derive(Clone, Debug, Message)]
pub enum RuntimeControl {
    /// Re-read settings, catalogs, and startup script on disk and compile the project.
    /// Clears any active [`VfsOverlay`].
    RestartSavedProject,
    /// Switch a `RuntimeAssetMode::Directory` runtime to another project directory on disk,
    /// reloading settings, catalogs, canvas dimensions, and compiling its startup script.
    SwitchProject(PathBuf),
    /// Switch a `RuntimeAssetMode::Directory` runtime to another project directory on disk
    /// while also redirecting persistent storage (`saves/` and `config/`) to `storage_root`.
    SwitchProjectWithStorage {
        root: PathBuf,
        storage_root: Option<PathBuf>,
    },
    /// Reload saved catalogs and launch directly into a specific project-relative `.hks` script.
    /// Clears any active [`VfsOverlay`].
    PlayScript { path: String },
    /// Reload saved catalogs, launch directly into a project-relative `.hks` script, and
    /// fast-forward through preceding statements until reaching 1-based `line`.
    /// Clears any active [`VfsOverlay`].
    PlayScriptAtLine { path: String, line: usize },
    /// Apply an in-memory / path-redirected [`VfsOverlay`] on top of the current project root
    /// and restart the runtime (optionally launching directly into `entry_script`).
    RestartWithOverlay {
        overlay: VfsOverlay,
        entry_script: Option<String>,
    },
    /// Apply an in-memory / path-redirected [`VfsOverlay`] on top of the current project root,
    /// restart the runtime into `entry_script`, and optionally fast-forward to 1-based `target_line`.
    RestartWithOverlayAtLine {
        overlay: VfsOverlay,
        entry_script: Option<String>,
        target_line: Option<usize>,
    },
}

/// Active host-requested command-level seek target (e.g. editor "Play from Line N").
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostLineSeek {
    pub(crate) target_script: String,
    pub(crate) target_line: usize,
    pub(crate) frames_remaining: u32,
    pub(crate) seen_target_script: bool,
}

impl HostLineSeek {
    pub(crate) fn new(target_script: String, target_line: usize) -> Self {
        Self {
            target_script,
            target_line,
            frames_remaining: 1200,
            seen_target_script: false,
        }
    }
}

#[derive(Resource, Default, Clone, Debug)]
pub(crate) struct HostSeekTarget(pub(crate) Option<HostLineSeek>);

#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RuntimeExitPolicy {
    #[default]
    ExitApplication,
    NotifyHost,
}

#[derive(Message, Clone, Copy, Debug)]
pub struct RuntimeExitRequested;

pub(crate) fn request_exit(
    policy: &RuntimeExitPolicy,
    requests: &mut MessageWriter<RuntimeExitRequested>,
    application: &mut MessageWriter<AppExit>,
) {
    requests.write(RuntimeExitRequested);
    if *policy == RuntimeExitPolicy::ExitApplication {
        application.write(AppExit::Success);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RestartState {
    #[default]
    Idle,
    Compiling,
    Applying,
    Restarted,
    /// The diagnostic has been printed through the normal script diagnostic
    /// boundary and recorded in [`RuntimeControlStatus::diagnostics`].
    /// The previous runtime remains active after a compile failure.
    Failed,
}

/// Structured diagnostic reported by host compile/reload/switch requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeDiagnostic {
    pub path: String,
    pub span: Option<std::ops::Range<usize>>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub message: String,
}

#[derive(Resource, Default)]
pub struct RuntimeControlStatus {
    /// Lifecycle requests can be accepted after the engine frontend is ready.
    pub ready: bool,
    pub restart: RestartState,
    pub current_script: Option<String>,
    /// 1-based line number of the currently active/paused statement in [`Self::current_script`].
    pub current_line: Option<usize>,
    /// True while a host-requested command-level seek (`PlayScriptAtLine` / `RestartWithOverlayAtLine`)
    /// is fast-forwarding toward its target line.
    pub seeking: bool,
    /// Structured diagnostics from the most recent host compile/reload/switch attempt.
    pub diagnostics: Vec<RuntimeDiagnostic>,
    /// Human-readable error summary when [`Self::restart`] is [`RestartState::Failed`].
    pub last_error: Option<String>,
}

struct PreparedRestartData {
    path: String,
    target_line: Option<usize>,
    program: StoryProgram,
    vfs: Arc<HdpVfs>,
    frontend: PreparedFrontend,
    presentation: PresentationSettings,
    new_root: Option<PathBuf>,
    new_storage_root: Option<PathBuf>,
}

struct RestartFailure {
    rendered: String,
    diagnostics: Vec<RuntimeDiagnostic>,
}

type PreparedRestart = Result<PreparedRestartData, RestartFailure>;

#[derive(Resource, Default)]
struct RestartTask(Option<StorageTask<PreparedRestart>>);
pub(crate) fn install(app: &mut App) {
    exit::install(app);
    app.add_message::<RuntimeControl>()
        .add_message::<RuntimeExitRequested>()
        .init_resource::<RuntimeExitPolicy>()
        .init_resource::<RuntimeControlStatus>()
        .init_resource::<HostSeekTarget>()
        .init_resource::<RestartTask>()
        .add_systems(
            Update,
            process_control
                .in_set(crate::RuntimePhase::Dispatch)
                .before(process_script_commands)
                .run_if(crate::runtime_initialized),
        )
        .add_systems(Update, report_current_script
            .in_set(crate::RuntimePhase::Reconcile).before(crate::scene::update_builtin_ui_models));
}

fn compile_request(current: &HdpVfs, request: RuntimeControl) -> PreparedRestart {
    // Build in isolation. Old workers and failed restarts retain the running source snapshot.
    let (vfs, target_override, target_line, new_root, new_storage_root) = match request {
        RuntimeControl::RestartSavedProject => {
            let vfs = current.with_overlay(VfsOverlay::default());
            (vfs, None, None, None, None)
        }
        RuntimeControl::SwitchProject(root) => {
            (current.with_root(root.clone()), None, None, Some(root), None)
        }
        RuntimeControl::SwitchProjectWithStorage { root, storage_root } => {
            (current.with_root(root.clone()), None, None, Some(root), storage_root)
        }
        RuntimeControl::PlayScript { path } => {
            let vfs = current.with_overlay(VfsOverlay::default());
            (vfs, Some(path), None, None, None)
        }
        RuntimeControl::PlayScriptAtLine { path, line } => {
            let vfs = current.with_overlay(VfsOverlay::default());
            (vfs, Some(path), Some(line), None, None)
        }
        RuntimeControl::RestartWithOverlay {
            overlay,
            entry_script,
        } => {
            let vfs = current.with_overlay(overlay);
            (vfs, entry_script, None, None, None)
        }
        RuntimeControl::RestartWithOverlayAtLine {
            overlay,
            entry_script,
            target_line,
        } => {
            let vfs = current.with_overlay(overlay);
            (vfs, entry_script, target_line, None, None)
        }
    };

    let path = match target_override {
        Some(target) => vfs.resolve_path(Some(""), &target),
        None => vfs.load_startup_script_path().map_err(|error| {
            let msg = error.to_string();
            RestartFailure {
                rendered: msg.clone(),
                diagnostics: vec![RuntimeDiagnostic {
                    path: vfs.settings_path().to_string(),
                    span: None,
                    line: None,
                    column: None,
                    message: msg,
                }],
            }
        })?,
    };

    let program = crate::script::project::compile_story_program_detailed(&vfs, &path)
        .map_err(|(rendered, diagnostics)| RestartFailure {
            rendered,
            diagnostics,
        })?;

    let frontend =
        crate::scene::frontend::prepare_from_vfs_with_storage(&vfs, new_storage_root.as_deref());
    let presentation = vfs.presentation_settings().unwrap_or_default();

    Ok(PreparedRestartData {
        path,
        target_line: target_line.filter(|&l| l > 1),
        program,
        vfs: vfs.into(),
        frontend,
        presentation,
        new_root,
        new_storage_root,
    })
}

#[cfg(test)]
fn compile_restart(current: &HdpVfs) -> Result<(String, StoryProgram, Arc<HdpVfs>), String> {
    compile_request(current, RuntimeControl::RestartSavedProject)
        .map(|data| (data.path, data.program, data.vfs))
        .map_err(|err| err.rendered)
}

#[derive(SystemParam)]
struct ReloadWorldContext<'w, 's> {
    commands: Commands<'w, 's>,
    asset_server: Res<'w, AssetServer>,
    #[cfg(not(target_os = "android"))]
    dynamic_root: Option<Res<'w, crate::vfs::DynamicAssetRoot>>,
    config: Option<ResMut<'w, RuntimeLaunchConfig>>,
    canvas: Option<ResMut<'w, HirakuCanvas>>,
    images: Option<ResMut<'w, Assets<Image>>>,
    world_cameras: Query<'w, 's, (&'static mut Projection, &'static mut WorldCamera3d), With<WorldCamera>>,
    frontend_state: Option<ResMut<'w, FrontendState>>,
    models: Option<ResMut<'w, crate::ui::UiModels>>,
    dependencies: Option<ResMut<'w, crate::dependencies::ScriptDependencies>>,
    textures: Option<ResMut<'w, TextureCatalog>>,
    effects: Option<ResMut<'w, crate::effect::catalog::EffectCatalog>>,
    shaders: Option<ResMut<'w, Assets<Shader>>>,
    audio: Option<ResMut<'w, AudioCatalog>>,
    movies: Option<ResMut<'w, MovieCatalog>>,
    terms: Option<ResMut<'w, TermCatalog>>,
    characters: Option<ResMut<'w, CharacterCatalog>>,
    localization: Option<ResMut<'w, crate::localization::Localization>>,
    user_settings: Option<ResMut<'w, crate::storage::UserSettings>>,
    rendering: Option<ResMut<'w, crate::RenderingSettings>>,
    printer: Option<ResMut<'w, crate::vfs::settings::PrinterSettings>>,
    ui_fonts: Option<ResMut<'w, UiFonts>>,
}

#[allow(clippy::too_many_arguments)]
fn process_control(
    mut requests: MessageReader<RuntimeControl>,
    mut vfs: ResMut<VfsResource>,
    mut task: ResMut<RestartTask>,
    mut status: ResMut<RuntimeControlStatus>,
    mut host_seek: ResMut<HostSeekTarget>,
    mut queue: ResMut<PendingScriptCommands>,
    mut redraw: crate::redraw::Redraw,
    exit: Option<Res<ExitDrain>>,
    mut reload: ReloadWorldContext,
) {
    if exit.as_ref().is_some_and(|exit| exit.is_pending()) {
        requests.clear();
        task.0 = None;
        return;
    }
    // Multiple requests during the same compile coalesce; keep the latest request when idle.
    if let Some(request) = requests.read().cloned().last()
        && task.0.is_none()
    {
        let vfs = vfs.0.clone();
        task.0 = Some(StorageTask::spawn(async move {
            Ok(compile_request(&vfs, request))
        }));
        status.restart = RestartState::Compiling;
        status.last_error = None;
    }
    let Some(running) = task.0.as_mut() else {
        return;
    };
    if !hiraku_storage::has_runtime_waker() {
        redraw.request();
    }
    let Some(outer) = running.take() else {
        return;
    };
    task.0 = None;
    let result = match outer {
        Ok(inner) => inner,
        Err(err) => Err(RestartFailure {
            rendered: err.clone(),
            diagnostics: vec![RuntimeDiagnostic {
                path: String::new(),
                span: None,
                line: None,
                column: None,
                message: err,
            }],
        }),
    };
    if let Some(world_data) =
        apply_compilation(result, &mut vfs, &mut queue, &mut status, &mut host_seek)
    {
        apply_reloaded_world(world_data, &mut reload, &mut status);
    }
}

struct ReloadedWorldData {
    frontend: PreparedFrontend,
    presentation: PresentationSettings,
    new_root: Option<PathBuf>,
    new_storage_root: Option<PathBuf>,
    new_overlay: Arc<VfsOverlay>,
}

fn apply_compilation(
    result: PreparedRestart,
    vfs: &mut VfsResource,
    queue: &mut PendingScriptCommands,
    status: &mut RuntimeControlStatus,
    host_seek: &mut HostSeekTarget,
) -> Option<ReloadedWorldData> {
    match result {
        Ok(prepared) => {
            let new_overlay = prepared.vfs.overlay();
            vfs.0 = prepared.vfs;
            queue.clear();
            host_seek.0 = prepared
                .target_line
                .filter(|&line| line > 1)
                .map(|line| HostLineSeek::new(prepared.path.clone(), line));
            status.seeking = host_seek.0.is_some();
            queue.enqueue_host(ScriptCommand::Runtime(RuntimeCommand::Navigate {
                request: NavigationRequest {
                    path: prepared.path,
                    kind: NavigationKind::Goto,
                    reset: NavigationReset::Session,
                    // A development restart uses normal on-demand asset
                    // loading; immutable archive manifests can be out of date.
                    preload: Some(false),
                    // Already root-relative, never relative to the story that
                    // happened to be playing when Restart was clicked.
                    origin: Some(String::new()),
                },
                program: Some(Box::new(prepared.program)),
            }));
            status.restart = RestartState::Applying;
            status.diagnostics.clear();
            status.last_error = None;
            Some(ReloadedWorldData {
                frontend: prepared.frontend,
                presentation: prepared.presentation,
                new_root: prepared.new_root,
                new_storage_root: prepared.new_storage_root,
                new_overlay,
            })
        }
        Err(failure) => {
            status.restart = RestartState::Failed;
            status.diagnostics = failure.diagnostics;
            status.last_error = Some(failure.rendered.clone());
            crate::script::emit_script_diagnostic(
                "failed to restart saved project:",
                &failure.rendered,
            );
            None
        }
    }
}

fn apply_reloaded_world(
    data: ReloadedWorldData,
    ctx: &mut ReloadWorldContext,
    status: &mut RuntimeControlStatus,
) {
    let ReloadedWorldData {
        frontend: mut prepared,
        presentation,
        new_root,
        new_storage_root,
        new_overlay,
    } = data;

    #[cfg(not(target_os = "android"))]
    if let Some(dynamic) = &ctx.dynamic_root {
        dynamic.set_overlay(new_overlay);
    }
    #[cfg(target_os = "android")]
    let _ = new_overlay;
    let switched_project = new_root.is_some();
    if let Some(root) = new_root {
        #[cfg(not(target_os = "android"))]
        if let Some(dynamic) = &ctx.dynamic_root {
            dynamic.set(root.clone());
        }
        if let Some(config) = ctx.config.as_deref_mut() {
            config.asset_root = root.to_string_lossy().into_owned();
        }
    }
    if let Some(storage_root) = new_storage_root {
        let _ = std::fs::create_dir_all(&storage_root);
        crate::storage::set_storage_base_path(Some(storage_root.clone()));
        let namespace = if let Some(config) = ctx.config.as_deref_mut() {
            config.storage_root = Some(storage_root);
            config.storage_namespace.clone()
        } else {
            "hiraku".to_string()
        };
        crate::storage::initialize_runtime_storage_for_namespace(&namespace);
        if let Err(error) = crate::storage::profile::warm() {
            prepared
                .diagnostics
                .push(("failed to prepare profile document", error.to_string()));
        }
    }

    for (label, message) in prepared.diagnostics {
        crate::script::emit_script_diagnostic(label, &message);
        status.diagnostics.push(RuntimeDiagnostic {
            path: String::new(),
            span: None,
            line: None,
            column: None,
            message: format!("{label}: {message}"),
        });
    }

    let next_revision = ctx
        .localization
        .as_deref()
        .map_or(1, |current| current.revision.wrapping_add(1).max(1));
    prepared.localization.revision = next_revision;

    let mut next_settings = prepared.settings;
    if let Some(user_settings) = ctx.user_settings.as_deref_mut() {
        next_settings.display_available = user_settings.display_available;
        next_settings.touch_available = user_settings.touch_available;
        next_settings.speech_available = user_settings.speech_available;
        next_settings.host_display = user_settings.host_display;
        *user_settings = next_settings.clone();
    }

    if let Some(frontend) = ctx.frontend_state.as_deref_mut() {
        frontend.startup_script = prepared.startup;
        frontend.notice = None;
    }
    if let Some(models) = ctx.models.as_deref_mut() {
        models.set_preferences(&next_settings);
        models.set_localization(prepared.localization.clone());
        models.set_voice_characters(prepared.audio.voice_characters());
    }
    if let Some(deps) = ctx.dependencies.as_deref_mut() {
        deps.finish();
        let cpu_sources = prepared
            .characters
            .characters
            .values()
            .flat_map(|character| &character.parts)
            .filter(|part| part.pack_source)
            .map(|part| part.path.clone())
            .collect();
        deps.set_cpu_sources(cpu_sources);
    }

    let font_handles: Vec<Handle<Font>> = prepared
        .fonts
        .into_iter()
        .map(|path| {
            let handle = ctx.asset_server.load(path.clone());
            if switched_project {
                ctx.asset_server.reload(path);
            }
            handle
        })
        .collect();
    let new_fonts = UiFonts {
        regular: font_handles.first().cloned().unwrap_or_default(),
        _fonts: font_handles,
    };
    if let Some(ui_fonts) = ctx.ui_fonts.as_deref_mut() {
        *ui_fonts = new_fonts;
    } else {
        ctx.commands.insert_resource(new_fonts);
    }

    if let Some(textures) = ctx.textures.as_deref_mut() {
        *textures = prepared.textures;
    }
    if let Some(shaders) = ctx.shaders.as_deref_mut() {
        prepared.effects.register_shaders(shaders);
    }
    if let Some(effects) = ctx.effects.as_deref_mut() {
        *effects = prepared.effects;
    } else {
        ctx.commands.insert_resource(prepared.effects);
    }
    if let Some(audio) = ctx.audio.as_deref_mut() {
        *audio = prepared.audio;
    }
    if let Some(movies) = ctx.movies.as_deref_mut() {
        *movies = prepared.movies;
    }
    if let Some(terms) = ctx.terms.as_deref_mut() {
        *terms = prepared.terms;
    }
    if let Some(characters) = ctx.characters.as_deref_mut() {
        *characters = prepared.characters;
    }
    if let Some(localization) = ctx.localization.as_deref_mut() {
        *localization = prepared.localization;
    }
    if let Some(printer) = ctx.printer.as_deref_mut() {
        *printer = prepared.printer;
    }

    if let Some(rendering) = ctx.rendering.as_deref_mut() {
        *rendering = presentation.rendering;
    } else {
        ctx.commands.insert_resource(presentation.rendering);
    }
    if presentation.keyboard_focus {
        ctx.commands.insert_resource(crate::input::HirakuKeyboardFocus);
    }
    if let Some(navigation) = presentation.gamepad_navigation {
        ctx.commands.insert_resource(navigation);
    }
    if let Some([width, height]) = presentation.canvas_size
        && let (Some(canvas), Some(config), Some(images)) = (
            ctx.canvas.as_deref_mut(),
            ctx.config.as_deref_mut(),
            ctx.images.as_deref_mut(),
        )
    {
        crate::render::camera::resize_stage_canvas(
            UVec2::new(width, height),
            canvas,
            config,
            images,
            &mut ctx.world_cameras,
        );
    }
}

fn report_current_script(
    runtime: Res<ScriptRuntimeState>,
    frontend: Option<Res<crate::scene::FrontendState>>,
    host_seek: Option<Res<HostSeekTarget>>,
    mut status: ResMut<RuntimeControlStatus>,
) {
    if status.ready != frontend.is_some() {
        status.ready = frontend.is_some();
    }
    if status.current_script != runtime.current_script {
        status.current_script.clone_from(&runtime.current_script);
    }
    let line = runtime.story().and_then(|story| story.current_line());
    if status.current_line != line {
        status.current_line = line;
    }
    let seeking = host_seek.as_deref().is_some_and(|h| h.0.is_some());
    if status.seeking != seeking {
        status.seeking = seeking;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_exit_notifies_the_host_without_terminating_its_application() {
        fn emit(
            policy: Res<RuntimeExitPolicy>,
            mut requests: MessageWriter<RuntimeExitRequested>,
            mut exit: MessageWriter<AppExit>,
        ) {
            request_exit(&policy, &mut requests, &mut exit);
        }
        for policy in [
            RuntimeExitPolicy::ExitApplication,
            RuntimeExitPolicy::NotifyHost,
        ] {
            let mut app = App::new();
            app.insert_resource(policy)
                .add_message::<RuntimeExitRequested>()
                .add_message::<AppExit>()
                .add_systems(Update, emit);
            app.update();
            let mut requests = bevy::ecs::message::MessageCursor::<RuntimeExitRequested>::default();
            assert_eq!(
                requests
                    .read(app.world().resource::<Messages<RuntimeExitRequested>>())
                    .count(),
                1
            );
            let mut exits = bevy::ecs::message::MessageCursor::<AppExit>::default();
            assert_eq!(
                exits
                    .read(app.world().resource::<Messages<AppExit>>())
                    .count(),
                usize::from(policy == RuntimeExitPolicy::ExitApplication)
            );
        }
    }

    #[test]
    fn failed_restart_preserves_pending_game_commands() {
        let mut queue = PendingScriptCommands::default();
        queue.enqueue(ScriptCommand::Runtime(RuntimeCommand::Log("keep".into())));
        let before = format!("{queue:?}");
        let mut status = RuntimeControlStatus::default();
        let mut host_seek = HostSeekTarget::default();
        apply_compilation(
            Err(RestartFailure {
                rendered: "synthetic compile error".into(),
                diagnostics: vec![RuntimeDiagnostic {
                    path: "startup.hks".into(),
                    span: Some(0..3),
                    line: Some(1),
                    column: Some(1),
                    message: "synthetic compile error".into(),
                }],
            }),
            &mut VfsResource(HdpVfs::new("unused").into()),
            &mut queue,
            &mut status,
            &mut host_seek,
        );
        assert_eq!(status.restart, RestartState::Failed);
        assert_eq!(status.diagnostics.len(), 1);
        assert_eq!(status.diagnostics[0].path, "startup.hks");
        assert_eq!(status.diagnostics[0].line, Some(1));
        assert_eq!(format!("{queue:?}"), before);
    }

    #[test]
    fn restart_target_is_root_relative_not_relative_to_the_current_scene() {
        let vfs = HdpVfs::new_with_config("unused", "settings.hson", "startup.hks");
        assert_eq!(vfs.resolve_path(Some(""), "startup.hks"), "startup.hks");
        assert_eq!(
            vfs.resolve_path(Some(""), "scripts/entry.hks"),
            "scripts/entry.hks"
        );
    }

    #[test]
    fn reported_path_only_marks_the_resource_changed_when_it_changes() {
        let mut app = App::new();
        app.init_resource::<ScriptRuntimeState>()
            .init_resource::<RuntimeControlStatus>()
            .add_systems(Update, report_current_script);
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .current_script = Some("alice.hks".into());
        app.update();
        assert_eq!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .current_script
                .as_deref(),
            Some("alice.hks")
        );
        app.update();
        assert!(!app.world().is_resource_changed::<RuntimeControlStatus>());
    }

    #[test]
    fn restart_compiles_updated_saved_sources_instead_of_reusing_a_linked_program() {
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root =
            Fixture(std::env::temp_dir().join(format!("hiraku-restart-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir(&root.0).expect("create isolated fixture");
        let source = root.0.join("startup.hks");
        let vfs = HdpVfs::new_with_config(&root.0, "settings.hson", "startup.hks");
        for message in ["alice", "bob"] {
            std::fs::write(&source, format!("log(\"{message}\")")).expect("write synthetic source");
            let (path, program, _) = compile_restart(&vfs).expect("compile saved source");
            assert_eq!(path, "startup.hks");
            let mut story = crate::script::story::StoryRuntime::new(program).expect("link source");
            assert!(matches!(story.step().expect("execute source"),
                Some(crate::script::story::StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(value)))
                    if value == message));
        }
        std::fs::write(&source, "let broken =").expect("write incomplete source");
        let failed = compile_request(&vfs, RuntimeControl::RestartSavedProject);
        let err = failed.err().expect("broken source must fail");
        assert!(
            !err.diagnostics.is_empty(),
            "failed restart must expose structured diagnostics"
        );
        assert_eq!(err.diagnostics[0].path, "startup.hks");
        assert!(err.diagnostics[0].line.is_some());
    }

    #[test]
    fn switch_project_and_play_script_compile_isolated_roots_and_targets() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root_a = Fixture(std::env::temp_dir().join(format!("hiraku-sw-a-{}", uuid::Uuid::new_v4())));
        let root_b = Fixture(std::env::temp_dir().join(format!("hiraku-sw-b-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(root_b.0.join("scripts")).expect("create fixture b");
        std::fs::create_dir_all(&root_a.0).expect("create fixture a");
        std::fs::write(root_a.0.join("startup.hks"), "log(\"from-a\")\n").unwrap();
        std::fs::write(
            root_b.0.join("settings.hson"),
            ".{ startup: \"boot.hks\", canvasSize: (2560, 1440) }\n",
        )
        .unwrap();
        std::fs::write(root_b.0.join("boot.hks"), "log(\"from-b-boot\")\n").unwrap();
        std::fs::write(root_b.0.join("scripts/scene.hks"), "log(\"from-b-scene\")\n").unwrap();

        let vfs_a = HdpVfs::new_with_config(&root_a.0, "settings.hson", "startup.hks");
        let temp_b = root_b.0.join("temp");
        let switched = compile_request(
            &vfs_a,
            RuntimeControl::SwitchProjectWithStorage {
                root: root_b.0.clone(),
                storage_root: Some(temp_b.clone()),
            },
        )
        .ok()
        .expect("switch project compile");
        assert_eq!(switched.path, "boot.hks");
        assert_eq!(switched.presentation.canvas_size, Some([2560, 1440]));
        assert_eq!(switched.new_root.as_deref(), Some(root_b.0.as_path()));
        assert_eq!(switched.new_storage_root.as_deref(), Some(temp_b.as_path()));
        let launch_cfg = RuntimeLaunchConfig::directory(root_b.0.to_string_lossy().into_owned())
            .with_storage_root(&temp_b);
        assert_eq!(launch_cfg.storage_root.as_deref(), Some(temp_b.as_path()));

        let direct = compile_request(
            &switched.vfs,
            RuntimeControl::PlayScript {
                path: "scripts/scene.hks".into(),
            },
        )
        .ok()
        .expect("play specific script");
        assert_eq!(direct.path, "scripts/scene.hks");
        let mut story = crate::script::story::StoryRuntime::new(direct.program).expect("link scene");
        assert!(matches!(
            story.step().expect("step scene"),
            Some(crate::script::story::StoryRuntimeEvent::Effect(
                crate::script::capabilities::StoryEffect::Log(msg)
            )) if msg == "from-b-scene"
        ));
    }

    #[test]
    fn restart_with_overlay_supports_virtual_files_redirects_and_deletions() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Fixture(std::env::temp_dir().join(format!("hiraku-ov-{}", uuid::Uuid::new_v4())));
        let ext_dir = Fixture(std::env::temp_dir().join(format!("hiraku-ov-ext-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(&root.0).unwrap();
        std::fs::create_dir_all(&ext_dir.0).unwrap();
        std::fs::write(root.0.join("startup.hks"), "log(\"disk-startup\")\n").unwrap();
        std::fs::write(root.0.join("obsolete.hks"), "log(\"obsolete\")\n").unwrap();
        let redirected_file = ext_dir.0.join("draft_redirect.hks");
        std::fs::write(&redirected_file, "log(\"from-redirect\")\n").unwrap();

        let vfs = HdpVfs::new_with_config(&root.0, "settings.hson", "startup.hks");
        let mut overlay = VfsOverlay::default();
        overlay.insert_text("scripts/new_folder/scene_1.hks", "log(\"from-virtual\")\n");
        overlay.redirect_file("scripts/redirected.hks", redirected_file);
        overlay.hide_path("obsolete.hks");

        // 1. Run a virtual script in a brand-new folder that does not exist on disk.
        let virtual_run = compile_request(
            &vfs,
            RuntimeControl::RestartWithOverlay {
                overlay: overlay.clone(),
                entry_script: Some("scripts/new_folder/scene_1.hks".into()),
            },
        )
        .ok()
        .expect("virtual overlay script should compile");
        assert!(!virtual_run.vfs.exists("obsolete.hks"));
        let mut story =
            crate::script::story::StoryRuntime::new(virtual_run.program).expect("link virtual");
        assert!(matches!(
            story.step().expect("step virtual"),
            Some(crate::script::story::StoryRuntimeEvent::Effect(
                crate::script::capabilities::StoryEffect::Log(msg)
            )) if msg == "from-virtual"
        ));

        // 2. Run a file-redirected script stored outside the project root.
        let redir_run = compile_request(
            &vfs,
            RuntimeControl::RestartWithOverlay {
                overlay,
                entry_script: Some("scripts/redirected.hks".into()),
            },
        )
        .ok()
        .expect("redirected overlay script should compile");
        let mut story =
            crate::script::story::StoryRuntime::new(redir_run.program).expect("link redirect");
        assert!(matches!(
            story.step().expect("step redirect"),
            Some(crate::script::story::StoryRuntimeEvent::Effect(
                crate::script::capabilities::StoryEffect::Log(msg)
            )) if msg == "from-redirect"
        ));
    }

    #[test]
    fn play_script_at_line_arms_host_seek_target_and_clears_for_line_one() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Fixture(std::env::temp_dir().join(format!(
            "hiraku-seek-line-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir_all(&root.0).unwrap();
        std::fs::write(
            root.0.join("scene.hks"),
            "\"Line 1\"\n\"Line 2\"\n\"Line 3\"\n",
        )
        .unwrap();
        let vfs = HdpVfs::new_with_config(&root.0, "settings.hson", "scene.hks");
        let mut vfs_res = VfsResource(vfs.clone().into());
        let mut queue = PendingScriptCommands::default();
        let mut status = RuntimeControlStatus::default();
        let mut host_seek = HostSeekTarget::default();

        let prepared = compile_request(
            &vfs,
            RuntimeControl::PlayScriptAtLine {
                path: "scene.hks".into(),
                line: 3,
            },
        );
        assert!(apply_compilation(prepared, &mut vfs_res, &mut queue, &mut status, &mut host_seek).is_some());
        let seek = host_seek.0.as_ref().expect("host seek should be armed for line 3");
        assert_eq!(seek.target_script, "scene.hks");
        assert_eq!(seek.target_line, 3);

        let prepared_line_1 = compile_request(
            &vfs,
            RuntimeControl::PlayScriptAtLine {
                path: "scene.hks".into(),
                line: 1,
            },
        );
        assert!(apply_compilation(prepared_line_1, &mut vfs_res, &mut queue, &mut status, &mut host_seek).is_some());
        assert!(host_seek.0.is_none(), "line 1 should not arm fast-forward seek");
    }

    #[test]
    fn switch_project_with_storage_loads_target_user_settings_and_localization() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root_a = Fixture(std::env::temp_dir().join(format!("hiraku-lang-a-{}", uuid::Uuid::new_v4())));
        let root_b = Fixture(std::env::temp_dir().join(format!("hiraku-lang-b-{}", uuid::Uuid::new_v4())));
        let temp_a = root_a.0.join("temp");
        let temp_b = root_b.0.join("temp");
        std::fs::create_dir_all(temp_a.join("config")).unwrap();
        std::fs::create_dir_all(temp_b.join("config")).unwrap();
        std::fs::write(root_a.0.join("startup.hks"), "log(\"standby\")\n").unwrap();
        std::fs::write(temp_a.join("config/hiraku.hson"), ".{ language: null, bgmVolume: 1.0 }\n").unwrap();

        std::fs::write(
            root_b.0.join("settings.hson"),
            ".{ startup: \"boot.hks\", localization: .{ original: \"ja\", languages: [.{ id: \"ja\", name: \"日本語\" }, .{ id: \"zh-CN\", name: \"简体中文\" }] }, userPreferences: .{ bgmVolume: 0.4 } }\n",
        )
        .unwrap();
        std::fs::write(root_b.0.join("boot.hks"), "log(\"target\")\n").unwrap();
        std::fs::write(root_b.0.join("localization.csv"), "id,original,zh-CN\ngreeting,こんにちは,你好\n").unwrap();
        std::fs::write(temp_b.join("config/hiraku.hson"), ".{ language: \"zh-CN\" }\n").unwrap();

        let previous_storage = crate::storage::storage_base_path();
        crate::storage::set_storage_base_path(Some(temp_a.clone()));

        let vfs_a = HdpVfs::new_with_config(&root_a.0, "settings.hson", "startup.hks");
        let switched = compile_request(
            &vfs_a,
            RuntimeControl::SwitchProjectWithStorage {
                root: root_b.0.clone(),
                storage_root: Some(temp_b.clone()),
            },
        )
        .ok()
        .expect("switch project with storage should compile");

        assert_eq!(switched.frontend.settings.language.as_deref(), Some("zh-CN"));
        assert!((switched.frontend.settings.bgm_volume - 0.4).abs() < 1e-6);
        assert_eq!(switched.frontend.localization.language(), "zh-CN");
        assert_eq!(switched.frontend.localization.translate(Some("greeting"), "こんにちは"), "你好");

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<crate::localization::Localization>()
            .insert_resource(crate::storage::UserSettings {
                display_available: true,
                speech_available: true,
                language: None,
                ..Default::default()
            })
            .insert_resource(RuntimeControlStatus::default());

        let world_data = ReloadedWorldData {
            frontend: switched.frontend,
            presentation: switched.presentation,
            new_root: switched.new_root,
            new_storage_root: switched.new_storage_root,
            new_overlay: switched.vfs.overlay(),
        };
        let mut system_state =
            bevy::ecs::system::SystemState::<(ReloadWorldContext, ResMut<RuntimeControlStatus>)>::new(
                app.world_mut(),
            );
        {
            let (mut ctx, mut status) = system_state
                .get_mut(app.world_mut())
                .expect("reload world system params");
            apply_reloaded_world(world_data, &mut ctx, &mut status);
        }
        system_state.apply(app.world_mut());

        let settings = app.world().resource::<crate::storage::UserSettings>();
        assert_eq!(settings.language.as_deref(), Some("zh-CN"));
        assert!((settings.bgm_volume - 0.4).abs() < 1e-6);
        assert!(settings.display_available, "transient host capability must be preserved");
        assert!(settings.speech_available, "transient host capability must be preserved");

        let localization = app.world().resource::<crate::localization::Localization>();
        assert_eq!(localization.language(), "zh-CN");
        assert!(localization.revision >= 1);

        crate::storage::set_storage_base_path(Some(previous_storage));
    }
}
