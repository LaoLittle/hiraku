use crate::effect::catalog::{EffectCatalog, load_effect_catalog};
use crate::scene::{AppExit, AudioCatalog, CharacterCatalog, FrontendState, MovieCatalog, TermCatalog, TextureCatalog, UiFonts, UiStyle, UserSettings, VfsResource, load_audio_catalog, load_character_catalog, load_movie_catalog, load_term_catalog, read_user_settings};
use bevy::prelude::*;
use crate::storage::StorageTask;

#[derive(Resource, Default)]
pub(crate) enum FrontendPreparation {
    #[default]
    Idle,
    Loading(StorageTask<PreparedFrontend>),
    Ready(PreparedFrontend),
    Consumed,
    Failed,
}

pub(crate) struct PreparedFrontend {
    pub(crate) textures: TextureCatalog,
    pub(crate) effects: EffectCatalog,
    pub(crate) audio: AudioCatalog,
    pub(crate) movies: MovieCatalog,
    pub(crate) terms: TermCatalog,
    pub(crate) characters: CharacterCatalog,
    pub(crate) fonts: Vec<String>,
    pub(crate) startup: String,
    pub(crate) settings: UserSettings,
    pub(crate) printer: crate::vfs::settings::PrinterSettings,
    pub(crate) localization: crate::localization::Localization,
    pub(crate) diagnostics: Vec<(&'static str, String)>,
}

fn recover<T: Default>(
    result: Result<T, impl std::fmt::Display>,
    label: &'static str,
    diagnostics: &mut Vec<(&'static str, String)>,
) -> T {
    match result {
        Ok(value) => value,
        Err(error) => {
            diagnostics.push((label, error.to_string()));
            T::default()
        }
    }
}

pub(crate) fn prepare_from_vfs(vfs: &crate::vfs::HdpVfs) -> PreparedFrontend {
    prepare_from_vfs_with_storage(vfs, None)
}

pub(crate) fn prepare_from_vfs_with_storage(
    vfs: &crate::vfs::HdpVfs,
    storage_root: Option<&std::path::Path>,
) -> PreparedFrontend {
    let mut diagnostics = Vec::new();
    let mut textures = recover(crate::texture::load_texture_catalog(vfs), "failed to load texture catalog", &mut diagnostics);
    let effects = recover(load_effect_catalog(vfs), "failed to load effect catalog", &mut diagnostics);
    let audio = recover(load_audio_catalog(vfs), "failed to load audio catalog", &mut diagnostics);
    let mut movies = recover(load_movie_catalog(vfs), "failed to load movie catalog", &mut diagnostics);
    let terms = recover(load_term_catalog(vfs), "failed to load glossary", &mut diagnostics);
    let startup = recover(vfs.load_startup_script_path(), "failed to resolve startup script", &mut diagnostics);
    let defaults = recover(vfs.user_preferences(), "failed to read project preferences", &mut diagnostics);
    let settings = recover(
        match storage_root {
            Some(root) => crate::storage::read_user_settings_at(root, defaults),
            None => read_user_settings(defaults),
        },
        "failed to read user settings",
        &mut diagnostics,
    );
    let printer = recover(vfs.printer_settings(), "failed to read printer settings", &mut diagnostics);
    let fonts = recover(vfs.load_font_paths(), "failed to enumerate fonts directory:", &mut diagnostics);
    let characters = recover(load_character_catalog(vfs), "failed to load character catalog", &mut diagnostics);
    // When `storage_root` is `None` (normal startup and same-project restarts),
    // `ACTIVE_STORAGE_BASE` is already configured so we warm the profile cache
    // here unconditionally. Project switches pass `Some(root)` on a background
    // compile thread before `ACTIVE_STORAGE_BASE` switches; `apply_reloaded_world`
    // and `rollback_failed_switch` warm the profile right after switching roots.
    if storage_root.is_none()
        && let Err(error) = crate::storage::profile::warm()
    {
        diagnostics.push(("failed to prepare profile document", error.to_string()));
    }
    let localization = recover(crate::localization::Localization::load(vfs, settings.language.as_deref(), settings.secondary_language.as_deref()), "failed to load localization", &mut diagnostics);
    let chain = localization.chain();
    textures.set_languages(&chain);
    movies.set_languages(&chain);
    PreparedFrontend { textures, effects, audio, movies, terms, characters, fonts, startup, settings, printer, localization, diagnostics }
}

fn prepare(vfs: VfsResource) -> PreparedFrontend {
    prepare_from_vfs(&vfs.0)
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<FrontendPreparation>().add_systems(
        Update,
        prepare_frontend
            .after(crate::prepare_project_canvas)
            .before(setup_frontend)
            .run_if(crate::runtime_content_ready)
            .run_if(crate::project_canvas_ready)
            .run_if(crate::storage::storage_ready)
            .run_if(crate::runtime_not_initialized),
    );
}

pub(crate) fn ready(preparation: Res<FrontendPreparation>) -> bool {
    matches!(*preparation, FrontendPreparation::Ready(_))
}

fn prepare_frontend(
    mut preparation: ResMut<FrontendPreparation>,
    vfs: Res<VfsResource>,
    exit: Option<Res<crate::runtime_control::ExitDrain>>,
    mut exits: MessageWriter<AppExit>,
    mut redraw: crate::redraw::Redraw,
) {
    if exit.is_some_and(|exit| exit.is_pending()) {
        *preparation = FrontendPreparation::Failed;
        return;
    }
    match &mut *preparation {
        FrontendPreparation::Idle => {
            let vfs = vfs.clone();
            *preparation = FrontendPreparation::Loading(StorageTask::spawn(async move {
                // Web volumes holding the catalog arrive once; later switches stay synchronous.
                let fetched = vfs.0.await_catalog_volumes().await;
                let mut prepared = prepare(vfs);
                if let Err(error) = fetched {
                    prepared.diagnostics.push(("failed to fetch localization catalog", error));
                }
                Ok(prepared)
            }));
            if !hiraku_storage::has_runtime_waker() { redraw.request(); }
        }
        FrontendPreparation::Loading(task) => {
            if let Some(result) = task.take() {
                *preparation = match result {
                    Ok(prepared) => FrontendPreparation::Ready(prepared),
                    Err(error) => {
                        crate::script::emit_script_diagnostic("frontend preparation failed", &error);
                        exits.write(AppExit::error());
                        FrontendPreparation::Failed
                    }
                };
                redraw.request();
            } else if !hiraku_storage::has_runtime_waker() {
                redraw.request();
            }
        }
        _ => {}
    }
}

pub(crate) fn setup_frontend(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut shaders: ResMut<Assets<Shader>>,
    mut models: ResMut<crate::ui::UiModels>,
    mut preparation: ResMut<FrontendPreparation>,
    mut redraw: crate::redraw::Redraw,
) {
    let FrontendPreparation::Ready(mut prepared) = std::mem::replace(&mut *preparation, FrontendPreparation::Consumed) else {
        unreachable!("frontend setup requires completed preparation");
    };
    prepared.effects.register_shaders(&mut shaders);
    for (label, message) in prepared.diagnostics {
        crate::script::emit_script_diagnostic(label, &message);
    }
    let mut frontend = FrontendState { startup_script: prepared.startup, runtime_started: true, ..default() };
    if frontend.startup_script.is_empty() {
        frontend.notice = Some("startup.hks not found. Fix settings.hson before starting.".to_string());
    }
    models.set_localization(prepared.localization.clone());
    models.set_voice_characters(prepared.audio.voice_characters());
    commands.insert_resource(prepared.localization);
    commands.insert_resource(UiFonts {
        regular: prepared.fonts.first().map(|path| asset_server.load(path.clone())).unwrap_or_default(),
        _fonts: prepared.fonts.into_iter().map(|path| asset_server.load(path)).collect(),
    });
    commands.insert_resource(UiStyle::default());
    let cpu_sources = prepared.characters.characters.values().flat_map(|character| &character.parts)
        .filter(|part| part.pack_source).map(|part| part.path.clone()).collect();
    commands.queue(move |world: &mut World| {
        world.resource_mut::<crate::dependencies::ScriptDependencies>().set_cpu_sources(cpu_sources);
    });
    commands.insert_resource(prepared.textures);
    commands.insert_resource(prepared.effects);
    commands.insert_resource(prepared.audio);
    commands.insert_resource(prepared.movies);
    commands.insert_resource(prepared.terms);
    commands.insert_resource(prepared.characters);
    commands.insert_resource(prepared.settings);
    commands.insert_resource(prepared.printer);
    commands.insert_resource(frontend);
    redraw.request();
}

