use std::time::Duration;

use bevy::math::{Vec2, Vec3};

use crate::script::navigation::NavigationRequest;
use crate::ui::ScreenSpec;

use super::{story::{CameraEffectScope, CameraProjectionMode, ScriptRequestId}};

/// A transient animation track owned by one story request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct AnimationId {
    request: ScriptRequestId,
    track: AnimationTrack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum AnimationTrack {
    Primary,
    Placement,
    AudioSource(bevy::prelude::Entity),
}

impl AnimationId {
    pub(crate) fn new(request: ScriptRequestId) -> Self {
        Self { request, track: AnimationTrack::Primary }
    }

    pub(crate) fn placement(self) -> Self {
        Self { track: AnimationTrack::Placement, ..self }
    }

    pub(crate) fn audio_source(self, entity: bevy::prelude::Entity) -> Self {
        Self { track: AnimationTrack::AudioSource(entity), ..self }
    }

    pub(crate) fn request(self) -> ScriptRequestId {
        self.request
    }
}

/// An ordered, engine-facing command produced by the story runtime.
///
/// The envelope deliberately remains a single enum so commands from different
/// domains retain their source order. Each payload is domain-specific, keeping
/// audio, UI, dialogue, and scene APIs from growing into one flat protocol.
#[derive(Debug)]
pub(crate) enum ScriptCommand {
    Runtime(RuntimeCommand),
    Stage(StageCommand),
    Dialogue(DialogueCommand),
    Camera(CameraCommand),
    Settings(SettingsCommand),
    Ui(UiCommand),
    Character(CharacterCommand),
    Animation(AnimationCommand),
    Audio(AudioCommand),
    Video(VideoCommand),
}

#[derive(Debug)]
pub(crate) enum RuntimeCommand {
    InputMode(crate::input::policy::InputMode),
    MarkScene { origin: bool },
    SceneTitles(Vec<String>),
    SaveSlot { slot: String, done: ScriptRequestId },
    LoadSlot { slot: String, done: ScriptRequestId },
    DeleteSlot { slot: String, done: ScriptRequestId },
    Log(String),
    Navigate {
        request: NavigationRequest,
        /// Host reloads carry freshly compiled code; ordinary story navigation
        /// can reuse the current linked project.
        program: Option<Box<crate::script::story::StoryProgram>>,
    },
    Exit,
}

#[derive(Debug)]
pub(crate) enum StageCommand {
    Spatial(crate::stage::StageRuntimeCommand),
    SetActorDepth {
        id: String,
        depth: f32,
    },
    Clip(crate::scene::clipping::ClipCommand),
    Composition {
        transition: crate::scene::composition::CompositionCommand,
        done: Option<ScriptRequestId>,
    },
    AwaitCurtain {
        done: ScriptRequestId,
    },
    Picture(crate::scene::pictures::PictureCommand),
    WaitPictureReady { id: String, done: ScriptRequestId },
    SetCurtain {
        color: [u8; 3],
        opacity: f32,
        fade: Option<Duration>,
        mask: Option<String>,
        softness: f32,
    },
    SetBackground {
        path: String,
        fade: Option<Duration>,
        animation_id: Option<crate::script::story::AnimationId>,
    },
}

#[derive(Debug)]
pub(crate) enum DialogueCommand {
    ClearText,
    Speed(f32),
    Present {
        speaker: String,
        text: String,
        voice: String,
        voiced: bool,
        reading: Option<crate::scene::speech::Reading>,
        summary: Option<String>,
    },
    Say {
        new_line: bool,
        speaker: String,
        text: String,
        voice: String,
        voiced: bool,
        animation_id: Option<crate::script::story::AnimationId>,
        reading: Option<crate::scene::speech::Reading>,
        summary: Option<String>,
        reading_site: Option<(String, u32)>,
        keep_on_advance: bool,
    },
    Continue {
        text: String,
        animation_id: Option<crate::script::story::AnimationId>,
        reading_site: Option<(String, u32)>,
        keep_on_advance: bool,
    },
    AwaitReveal { count: u64, done: ScriptRequestId },
    AwaitAdvance {
        done: ScriptRequestId,
    },
}

#[derive(Debug)]
pub(crate) enum CameraCommand {
    PostProcess {
        scope: CameraEffectScope,
        parameters: crate::effect::post_process::EffectParameters,
    },
    LayerShader {
        scope: CameraEffectScope,
        effect: Option<crate::effect::catalog::CustomEffectState>,
    },
    Shake {
        amplitude: Vec2,
        interval: f32,
        duration: Duration,
        animation_id: Option<crate::script::story::AnimationId>,
        instance: Option<crate::script::story::EffectInstanceId>,
        reconnect: bool,
    },
    SetPersistentShake(Option<crate::render::camera::CameraShakeSpec>),
    Set {
        blur_intensity: Option<f32>,
        zoom: Option<f32>,
        zoom_view_space: bool,
        offset: Option<Vec3>,
        anchor: Option<Vec2>,
        rotation: Option<Vec3>,
        projection: Option<CameraProjectionMode>,
        scope: CameraEffectScope,
        duration: Duration,
        ease: CharacterEase,
        animation_id: Option<crate::script::story::AnimationId>,
    },
}

#[derive(Debug)]
pub(crate) enum SettingsCommand {
    Preference(crate::storage::PreferenceChange),
    Adjust { name: String, delta: f32 },
    Set { name: String, value: f32 },
}

#[derive(Debug)]
pub(crate) enum UiCommand {
    SetPrinterVisible {
        visible: bool,
        duration: Duration,
        clear: bool,
        done: Option<ScriptRequestId>,
    },
    AwaitOverlay {
        name: String,
        done: ScriptRequestId,
    },
    ShowScreen {
        screen: ScreenSpec,
        done: Option<ScriptRequestId>,
        push: bool,
    },
    ShowOverlay {
        name: String,
        screen: ScreenSpec,
        lifetime: Option<Duration>,
        done: Option<ScriptRequestId>,
    },
    HideOverlay {
        name: String,
        duration: Duration,
        done: Option<ScriptRequestId>,
    },
}

#[derive(Debug)]
pub(crate) enum CharacterCommand {
    Tint {
        actor_id: String,
        color: [f32; 4],
        animation: crate::script::animation::AnimationSpec,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    ColorGrade {
        actor_id: String,
        grade: crate::script::actor_color_grade::ColorGradeSpec,
        animation: crate::script::animation::AnimationSpec,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    Blur {
        actor_id: String,
        radius: f32,
        animation: crate::script::animation::AnimationSpec,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    StartJitter {
        actor_id: String,
        spec: super::actor_motion::JitterSpec,
    },
    StopMotion {
        actor_id: String,
    },
    Motion {
        actor_id: String,
        revision: u64,
        transition: super::actor_motion::ActorOffset,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    #[allow(dead_code)]
    ClipMotion {
        actor_id: String,
        character_name: String,
        revision: u64,
        motion: Option<String>,
        kind: super::actor_motion::ActorClipMotionKind,
        duration: Option<Duration>,
        easing: super::animation::Easing,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    Hide {
        actor_id: Option<String>,
        duration: Duration,
        easing: super::animation::Easing,
    },
    Show {
        rotation: f32,
        placement_animation: Option<super::animation::AnimationSpec>,
        actor_id: String,
        character_name: String,
        expressions: Vec<String>,
        position: Vec2,
        scale: f32,
        focused: bool,
        dissolve: Option<(String, f32)>,
        fade: Option<Duration>,
        animation_id: Option<crate::script::story::AnimationId>,
        placement_animation_id: Option<crate::script::story::AnimationId>,
    },
}

#[derive(Debug)]
pub(crate) enum AnimationCommand {
    Complete {
        done: ScriptRequestId,
    },
    CancelEffect {
        request: ScriptRequestId,
        effect: crate::script::capabilities::StoryEffect,
    },
    Scene {
        effect: crate::scene::effect_wait::SceneEffect,
        done: ScriptRequestId,
    },
    Delay {
        duration: Duration,
        done: ScriptRequestId,
        interruptible: bool,
        unscaled: bool,
    },
    Wait {
        ids: Vec<crate::script::story::AnimationId>,
        done: ScriptRequestId,
    },
}

#[derive(Debug)]
pub(crate) enum AudioCommand {
    SetBgmVolume {
        volume: f32,
        duration: Duration,
        owner: Option<super::story::EffectInstanceId>,
        reconnect: bool,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    SetSfxChannelVolume {
        owner: Option<super::story::EffectInstanceId>,
        reconnect: bool,
        channel: String,
        volume: f32,
        duration: Duration,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    StopSfxChannel {
        owner: Option<super::story::EffectInstanceId>,
        reconnect: bool,
        channel: String,
        fade: Duration,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    PlaySfx {
        story_loop: Option<(super::story::EffectInstanceId, String)>,
        channel: Option<String>,
        looped: bool,
        voices: Option<std::num::NonZeroU8>,
        path: String,
        volume: f32,
        fade_in: Option<Duration>,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    ReconnectSfxLoop {
        owner: super::story::EffectInstanceId,
        token: super::story::AnimationId,
    },
    PlayBgm {
        channel: Option<String>,
        path: String,
        prelude: Option<String>,
        volume: f32,
        looped: bool,
        fade_in: Option<Duration>,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    StopBgm {
        fade: Duration,
        animation_id: Option<crate::script::story::AnimationId>,
    },
    StopVoice,
    VoicePaused(bool),
    PlayGuide { path: String },
    PlayVoice {
        path: String,
        volume: f32,
        character: Option<String>,
        mode: VoicePlaybackMode,
        animation_id: Option<crate::script::story::AnimationId>,
    },
}

#[derive(Debug)]
pub(crate) enum VideoCommand {
    Play {
        path: String,
        layout: hiraku_video::AlphaLayout,
        done: Option<ScriptRequestId>,
        hold_frame: bool,
        instance: Option<crate::script::story::EffectInstanceId>,
        operation: u64,
    },
    Stop {
        duration: Duration,
        done: Option<ScriptRequestId>,
        instance: Option<crate::script::story::EffectInstanceId>,
        target: Option<u64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VoicePlaybackMode {
    Exclusive,
    /// UI-requested exclusive playback continues while a modal pauses scene time.
    Replay,
    Concurrent,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedCharacterKeyframe {
    pub(crate) time: f32,
    pub(crate) position: Vec2,
    pub(crate) ease: CharacterEase,
}

pub(crate) type CharacterEase = crate::script::animation::Easing;
