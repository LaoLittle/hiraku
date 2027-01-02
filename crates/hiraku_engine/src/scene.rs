use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
pub(crate) mod clock;
pub(crate) mod text_visibility;
pub(crate) mod ui_keyframes;
pub(crate) mod ui_tracks;
pub(crate) mod ui_visuals;

use crate::audio::EngineAudioSource as AudioSource;

use bevy::{
    app::AppExit,
    audio::{AudioSink, AudioSinkPlayback, Volume},
    ecs::system::SystemParam,
    log::{info, warn},
    picking::{hover::PickingInteraction, pointer::PointerButton},
    prelude::*,
};
use hiraku_video::VideoPlayer;
type AudioPlayer = bevy::audio::AudioPlayer<AudioSource>;

use crate::{audio::{AudioCatalog, PreludeLoopAudio, load_audio_catalog}, character::{CharacterBlendMode, CharacterCatalog, CharacterMaskKind, CharacterPartDefinition, load_character_catalog}, effect::{custom::{CustomScreenEffectMaterial, CustomScreenEffectPlayer}, transition::{RuleTransitionMaterial, RuleTransitionPlayer}}, glossary::{TermCatalog, load_term_catalog}, movie::{MovieCatalog, load_movie_catalog}, render::{camera::{CameraShakeState, CameraState, CameraTweenState, WorldCamera, focus_layer, scene_layer, start_camera_tween, ui_layer}, character_part::{AlphaMaskMaterial, CharacterPartVisual, MultiplyMaterial}, world_sprite::{WorldSprite, WorldSpriteMaterial, world_sprite_render_components}}, script::story::{AnimationCommand, AudioCommand, CameraCommand, CharacterCommand, CharacterEase, DialogueCommand, ResolvedCharacterKeyframe, RuntimeCommand, ScriptCommand, ScriptRequestId, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState, SettingsCommand, StageCommand, StoryRuntime}, state::{AudioSnapshot, ChoiceOption, DialogueSnapshot, ImageLayerSnapshot, SceneSharedState, SceneSnapshot, SpriteSnapshot, StoredValue, TextEffectSnapshot}, storage::{UserSettings, load_save_data, read_user_settings, write_user_settings}, texture::TextureCatalog, ui::{BarNode, ButtonNode, ContainerNode, OverlayUiState, ScreenImageButtonNode, ScreenImageNode, ScreenLayout, ScreenNode, ScreenSpec, ScreenUiButton, ScreenUiButtonText, ScreenUiImageButton, ScreenUiNode, ScreenUiRoot, ScreenUiScrollable, ScreenUiState, ScreenUiToggle, SpacerNode, StaleScreenRoot, TextNode, UiAnimationPlayer, UiEnabledBinding, UiModels, UiProgressBinding, UiReactiveEnabledBinding, UiReactiveProgressBinding, UiReactiveTextBinding, UiReactiveVisibilityBinding, UiTextBinding, UiVisibilityBinding, color_from_rgba}, vfs::VfsResource};

pub(crate) mod actor_dispatch;
pub(crate) mod actor_gltf;
pub(crate) mod actor_layered_motion;
pub(crate) mod actor_motion;
pub(crate) mod actor_video;
mod animation_runtime;
mod audio_runtime;
pub(crate) mod character;
pub(crate) mod character_composite;
mod choice;
pub(crate) mod clipping;
mod command_runtime;
pub(crate) use command_runtime::ui_preparation::{initial_history_model, initial_dialogue_model};
pub(crate) mod composition;
pub(crate) mod curtain;
mod dialogue;
pub(crate) mod effect_wait;
pub(crate) mod focus;
pub(crate) mod frontend;
pub(crate) mod history;
pub(crate) mod seek;
pub(crate) mod loading;
pub(crate) mod picture_ready;
pub(crate) mod pictures;
pub(crate) mod playback;
pub(crate) mod rich_text;
mod runtime_menu;
pub(crate) mod save_preview;
pub(crate) mod screen_ui;
mod snapshot;
pub(crate) mod story_loops;
pub(crate) mod speech;
pub(crate) mod suspend;
pub(crate) mod ui_hover;
pub(crate) mod ui_timers;
mod video_pictures;
mod video_runtime;
pub(crate) mod widgets;

pub(crate) use animation_runtime::{
    AnimationState, PendingAnimationCancels, PendingWaits, animate_custom_effects,
    animate_rule_transitions, animate_visual_tweens, apply_animation_cancellations,
    tick_animation_waits, tick_pending_waits, prune_completed_animations,
};
pub(crate) use animation_runtime::VisualTween;
use animation_runtime::PendingAnimationWait;
pub(crate) use animation_runtime::{complete_missing_animation, tween_fraction};
use audio_runtime::{AudioFade, BgmChannel, SfxChannel, apply_volume_setting, finish_active_voice, finish_all_voices};
pub(crate) use audio_runtime::{
    animate_audio_fades, apply_live_audio_settings, poll_bgm_playback, poll_sfx_playback,
    poll_voice_playback, prepare_bgm_preludes, reconcile_restored_bgm,
    prepare_voices, update_bgm_duck,
};

pub(crate) use character::apply_character_ease;
pub(crate) use character::{
    animate_character_motion_effects, poll_pending_character_shows, reconcile_restored_characters,
};
use actor_dispatch::{
    dispatch_clip_motion, show_multi_mode_character, stop_actor_clip_motion,
};
use character::{
    hide_character_entities, queue_character_show, source_rect_from_corners, source_rect_to_corners,
};
pub(crate) use choice::ChoiceUi;
use choice::clear_choice_ui;
pub(crate) use choice::{SceneChoiceState, handle_choice_action_input, handle_choice_buttons};
pub(crate) use command_runtime::{PendingScriptCommands, drive_story_runtime, poll_story_completions, process_script_commands};
pub use dialogue::DialogueHistoryState;
pub(crate) use dialogue::{
    DialogueAdvanceSurface, DialogueCharSpan, DialogueRoot, DialogueState,
    DialogueTextEffect, HintText, LineText, SpeakerText,
    advance_dialogue_on_input, animate_dialogue_text_reveal, fast_forward_extra_lines_in_frame,
};
#[cfg(test)]
pub(crate) use dialogue::PendingDialogueAdvance;
use dialogue::{advance_dialogue, clear_dialogue_spans, complete_dialogue_wait, dialogue_text_effect_from_snapshot, text_effect_snapshot};
pub(crate) use runtime_menu::{
    PauseMenuRoot, RuntimeMenuButton, handle_runtime_menu_buttons,
    update_runtime_menu_button_visuals,
};
pub(crate) use screen_ui::expire_overlays;
pub(crate) use screen_ui::fit_screen_text;
pub(crate) use screen_ui::{
    UiEffectMessage, animate_screen_ui, cleanup_stale_screen_ui, handle_screen_buttons,
    handle_screen_image_buttons, handle_screen_scroll, handle_screen_toggles, process_ui_effects,
    recompose_screen_ui, step_scroll_motion, update_builtin_ui_models, update_ui_reactive_bindings,
    update_ui_text_bindings,
};
use screen_ui::{
    clear_overlay_ui, clear_screen_ui, should_clear_stale_screen_before_command,
    spawn_screen_ui_with_cache,
};
use snapshot::restore_scene_snapshot;
pub(crate) use snapshot::sync_scene_snapshot;
use video_runtime::dispatch_video_command;
pub(crate) use video_runtime::sync_movie_clock;
pub(crate) use video_runtime::{PendingMovieWaits, complete_movie_waits};
pub use video_runtime::MovieSnapshot;

const STAGE_Z_BACKGROUND: f32 = 0.0;
const STAGE_Z_SPRITE: f32 = 10.0;
const STAGE_Z_OVERLAY: f32 = 30.0;
const SCREEN_READY_FRAMES: u8 = 0;
const SCREEN_ACTIVE_Z: i32 = 100;
const SCREEN_OVERLAY_ORDER_MIN: i32 = -1000;
const SCREEN_OVERLAY_ORDER_MAX: i32 = 1000;
const SCREEN_MODAL_ACTIVE_Z: i32 = 10_000;
const SCREEN_MODAL_PENDING_Z: i32 = 9_999;
const SCREEN_MODAL_STALE_Z: i32 = 9_998;
const SCREEN_MODAL_STRIDE: i32 = 10_000;

const BUTTON_NORMAL: Color = Color::srgb(0.13, 0.15, 0.19);
const BUTTON_HOVERED: Color = Color::srgb(0.22, 0.26, 0.32);
const BUTTON_PRESSED: Color = Color::srgb(0.88, 0.74, 0.44);

#[derive(Resource, Clone)]
pub(crate) struct UiFonts {
    pub(crate) regular: Handle<Font>,
    pub(crate) _fonts: Vec<Handle<Font>>,
}

#[derive(Resource, Clone)]
pub(crate) struct UiStyle {
    pub(crate) line_size: f32,
    pub(crate) line_color: Color,
    pub(crate) choice_button_bg: Color,
    pub(crate) choice_button_hovered: Color,
    pub(crate) choice_button_pressed: Color,
    pub(crate) choice_button_border: Color,
    pub(crate) choice_text_color: Color,
}

impl Default for UiStyle {
    fn default() -> Self {
        Self {
            line_size: 34.0,
            line_color: Color::WHITE,
            choice_button_bg: BUTTON_NORMAL,
            choice_button_hovered: BUTTON_HOVERED,
            choice_button_pressed: BUTTON_PRESSED,
            choice_button_border: Color::WHITE.with_alpha(0.16),
            choice_text_color: Color::WHITE,
        }
    }
}

#[derive(Resource, Default)]
pub(crate) struct FrontendState {
    pub(crate) startup_script: String,
    pub(crate) notice: Option<String>,
    pub(crate) runtime_started: bool,
}

#[derive(Resource, Default)]
pub(crate) struct StageState {
    pub(crate) background: Option<Entity>,
    pub(crate) overlay: Option<Entity>,
    pub(crate) transition: Option<Entity>,
    pub(crate) screen_effect: Option<Entity>,
    pub(crate) sprites: HashMap<String, Entity>,
    pub(crate) character_roots: HashMap<String, Entity>,
    pub(crate) character_order: Vec<String>,
    pub(crate) character_active_parts: HashMap<String, HashSet<String>>,
    /// Includes canceled exits frozen at their last sampled opacity.
    pub(crate) character_exiting: HashSet<String>,
    pub(crate) character_positions: HashMap<String, Vec2>,
    pub(crate) character_rotations: HashMap<String, f32>,
    pub(crate) character_catalog_names: BTreeMap<String, String>,
    /// Logical restored parts waiting to be reconciled into render entities.
    /// This keeps mask/blend metadata intact while their assets are loading.
    pub(crate) pending_character_restore: Vec<SpriteSnapshot>,
    pub(crate) pending_bgm_restore: Option<AudioSnapshot>,
    pub(crate) pending_bgm_gain: Option<(crate::state::AudioGainRamp, Option<crate::script::story::AnimationId>)>,
    pub(crate) bgm: Option<Entity>,
    pub(crate) music_channels: BTreeMap<String, Entity>,
    pub(crate) pending_music_restore: BTreeMap<String, AudioSnapshot>,
    /// Players still audible while text-only skip advances the logical score.
    pub(crate) held_bgm: Option<Entity>,
    pub(crate) held_music: BTreeMap<String, Entity>,
}

#[derive(Resource, Default)]
pub(crate) struct VoiceState {
    pub(crate) active: Option<ActiveVoice>,
    pub(crate) concurrent: HashMap<Entity, ActiveVoice>,
    pub(crate) duck: audio_runtime::BgmDuck,
}

#[derive(Resource, Default)]
pub(crate) struct PendingCharacterShows {
    pub(crate) items: Vec<PendingCharacterShow>,
}

pub(crate) struct ActiveVoice {
    pub(crate) entity: Entity,
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CharacterReveal {
    Parts,
    Initial,
    ReverseExit,
    RestoreExit,
}

pub(crate) struct PendingCharacterShow {
    pub(crate) reveal: CharacterReveal,
    pub(crate) actor_id: String,
    pub(crate) entity_ids: Vec<String>,
    pub(crate) entities: Vec<Entity>,
    pub(crate) handles: Vec<UntypedHandle>,
    /// Tracks whether each pending entity was instantiated by this commit.
    /// Reused hidden children stay cached when a load or animation is cancelled.
    pub(crate) newly_spawned: Vec<bool>,
    /// Previously visible parts retained until all replacements are renderable.
    pub(crate) outgoing: Vec<(String, Entity)>,
    pub(crate) fade: Option<std::time::Duration>,
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

#[derive(Component, Clone, Debug)]
#[require(Transform, Visibility)]
pub(crate) struct CharacterRoot {
    pub(crate) actor_id: String,
}

#[derive(Component)]
pub(crate) struct HideAfterTween;

#[derive(Component)]
pub(crate) struct CharacterJumpEffect {
    pub(crate) origin: Vec3,
    pub(crate) timer: Timer,
    pub(crate) height: f32,
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

#[derive(Component)]
pub(crate) struct CharacterShakeEffect {
    pub(crate) origin: Vec3,
    pub(crate) timer: Timer,
    pub(crate) amplitude: f32,
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

#[derive(Component)]
pub(crate) struct CharacterTimelineEffect {
    pub(crate) origin: Vec3,
    pub(crate) actor_id: String,
    pub(crate) actor_origin: Vec2,
    pub(crate) keyframes: Vec<ResolvedCharacterKeyframe>,
    pub(crate) elapsed: f32,
    pub(crate) duration: f32,
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

#[derive(Component)]
pub(crate) struct OverlayMarker;

#[derive(Component, Clone)]
pub(crate) struct SpriteActor {
    pub(crate) id: String,
    pub(crate) path: String,
}

#[derive(Component, Clone, Copy)]
pub(crate) struct FocusedActorPart;

#[derive(Component, Clone)]
pub(crate) struct BackgroundLayer {
    pub(crate) path: String,
}

pub(crate) fn setup_stage(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut world_sprite_materials: ResMut<Assets<WorldSpriteMaterial>>,
    config: Res<crate::RuntimeLaunchConfig>,
    user_settings: Option<Res<UserSettings>>,
    render_device: Option<Res<bevy::render::renderer::RenderDevice>>,
    mut shared_state: ResMut<SceneSharedState>,
) {
    let render_scale = user_settings.as_deref().map_or(1.0, |s| s.render_scale);
    let max_dim = render_device.as_deref().map_or(
        crate::HirakuCanvas::MAX_RENDER_DIMENSION,
        |device| {
            device
                .limits()
                .max_texture_dimension_2d
                .min(crate::HirakuCanvas::MAX_RENDER_DIMENSION)
        },
    );
    crate::render::camera::setup_stage_cameras_with_render_scale(
        &mut commands,
        &mut images,
        &config,
        render_scale,
        max_dim,
    );

    let overlay_sprite =
        WorldSprite::from_color(Color::BLACK.with_alpha(0.0), Vec2::new(6000.0, 6000.0));
    let overlay_render =
        world_sprite_render_components(&overlay_sprite, &mut meshes, &mut world_sprite_materials);
    let overlay = commands
        .spawn((
            OverlayMarker,
            overlay_sprite,
            overlay_render,
            Transform::from_xyz(0.0, 0.0, STAGE_Z_OVERLAY),
            focus_layer(),
        ))
        .id();

    commands.insert_resource(StageState {
        overlay: Some(overlay),
        ..default()
    });
    commands.insert_resource(DialogueState::default());
    commands.insert_resource(DialogueHistoryState::default());
    commands.insert_resource(SceneChoiceState::default());
    commands.insert_resource(PendingWaits::default());
    commands.insert_resource(CameraShakeState::default());
    commands.insert_resource(CameraState::default());
    commands.insert_resource(CameraTweenState::default());
    commands.insert_resource(AnimationState::default());
    commands.insert_resource(PendingAnimationCancels::default());
    commands.insert_resource(effect_wait::SceneEffectOwners::default());
    commands.insert_resource(PendingScriptCommands::default());
    commands.insert_resource(VoiceState::default());
    commands.insert_resource(PendingCharacterShows::default());
    commands.insert_resource(ScreenUiState::default());

    commands.spawn((
        DialogueAdvanceSurface,
        Node {
            position_type: PositionType::Absolute,
            left: px(0.0),
            right: px(0.0),
            top: px(0.0),
            bottom: px(0.0),
            ..default()
        },
        GlobalZIndex(-10_000),
        Pickable::default(),
        ui_layer(),
    ));

    commands.insert_resource(OverlayUiState::default());

    let mut snapshot = SceneSnapshot::default();
    snapshot.text_effect = text_effect_snapshot(&DialogueTextEffect::default());
    shared_state.0 = snapshot;
}


/// Picking targets the deepest visible UI entity. Resolve through the hierarchy
/// so labels and decorative children retain the interaction semantics of their
/// owning button or modal root.
fn find_component_ancestor<T: bevy::ecs::query::QueryData, F: bevy::ecs::query::QueryFilter>(
    mut entity: Entity,
    components: &Query<T, F>,
    parents: &Query<&ChildOf>,
) -> Option<Entity> {
    loop {
        if components.contains(entity) {
            return Some(entity);
        }
        entity = parents.get(entity).ok()?.parent();
    }
}

fn adjusted_volume(current: f32, delta: f32) -> f32 {
    (current + delta).clamp(0.0, 1.0)
}

fn ui_text_font(ui_fonts: &UiFonts, font_size: f32) -> TextFont {
    crate::fonts::with_explicit_weight_variation(
        TextFont::from_font_size(font_size).with_font(ui_fonts.regular.clone()),
    )
}

fn despawn_entities(world: &mut World, entities: impl IntoIterator<Item = Entity>) {
    for entity in entities {
        if let Ok(entity_mut) = world.get_entity_mut(entity) {
            entity_mut.despawn();
        }
    }
}

pub(crate) fn clear_session_world(world: &mut World) {
    speech::stop_playback(world);
    if let Some(mut video) = world.get_resource_mut::<VideoPlayer>() {
        video.stop_all();
    }
    actor_dispatch::clear_multi_mode_actors_world(world);
    if let Some(mut video_rt) = world.get_resource_mut::<actor_video::VideoActorRuntime>() {
        *video_rt = actor_video::VideoActorRuntime::default();
    }
    if let Some(mut gltf_rt) = world.get_resource_mut::<actor_gltf::GltfActorRuntime>() {
        *gltf_rt = actor_gltf::GltfActorRuntime::default();
    }
    if let Some(mut pool) = world.get_resource_mut::<actor_video::OffscreenLayerPool>() {
        *pool = actor_video::OffscreenLayerPool::default();
    }
    if let Some(mut layered_rt) = world.get_resource_mut::<actor_layered_motion::LayeredMotionRuntime>() {
        *layered_rt = actor_layered_motion::LayeredMotionRuntime::default();
    }
    save_preview::clear_world(world);
    screen_ui::printer_visibility::clear(world);

    let mut to_despawn = Vec::new();
    if let Some(mut stage) = world.remove_resource::<StageState>() {
        to_despawn.extend(stage.background.take());
        to_despawn.extend(stage.overlay.take());
        to_despawn.extend(stage.transition.take());
        to_despawn.extend(stage.screen_effect.take());
        to_despawn.extend(stage.character_roots.drain().map(|(_, entity)| entity));
        to_despawn.extend(stage.sprites.drain().map(|(_, entity)| entity));
        to_despawn.extend(stage.bgm.take());
        to_despawn.extend(stage.held_bgm.take());
        to_despawn.extend(stage.music_channels.into_values());
        to_despawn.extend(stage.held_music.into_values());
    }
    if let Some(mut voice) = world.remove_resource::<VoiceState>() {
        if let Some(active) = voice.active.take() {
            to_despawn.push(active.entity);
        }
        to_despawn.extend(voice.concurrent.drain().map(|(entity, _)| entity));
    }
    if let Some(mut screens) = world.remove_resource::<ScreenUiState>() {
        to_despawn.extend(screens.active_root.take());
        to_despawn.extend(screens.handoff_root.take());
        if let Some(pending) = screens.pending_root.take() {
            to_despawn.push(pending.entity);
            to_despawn.extend(pending.previous);
        }
        to_despawn.extend(screens.stale_roots.drain(..).map(|stale| stale.entity));
        to_despawn.extend(screens.stack.drain(..).map(|(root, _)| root));
    }
    if let Some(mut overlays) = world.remove_resource::<OverlayUiState>() {
        to_despawn.extend(overlays.roots.drain().map(|(_, entity)| entity));
        to_despawn.extend(overlays.retiring.drain().map(|(_, entity)| entity));
    }

    // Sweep remaining engine-owned stage, picture, effect, and wait entities.
    to_despawn.extend(
        world
            .query_filtered::<
                Entity,
                Or<(
                    With<BackgroundLayer>,
                    With<OverlayMarker>,
                    With<SpriteActor>,
                    With<CharacterRoot>,
                    With<crate::render::camera::World3dObject>,
                    With<RuleTransitionPlayer>,
                    With<CustomScreenEffectPlayer>,
                    With<pictures::PictureEntity>,
                )>,
            >()
            .iter(world),
    );
    to_despawn.extend(
        world
            .query_filtered::<
                Entity,
                Or<(
                    With<video_pictures::VideoPicture>,
                    With<curtain::CurtainWait>,
                    With<effect_wait::SceneEffectWait>,
                    With<picture_ready::PictureReadyWait>,
                    With<character_composite::CompositeDisplayMarker>,
                    With<actor_video::VideoActorCamera>,
                    With<actor_gltf::GltfActorCamera>,
                    With<actor_gltf::GltfActorLight>,
                )>,
            >()
            .iter(world),
    );
    to_despawn.extend(
        world
            .query_filtered::<Entity, With<actor_gltf::GltfDecoratedSurface>>()
            .iter(world),
    );

    // Sweep remaining engine-owned audio sinks and controllers.
    to_despawn.extend(
        world
            .query_filtered::<
                Entity,
                Or<(
                    With<audio_runtime::BgmChannel>,
                    With<audio_runtime::BgmPrelude>,
                    With<audio_runtime::VoiceChannel>,
                    With<audio_runtime::PendingVoice>,
                    With<audio_runtime::GuideChannel>,
                    With<audio_runtime::SfxChannel>,
                    With<audio_runtime::NamedSfxChannel>,
                    With<audio_runtime::AudioFade>,
                )>,
            >()
            .iter(world),
    );
    to_despawn.extend(
        world
            .query_filtered::<
                Entity,
                Or<(
                    With<audio_runtime::SfxEnvelope>,
                    With<audio_runtime::AudioFadeGroup>,
                    With<audio_runtime::SfxCompletion>,
                    With<story_loops::StoryLoop>,
                    With<screen_ui::UiSoundOwner>,
                    With<bevy::audio::AudioPlayer<crate::audio::EngineAudioSource>>,
                    With<bevy::audio::AudioPlayer<crate::audio::PreludeLoopAudio>>,
                    With<bevy::audio::AudioPlayer<crate::audio::tempo::VoiceAudio>>,
                )>,
            >()
            .iter(world),
    );

    // Sweep remaining engine-owned UI roots, overlays, and loading screens.
    to_despawn.extend(
        world
            .query_filtered::<
                Entity,
                Or<(
                    With<ScreenUiRoot>,
                    With<ChoiceUi>,
                    With<DialogueRoot>,
                    With<DialogueAdvanceSurface>,
                    With<PauseMenuRoot>,
                    With<loading::LoadingUi>,
                    With<crate::dependencies::LoadingScreenRoot>,
                )>,
            >()
            .iter(world),
    );
    to_despawn.extend(
        world
            .query_filtered::<
                Entity,
                Or<(
                    With<ui_visuals::ClosingOverlay>,
                    With<screen_ui::OverlayOperationWait>,
                    With<screen_ui::OverlayOperationOwner>,
                )>,
            >()
            .iter(world),
    );

    despawn_entities(world, to_despawn);

    // Remove per-session resources created by setup_frontend / setup_stage.
    world.remove_resource::<FrontendState>();
    world.remove_resource::<UiFonts>();
    world.remove_resource::<UiStyle>();
    world.remove_resource::<TextureCatalog>();
    world.remove_resource::<crate::effect::catalog::EffectCatalog>();
    world.remove_resource::<AudioCatalog>();
    world.remove_resource::<MovieCatalog>();
    world.remove_resource::<TermCatalog>();
    world.remove_resource::<CharacterCatalog>();
    world.remove_resource::<UserSettings>();
    world.remove_resource::<crate::vfs::settings::PrinterSettings>();
    world.remove_resource::<DialogueState>();
    world.remove_resource::<DialogueHistoryState>();
    world.remove_resource::<SceneChoiceState>();
    world.remove_resource::<PendingWaits>();
    world.remove_resource::<CameraShakeState>();
    world.remove_resource::<CameraState>();
    world.remove_resource::<CameraTweenState>();
    world.remove_resource::<AnimationState>();
    world.remove_resource::<PendingAnimationCancels>();
    world.remove_resource::<PendingScriptCommands>();
    world.remove_resource::<PendingCharacterShows>();

    // Reset plugin-initialized scene resources.
    if let Some(mut prep) = world.get_resource_mut::<frontend::FrontendPreparation>() {
        *prep = frontend::FrontendPreparation::Idle;
    }
    if let Some(mut waits) = world.get_resource_mut::<PendingMovieWaits>() {
        *waits = PendingMovieWaits::default();
    }
    if let Some(mut owners) = world.get_resource_mut::<effect_wait::SceneEffectOwners>() {
        *owners = effect_wait::SceneEffectOwners::default();
    }
    if let Some(mut ff) = world.get_resource_mut::<playback::FastForward>() {
        *ff = playback::FastForward::default();
    }
    if let Some(mut clock) = world.get_resource_mut::<Time<clock::SceneClock>>() {
        *clock = Time::<clock::SceneClock>::default();
    }
    if let Some(mut selection) = world.get_resource_mut::<focus::Selection>() {
        *selection = focus::Selection::default();
    }
    if let Some(mut models) = world.get_resource_mut::<UiModels>() {
        *models = UiModels::default();
    }
}
