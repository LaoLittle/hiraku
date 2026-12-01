//! Windowless UI side of the opt-in directory walkthrough. There is deliberately no
//! input system, script response producer, or fallback construction of a missing root.
use super::*;
use crate::{glossary::TermCatalog, scene::{RuntimeMenuButton, UiFonts, UiStyle, screen_ui}, ui::{OverlayUiState, ScreenUiButton, ScreenUiState}};
use std::time::{Duration, Instant};

#[derive(Resource, Default)]
struct RestoredWait(Option<DialogueCommand>);

fn prepare(mut pending: ResMut<PendingScriptCommands>, mut runtime: ResMut<ScriptRuntimeState>, mut redraw: crate::redraw::Redraw) {
    let _activities = pending.prepare_front_ui(&mut runtime, &mut redraw, |_| false);
}

#[allow(clippy::too_many_arguments)]
fn dispatch(mut commands: Commands, mut pending: ResMut<PendingScriptCommands>, assets: Res<AssetServer>, images: Res<Assets<Image>>,
    fonts: Res<UiFonts>, style: Res<UiStyle>, mut screens: ResMut<ScreenUiState>, mut overlays: ResMut<OverlayUiState>,
    canvas: Res<crate::HirakuCanvas>, mut preview: ResMut<crate::scene::save_preview::SavePreview>, mut scene: ResMut<SceneSharedState>, mut wait: ResMut<RestoredWait>) {
    while pending.items.front().is_some_and(|q| matches!(q.command, QueuedSceneCommand::Script(_))) {
        let QueuedSceneCommand::Script(command) = pending.dispatch_next().unwrap().command else { unreachable!() };
        match command {
            ScriptCommand::Ui(command) => dispatch_ui_command(command, &mut commands, &assets, &images, &fonts, &style,
                &mut screens, &mut overlays, &canvas, &mut preview, &mut scene),
            ScriptCommand::Dialogue(cmd @ DialogueCommand::AwaitAdvance { .. }) => assert!(wait.0.replace(cmd).is_none(), "duplicate restored wait"),
            // Reissued presentation operations may accompany an unanswered wait. Do not
            // answer them, the foreground, or any UI on behalf of the restored story.
            ScriptCommand::Dialogue(other) => panic!("restore emitted a new dialogue command before input: {other:?}"),
            _ => (),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_wait(mut wait: ResMut<RestoredWait>, mut commands: Commands, mut dialogue: ResMut<DialogueState>,
    mut history: ResMut<DialogueHistoryState>, mut scene: ResMut<SceneSharedState>, mut animations: ResMut<AnimationState>,
    mut root: Query<&mut Visibility, (With<DialogueRoot>, Without<HintText>)>,
    mut speaker: Query<&mut Text, (With<SpeakerText>, Without<LineText>)>,
    mut line: Query<&mut Text, (With<LineText>, Without<SpeakerText>)>,
    line_entity: Query<Entity, (With<LineText>, Without<SpeakerText>)>, fonts: Res<UiFonts>, style: Res<UiStyle>) {
    if let Some(command) = wait.0.take() {
        dispatch_dialogue_command(command, &mut commands, &mut dialogue, &mut history, &mut scene, &mut animations,
            &mut root, &mut speaker, &mut line, &line_entity, &fonts, &style);
    }
}

fn visible(world: &World, entity: Entity) -> bool {
    world.get::<Visibility>(entity) != Some(&Visibility::Hidden)
        && !world.get::<Node>(entity).is_some_and(|n| n.display == Display::None)
}

// Read only display components below the active ECS root, never the story snapshot,
// rich-text source, HKS model or a hidden hover/pressed copy of a control.
fn text_under(world: &World, entity: Entity, out: &mut String) {
    if !visible(world, entity) { return; }
    if let Some(text) = world.get::<Text>(entity) { out.push_str(&text.0); }
    if let Some(text) = world.get::<TextSpan>(entity) { out.push_str(&text.0); }
    if let Some(nodes) = world.get::<Children>(entity) { for child in nodes.iter() { text_under(world, child, out); } }
}

fn image_under(world: &World, entity: Entity, image: &str) -> bool {
    visible(world, entity) && (world.get::<ImageNode>(entity).is_some_and(|n| n.image.path().is_some_and(|p| p.to_string() == image)
        && world.resource::<Assets<Image>>().contains(&n.image))
        || world.get::<Children>(entity).is_some_and(|c| c.iter().any(|child| image_under(world, child, image))))
}

fn visible_in(world: &World, mut entity: Entity, root: Entity) -> bool {
    loop {
        if !visible(world, entity) { return false; }
        if entity == root { return true; }
        let Some(parent) = world.get::<ChildOf>(entity) else { return false; };
        entity = parent.parent();
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn assert_loaded_surface(slot: &str, vfs: VfsResource, settings: UserSettings, textures: TextureCatalog, terms: TermCatalog,
    path: &str, expected_line: Option<&str>, choices: &[String], toolbar: &[String]) -> Result<(), String> {
    let (data, runtime) = crate::scene::runtime_menu::load_for_playback(slot, vfs.clone(), settings.clone())?;
    let artwork = toolbar.iter().map(|id| textures.resolve(id).map(|t| t.path.clone()).ok_or_else(|| format!("unresolved toolbar art {id}"))).collect::<Result<Vec<_>,_>>()?;
    let audio = crate::audio::load_audio_catalog(&vfs.0).map_err(|e| e.to_string())?;
    let movies = crate::movie::load_movie_catalog(&vfs.0).map_err(|e| e.to_string())?;
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin { file_path: std::env::var("HIRAKU_PLAYTHROUGH_ASSETS").map_err(|e| e.to_string())?, ..default() }, bevy::image::ImagePlugin::default()))
        .register_asset_loader(bevy::image::ImageLoader::new(bevy::image::CompressedImageFormats::NONE))
        .insert_resource(runtime).insert_resource(vfs).insert_resource(settings).insert_resource(textures).insert_resource(terms)
        .init_resource::<SceneSharedState>().init_resource::<crate::dependencies::ScriptDependencies>()
        .insert_resource(audio).insert_resource(movies).init_asset::<crate::audio::EngineAudioSource>()
        .init_asset::<hiraku_video::VideoAsset>().init_resource::<hiraku_video::VideoPlayer>().init_resource::<crate::scene::PendingMovieWaits>()
        .init_resource::<FrontendState>().init_resource::<StageState>().init_resource::<PendingWaits>()
        .init_resource::<SceneChoiceState>().init_resource::<AnimationState>().init_resource::<VoiceState>().init_resource::<PendingCharacterShows>()
        .add_message::<PointerClick>().add_message::<crate::scene::screen_ui::UiEffectMessage>().add_message::<crate::scene::widgets::UiCallbackRequest>()
        .add_message::<ScriptResponseMessage>().init_resource::<PendingScriptCommands>().init_resource::<crate::ui::UiModels>()
        .init_resource::<DialogueHistoryState>().init_resource::<DialogueState>().init_resource::<crate::input::HirakuTextFocus>()
        .init_resource::<UiStyle>().insert_resource(UiFonts { regular: Handle::default(), _fonts: vec![] })
        .init_resource::<ScreenUiState>().init_resource::<OverlayUiState>().init_resource::<RestoredWait>()
        .init_resource::<crate::scene::save_preview::SavePreview>()
        .insert_resource(crate::HirakuCanvas { image: Handle::default(), size: UVec2::ONE })
        .add_systems(Update, (poll_story_completions, drive_story_runtime, prepare, dispatch, apply_wait, screen_ui::cleanup_stale_screen_ui,
            screen_ui::update_builtin_ui_models, screen_ui::recompose_screen_ui, screen_ui::update_ui_reactive_bindings, crate::scene::rich_text::update).chain());
    crate::scene::runtime_menu::apply_loaded_game_for_playback(&mut app, data);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        app.update();
        let world = app.world_mut();
        let runtime = world.resource::<ScriptRuntimeState>();
        if let Some(error) = runtime.failure() { return Err(error.to_owned()); }
        let story = runtime.story().ok_or("loaded story disappeared")?;
        if story.narrative_path() != Some(path) { return Err(format!("load reached {:?} without any input, expected {path}", story.narrative_path())); }
        let screens = world.resource::<ScreenUiState>();
        let overlays = world.resource::<OverlayUiState>();
        let root = if choices.is_empty() { overlays.roots.get(screen_ui::printer_visibility::DIALOGUE_OVERLAY).copied() } else { screens.active_root };
        let waiting = if choices.is_empty() { world.resource::<DialogueState>().waiting.as_ref().and_then(|w| w.request)
            .is_some_and(|id| story.pending_request() == Some(id)) }
            else { screens.waiting.is_some_and(|id| story.awaits_choice(id)) };
        if waiting && let Some(root) = root && screens.accepts_input(root, overlays) && visible(world, root) {
            let mut text = String::new(); text_under(world, root, &mut text);
            let mut query = world.query::<(Entity, &ScreenUiButton, Option<&RuntimeMenuButton>)>();
            let mut found_choices = vec![false; choices.len()];
            let mut found_art = vec![false; artwork.len()];
            for (e, b, callback) in query.iter(world) {
                if b.root != root || !b.enabled || !visible_in(world, e, root) { continue; }
                if let Some(StoredValue::Int(i)) = &b.value && let Ok(i) = usize::try_from(*i)
                    && let Some(label) = choices.get(i) {
                    let mut caption = String::new(); text_under(world, e, &mut caption);
                    found_choices[i] |= caption == *label;
                }
                if callback.is_some() {
                    for (found, art) in found_art.iter_mut().zip(&artwork) {
                        *found |= image_under(world, e, art);
                    }
                }
            }
            if expected_line.is_none_or(|expected| text.contains(expected))
                && found_choices.into_iter().all(|v| v) && found_art.into_iter().all(|v| v) { return Ok(()); }
        }
        if Instant::now() >= deadline { return Err(format!("no input-ready rendered surface after load: {slot} {path}; expected dialogue={expected_line:?} toolbar={toolbar:?} choices={choices:?}")); }
        std::thread::sleep(Duration::from_millis(1));
    }
}
