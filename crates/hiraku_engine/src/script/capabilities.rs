//! Engine-owned script capabilities registered into the generic Hiraku VM.

use std::time::Duration;

use hiraku_script::native::NativeError;
use hiraku_script::{
    BuiltinCall, ScriptDuration, TextTemplate, Value,
};
use serde::{Deserialize, Serialize};

use crate::script::animation::{AnimationSpec, Easing};
use crate::script::navigation::{NavigationOptions, NavigationRequest};
use crate::script::{story::{CameraEffectScope, CameraProjectionMode}};

mod host;
mod schema;
pub(crate) use host::{StoryHostError, StoryNativeHost, StoryNativeHostSnapshot};
pub(crate) use host::StoryHostContext;
pub(crate) use schema::{
    build_story_registry, compile_story_bytecode_with_options_and_modules, engine_globals,
    story_manifest, story_manifest_with_modules,
};
#[cfg(test)]
pub(crate) use schema::{compile_story_bytecode, compile_story_bytecode_with_modules};
use host::recorded_operation_kind;
mod actor_patch;
mod geometry;
pub(crate) use geometry::DEFAULT_CANVAS_SIZE;
use geometry::{ActorPlacement, Point};
#[cfg(test)]
use geometry::ActorSlot;
mod clock;
mod movie;
mod post_process;
mod scene_visuals;
mod sound;
mod storage;
mod spatial_stage;
pub(crate) mod system_time;
pub(crate) mod ui_overlay;
pub(crate) mod ui_roles;
mod scoped_api;
use scoped_api::ScopeEntry;
use ui_roles::{UiRole, UiTarget};

fn default_hide_printer_clear() -> bool {
    true
}

/// Engine-facing effects produced by HKS native functions.
///
/// Engine code dispatches these effects directly to ECS-facing systems.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum StoryEffect {
    InputMode(crate::input::policy::InputMode),
    MarkScene { origin: bool },
    SceneTitles(Vec<String>),
    ShowPrinter,
    HidePrinter {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<Duration>,
        #[serde(default = "default_hide_printer_clear")]
        clear: bool,
    },
    /// Armed in the scheduler; dispatched to the printer only once its page starts.
    WaitForReveal { count: u64, page_started: bool },
    ClearDialogueText,
    ShakeCamera {
        amplitude: [f32; 2],
        interval: f32,
        duration: Duration,
    },
    SetPersistentCameraShake(Option<crate::render::camera::CameraShakeSpec>),
    MovieBackground {
        path: String,
        operation: u64,
    },
    StopMovie {
        duration: Duration,
        target: Option<u64>,
    },
    Spatial(crate::stage::StageRuntimeCommand),
    ActorMotion {
        actor_id: String,
        revision: u64,
        transition: crate::script::actor_motion::ActorOffset,
    },
    ActorClipMotion {
        actor_id: String,
        character_name: String,
        revision: u64,
        motion: Option<String>,
        kind: crate::script::actor_motion::ActorClipMotionKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<Duration>,
        #[serde(default)]
        easing: Easing,
    },
    StartActorJitter {
        actor_id: String,
        spec: crate::script::actor_motion::JitterSpec,
    },
    Picture(crate::scene::pictures::PictureCommand),
    WaitPictureReady(String),
    Clip(crate::scene::clipping::ClipCommand),
    SetActorDepth {
        id: String,
        depth: f32,
    },
    Log(String),
    DialogueSpeed(f32),
    SaveSlot(String),
    LoadSlot(String),
    DeleteSlot(String),
    HideCharacter {
        actor_id: Option<String>,
        duration: Duration,
        #[serde(default)]
        easing: Easing,
    },
    StopBgm {
        duration: Duration,
    },
    StopVoice,
    PlayGuide(String),
    VoicePaused(bool),
    StopSfxChannel {
        channel: String,
        duration: Duration,
    },
    SetSfxChannelVolume {
        channel: String,
        volume: f32,
        seconds: f64,
    },
    PlaySfxChannel {
        channel: String,
        path: String,
        volume: f32,
        fade_in: Option<Duration>,
        looped: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voices: Option<std::num::NonZeroU8>,
    },
    Exit,
    SetBackground {
        texture: String,
        fade_in: Option<Duration>,
    },
    Delay {
        duration: Duration,
        #[serde(default)]
        interruptible: bool,
        #[serde(default)]
        unscaled: bool,
    },
    Composition(crate::scene::composition::CompositionCommand),
    SetCurtain {
        color: [u8; 3],
        opacity: f32,
        duration: Option<Duration>,
        mask: Option<String>,
        softness: f32,
    },
    Navigate(NavigationRequest),
    SetUiRole {
        role: UiRole,
        component: Option<std::sync::Arc<String>>,
    },
    MountUiOverlay {
        name: String,
        component: std::sync::Arc<String>,
        arguments: Vec<Value>,
        lifetime: Option<Duration>,
    },
    UnmountUiOverlay {
        name: String,
        duration: Duration,
    },
    AdjustSetting {
        name: String,
        delta: f32,
    },
    SetPreference(crate::storage::PreferenceChange),
    PlayBgm {
        channel: Option<String>,
        path: String,
        volume: f32,
        fade_in: Option<Duration>,
        looped: bool,
    },
    Say {
        #[serde(default)]
        new_line: bool,
        speaker: String,
        text: String,
        #[serde(default)]
        voice: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voice_channel: Option<String>,
        #[serde(default)]
        voice_suppressed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reading: Option<crate::scene::speech::Reading>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reading_site: Option<(String, u32)>,
        #[serde(default)]
        keep_on_advance: bool,
    },
    PresentDialogue {
        speaker: String,
        text: String,
        #[serde(default)]
        voice: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voice_channel: Option<String>,
        #[serde(default)]
        voice_suppressed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reading: Option<crate::scene::speech::Reading>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    ContinueDialogue {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reading_site: Option<(String, u32)>,
        #[serde(default)]
        keep_on_advance: bool,
    },
    PlayVoice {
        path: String,
        volume: f32,
        #[serde(default)]
        suppressed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
    },
    PlaySfx {
        path: String,
        volume: f32,
        fade_in: Option<Duration>,
    },
    SetCamera {
        blur: Option<f32>,
        zoom: Option<f32>,
        zoom_view_space: bool,
        offset: Option<[f32; 3]>,
        anchor: Option<[f32; 2]>,
        rotation: Option<[f32; 3]>,
        projection: Option<CameraProjectionMode>,
        scope: CameraEffectScope,
        duration: Duration,
        ease: Easing,
    },
    PostProcess {
        scope: CameraEffectScope,
        parameters: crate::effect::post_process::EffectParameters,
    },
    LayerShader {
        scope: CameraEffectScope,
        effect: Option<crate::effect::catalog::CustomEffectState>,
    },
    ActorBlur {
        actor_id: String,
        radius: f32,
        animation: AnimationSpec,
    },
    ActorTint {
        actor_id: String,
        color: [f32; 4],
        animation: AnimationSpec,
    },
    ActorColorGrade {
        actor_id: String,
        grade: crate::script::actor_color_grade::ColorGradeSpec,
        animation: AnimationSpec,
    },
    ShowCharacter {
        rotation: f32,
        placement_animation: Option<AnimationSpec>,
        actor_id: String,
        character_name: String,
        expressions: Vec<String>,
        position: [f32; 2],
        scale: f32,
        focused: bool,
        dissolve: Option<(String, f32)>,
    },
    StopActorMotion {
        actor_id: String,
    },
    SetBgmVolume { volume: f32, duration: Duration },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum StoryWait {
    DialogueAdvance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoryTaskKind {
    Sequence,
    Parallel,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum StoryControl {
    RandomInt {
        min: i64,
        max: i64,
    },
    Navigate(NavigationRequest),
    SpawnTask {
        kind: StoryTaskKind,
        closure: Value,
    },
    BeginChoice {
        closure: Value,
    },
    SetChoicePrompt {
        builder: u64,
        prompt: String,
        prompt_is_template: bool,
    },
    BeginChoiceOption {
        builder: u64,
        label: String,
        label_is_template: bool,
    },
    CommitChoiceOption {
        id: u64,
        closure: Value,
    },
    EnableChoiceOption {
        id: u64,
        enabled: bool,
    },
    SetChoiceParameters {
        id: u64,
        value: crate::state::StoredValue,
    },
    OpenUi {
        target: UiTarget,
        origin: Option<String>,
        arguments: Vec<Value>,
    },
    WaitTask {
        task: u64,
    },
    AwaitOperation {
        operation: u64,
    },
    CancelOperation {
        operation: u64,
    },
    EnterScope {
        scope: ScopeEntry,
        body: Value,
    },
    ScopeEntered,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum StoryCallOutcome {
    Return(Value),
    Control(StoryControl),
    /// The calling VM stays at its native return boundary while storage runs.
    PendingStorage,
}

impl StoryCallOutcome {
    #[cfg(test)]
    pub(crate) fn into_return_value(self) -> Option<Value> {
        match self {
            Self::Return(value) => Some(value),
            Self::Control(_) | Self::PendingStorage => None,
        }
    }
}

/// A committed effect group transferred once to the session scheduler.
pub(crate) struct OperationSubmission {
    pub id: u64,
    pub effects: Vec<StoryEffect>,
    pub result: Value,
}

/// Native publications share one order, whether immediate or operation-owned.
pub(crate) enum NativeSubmission {
    Effect(StoryEffect),
    Operation(OperationSubmission),
    Wait(StoryWait),
}

#[cfg(test)]
impl NativeSubmission {
    pub(crate) fn into_effects(self) -> impl Iterator<Item = StoryEffect> {
        let (effect, effects) = match self {
            Self::Effect(effect) => (Some(effect), Vec::new()),
            Self::Operation(operation) => (None, operation.effects),
            Self::Wait(_) => (None, Vec::new()),
        };
        effect.into_iter().chain(effects)
    }
}

fn duration(value: ScriptDuration) -> Result<Duration, NativeError> {
    let nanos = u64::try_from(value.as_nanos())
        .map_err(|_| NativeError::message("duration must be non-negative"))?;
    Ok(Duration::from_nanos(nanos))
}

fn duration_seconds(value: ScriptDuration) -> Result<f64, NativeError> {
    Ok(duration(value)?.as_secs_f64())
}

const ACTOR_HANDLE_TYPE: u32 = 1;
const CAMERA_HANDLE_TYPE: u32 = 3;

#[hiraku_script::hks_module(effect = control)]
mod random_api {
    use crate::script::capabilities::{NativeError, StoryHostContext};
    #[hks(name = "randomInt", label = "Random Integer", category = "Math")]
    fn random_int(
        _context: &mut StoryHostContext,
        #[hks(name = "min", label = "Min")] _min: i32,
        #[hks(name = "max", label = "Max")] _max: i32,
    ) -> Result<i32, NativeError> {
        Err(NativeError::message(
            "randomInt requires a story host response",
        ))
    }
}

fn async_capability_placeholder(
    _context: &mut StoryHostContext,
    _call: &BuiltinCall,
) -> Result<Value, NativeError> {
    Err(NativeError::message(
        "async capability requires the direct engine HKS runtime",
    ))
}

#[hiraku_script::hks_module("ui", effect = effect)]
mod ui_api {
    use crate::script::capabilities::{NativeError, StoryHostContext, Value};

    #[hks(effect = control)]
    fn native_open(
        _context: &mut StoryHostContext,
        _role_or_component: String,
    ) -> Result<Value, NativeError> {
        Err(NativeError::message(
            "ui.open requires the direct engine HKS runtime",
        ))
    }

    #[hks(name = "openRole", effect = control)]
    fn native_open_role(
        _context: &mut StoryHostContext,
        _role: String,
    ) -> Result<Value, NativeError> {
        Err(NativeError::message(
            "ui.openRole requires the direct engine HKS runtime",
        ))
    }
}



fn is_callable(value: &Value) -> bool {
    matches!(value, Value::Closure { .. } | Value::Function { .. })
}


#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "ActorIdentity", handle_type = ACTOR_HANDLE_TYPE)]
pub(crate) struct ActorIdentity(pub(crate) u64);

pub(crate) const CHOICE_BUILDER_HANDLE_TYPE: u32 = 0x43424c44;
pub(crate) const OPTION_BUILDER_HANDLE_TYPE: u32 = 0x434f5054;
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "OptionBuilder", handle_type = OPTION_BUILDER_HANDLE_TYPE)]
pub(crate) struct OptionBuilderHandle(pub(crate) u64);

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "CameraBuilder", handle_type = CAMERA_HANDLE_TYPE)]
pub(crate) struct CameraHandle(pub(crate) u64);

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "CameraOperation", handle_type = 160)]
pub(crate) struct CameraOperation(pub(crate) u64);


hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CameraScope {
    Background,
    Scene,
    Canvas,
    Ui,
}

impl CameraScope {
    #[getter]
    fn background() -> CameraScope { Self::Background }
    #[getter]
    fn scene() -> CameraScope { Self::Scene }

    #[getter]
    fn canvas() -> CameraScope { Self::Canvas }

    #[getter]
    fn ui() -> CameraScope { Self::Ui }
}
}

hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CameraProjection {
    Orthographic,
    Perspective,
}

impl CameraProjection {
    #[getter]
    fn orthographic() -> CameraProjection { Self::Orthographic }
    #[getter]
    fn perspective() -> CameraProjection { Self::Perspective }
}
}


fn is_finite_f32(value: f64) -> bool {
    value.is_finite() && (value as f32).is_finite()
}


#[hiraku_script::hks_module(effect = effect)]
mod native_api {
    use crate::script::capabilities::{ActorIdentity, ActorPlacement, AnimationSpec, CameraEffectScope, CameraHandle, CameraOperation, CameraProjection, CameraProjectionMode, CameraScope, Duration, Easing, NativeError, NativeSubmission, OptionBuilderHandle, Point, ScriptDuration, StoryEffect, StoryHostContext, StoryWait, TextTemplate, Value, duration, is_finite_f32, scene_visuals};
    #[cfg(test)]
    use crate::script::capabilities::{StoryNativeHost, compile_story_bytecode};



    #[hks(name = "enable", receiver, label = "Enabled", fluent(group = "Choice", order = 10))]
    fn native_option_enable(
        _context: &mut StoryHostContext,
        _option: OptionBuilderHandle,
        #[hks(name = "enabled", label = "Enabled", seed = true)] _enabled: bool,
    ) -> Result<OptionBuilderHandle, NativeError> {
        Err(NativeError::message(
            "option enable requires the story choice builder",
        ))
    }

    #[hks(name = "params", receiver, label = "Params", fluent(group = "Choice", order = 12))]
    fn native_option_parameters(
        _context: &mut StoryHostContext,
        _option: OptionBuilderHandle,
        #[hks(name = "params", label = "Params")] _value: Value,
    ) -> Result<OptionBuilderHandle, NativeError> {
        Err(NativeError::message(
            "option params requires the story choice builder",
        ))
    }

    #[hks(name = "intrinsics.engine.actorIdentity")]
    fn native_char(
        context: &mut StoryHostContext,
        name: String,
    ) -> Result<ActorIdentity, NativeError> {
        context
            .actors.char(name)
            .map_err(|error| NativeError::message(error.to_string()))
    }

    #[hks(name = "intrinsics.engine.cloneActor")]
    pub(crate) fn native_clone(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        instance: String,
    ) -> Result<ActorIdentity, NativeError> {
        let name = context
            .actors.actor_mut(actor.0)
            .map_err(|e| NativeError::message(e.to_string()))?
            .name
            .clone();
        if let Some(handle) = context.actors.handles_by_name.get(&instance).copied() {
            let pending = context
                .actors.actor_mut(handle)
                .map_err(|e| NativeError::message(e.to_string()))?;
            if pending.display_instance != instance {
                return Err(NativeError::message(
                    "actor clone name is already used by an alias",
                ));
            }
        }
        context
            .actors.character_instance(name, instance)
            .map_err(|e| NativeError::message(e.to_string()))
    }

    #[hks(name = "intrinsics.engine.aliasActor")]
    pub(crate) fn native_alias(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        alias: String,
    ) -> Result<ActorIdentity, NativeError> {
        let display = context
            .actors.actor_mut(actor.0)
            .map_err(|e| NativeError::message(e.to_string()))?
            .display_instance
            .clone();
        let name = context
            .actors.actor_mut(actor.0)
            .map_err(|e| NativeError::message(e.to_string()))?
            .name
            .clone();
        if let Some(handle) = context.actors.handles_by_name.get(&alias).copied() {
            if context
                .actors.actor_mut(handle)
                .map_err(|e| NativeError::message(e.to_string()))?
                .display_instance
                != display
            {
                return Err(NativeError::message(
                    "actor alias name is already assigned to another display",
                ));
            }
        }
        let handle = context
            .actors.character_instance(name, alias)
            .map_err(|e| NativeError::message(e.to_string()))?;
        let pending = context
            .actors.actor_mut(handle.0)
            .map_err(|e| NativeError::message(e.to_string()))?;
        pending.display_instance = display;
        Ok(handle)
    }

    pub(crate) fn native_emotion(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        emotion: String,
    ) -> Result<ActorIdentity, NativeError> {
        context
            .actors.emotion(actor, emotion)
            .map_err(|error| NativeError::message(error.to_string()))
    }

    pub(crate) fn native_show(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
    ) -> Result<ActorIdentity, NativeError> {
        let display = context
            .actors.actor_mut(actor.0)
            .map_err(|e| NativeError::message(e.to_string()))?
            .display_instance
            .clone();
        if context.actors.presentations.iter().any(|(id, pending)| {
            *id != actor.0 && pending.visible && pending.display_instance == display
        }) {
            context.actors.invalidate_actor_motions(Some(&display))?;
        }
        for (id, pending) in &mut context.actors.presentations {
            if *id != actor.0 && pending.display_instance == display {
                pending.visible = false;
                pending.pending_offset = None;
            }
        }
        let pending = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?;
        pending.visible = true;
        pending.dirty = true;
        Ok(actor)
    }


    pub(crate) fn native_hide(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        duration: Duration,
        easing: Easing,
    ) -> Result<ActorIdentity, NativeError> {
        let pending = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?;
        pending.dirty = false;
        pending.visible = false;
        let actor_id = pending.display_instance.clone();
        context.actors.invalidate_actor_motions(Some(&actor_id))?;
        for pending in context
            .actors.presentations
            .values_mut()
            .filter(|pending| pending.display_instance == actor_id)
        {
            pending.visible = false;
            pending.pending_offset = None;
            pending.placement_animation = None;
        }
        context.push_effect(StoryEffect::HideCharacter {
            actor_id: Some(actor_id),
            duration,
            easing,
        });
        Ok(actor)
    }

    #[hks(name = "hideCharacters", selector = "scene")]
    fn native_hide_characters(
        context: &mut StoryHostContext,
    ) -> Result<scene_visuals::FadeTransitionHandle, NativeError> {
        context.scene_visuals.hide_characters()
    }


    pub(crate) fn native_actor_offset(
        context: &mut StoryHostContext,
        ActorIdentity(handle): ActorIdentity,
        position: Point,
    ) -> Result<ActorIdentity, NativeError> {
        let Point::Absolute(x, y) = position else {
            return Err(NativeError::message(
                "offset uses pixel coordinates: .pos(x, y)",
            ));
        };
        let transition = crate::script::actor_motion::ActorOffset {
            oscillation: None,
            target: [x as f32, y as f32],
            animation: AnimationSpec::EaseOut(0.3, false),
        };
        transition.validate().map_err(NativeError::message)?;
        let actor = context
            .actors.actor_mut(handle)
            .map_err(|e| NativeError::message(e.to_string()))?;
        actor.pending_offset = Some(transition);
        Ok(ActorIdentity(handle))
    }

    /// Add a transient two-axis wave to placement, sampled with story time.
    pub(crate) fn native_actor_oscillate(
        context: &mut StoryHostContext,
        ActorIdentity(handle): ActorIdentity,
        amplitude: Point,
        period_x: f64,
        period_y: f64,
    ) -> Result<ActorIdentity, NativeError> {
        let Point::Absolute(x, y) = amplitude else {
            return Err(NativeError::message(
                "oscillation amplitude uses .pos(x, y) canvas units",
            ));
        };
        let transition = crate::script::actor_motion::ActorOffset {
            target: [0.0; 2],
            animation: AnimationSpec::Linear(0.3, false),
            oscillation: Some(crate::script::actor_motion::ActorOscillation::Sine {
                amplitude: [x as f32, y as f32],
                period: [period_x as f32, period_y as f32],
            }),
        };
        transition.validate().map_err(NativeError::message)?;
        context
            .actors.actor_mut(handle)
            .map_err(|e| NativeError::message(e.to_string()))?
            .pending_offset = Some(transition);
        Ok(ActorIdentity(handle))
    }

    pub(crate) fn native_actor_jitter(
        context: &mut StoryHostContext,
        ActorIdentity(handle): ActorIdentity,
        amplitude: Point,
        interval: f64,
    ) -> Result<ActorIdentity, NativeError> {
        let Point::Absolute(x, y) = amplitude else {
            return Err(NativeError::message(
                "jitter amplitude uses .pos(x, y) canvas units",
            ));
        };
        let transition = crate::script::actor_motion::ActorOffset {
            target: [0.0; 2],
            animation: AnimationSpec::Linear(0.3, false),
            oscillation: Some(crate::script::actor_motion::ActorOscillation::Jitter {
                amplitude: [x as f32, y as f32],
                interval: interval as f32,
            }),
        };
        transition.validate().map_err(NativeError::message)?;
        context
            .actors.actor_mut(handle)
            .map_err(|e| NativeError::message(e.to_string()))?
            .pending_offset = Some(transition);
        Ok(ActorIdentity(handle))
    }

    #[hks(name = "intrinsics.engine.startActorJitter")]
    fn start_actor_jitter(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        value: Point,
        interval: ScriptDuration,
    ) -> Result<scene_visuals::SceneEffectHandle, NativeError> {
        let Point::Absolute(x, y) = value else {
            return Err(NativeError::message("jitter amplitude requires pixel coordinates: .pos(x, y)"));
        };
        let spec = crate::script::actor_motion::JitterSpec::new(x, y, duration(interval)?)
            .map_err(NativeError::message)?;
        let actor_id = context.actors.actor_mut(actor.0)
            .map_err(|e| NativeError::message(e.to_string()))?.display_instance.clone();
        context.scene_visuals.begin_as(scene_visuals::SceneVisualTarget::Effect(
            StoryEffect::StartActorJitter { actor_id, spec },
        ))
    }

    pub(crate) fn native_actor_stop_motion(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
    ) -> Result<ActorIdentity, NativeError> {
        let actor_id = context
            .actors.actor_mut(actor.0)
            .map_err(|e| NativeError::message(e.to_string()))?
            .display_instance
            .clone();
        context.actors.invalidate_actor_motions(Some(&actor_id))?;
        context.push_effect(StoryEffect::StopActorMotion { actor_id });
        Ok(actor)
    }

    pub(crate) fn actor_time(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        seconds: f64,
    ) -> Result<ActorIdentity, NativeError> {
        let spec = actor_animation_spec(context, actor)?.with_time(seconds)?;
        native_actor_animation(context, actor, spec)
    }
    pub(crate) fn actor_easing(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        easing: Easing,
    ) -> Result<ActorIdentity, NativeError> {
        let spec = actor_animation_spec(context, actor)?.with_easing(easing)?;
        native_actor_animation(context, actor, spec)
    }
    fn actor_animation_spec(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
    ) -> Result<AnimationSpec, NativeError> {
        let actor = context
            .actors.actor_mut(actor.0)
            .map_err(|e| NativeError::message(e.to_string()))?;
        Ok(actor
            .pending_offset
            .map(|v| v.animation)
            .or(actor.placement_animation)
            .unwrap_or(AnimationSpec::EaseOut(0.3, false)))
    }
    fn native_actor_animation(
        context: &mut StoryHostContext,
        ActorIdentity(handle): ActorIdentity,
        animation: AnimationSpec,
    ) -> Result<ActorIdentity, NativeError> {
        let actor = context
            .actors.actor_mut(handle)
            .map_err(|e| NativeError::message(e.to_string()))?;
        let Some(transition) = actor.pending_offset.as_mut() else {
            let validation = crate::script::actor_motion::ActorOffset {
                oscillation: None,
                target: [0.0; 2],
                animation,
            };
            validation.validate().map_err(NativeError::message)?;
            if !actor.dirty {
                return Err(NativeError::message(
                    "actor animation requires an uncommitted position or scale",
                ));
            }
            actor.placement_animation = Some(animation);
            return Ok(ActorIdentity(handle));
        };
        let updated = crate::script::actor_motion::ActorOffset {
            animation,
            ..*transition
        };
        updated.validate().map_err(NativeError::message)?;
        *transition = updated;
        Ok(ActorIdentity(handle))
    }


    #[hks(name = "commit", selector = "CameraBuilder", receiver, statement_commit)]
    fn commit_camera(
        context: &mut StoryHostContext,
        CameraHandle(id): CameraHandle,
    ) -> Result<CameraOperation, NativeError> {
        context.commit_camera(id)
    }

    #[hks(name = "await", selector = "CameraBuilder", receiver, effect = control)]
    fn await_camera(
        context: &mut StoryHostContext,
        handle: CameraHandle,
    ) -> Result<(), NativeError> {
        let operation = commit_camera(context, handle)?;
        context.await_operation(operation.0)
    }

    #[hks(name = "await", selector = "CameraOperation", receiver, effect = control)]
    fn await_camera_operation(
        context: &mut StoryHostContext,
        CameraOperation(id): CameraOperation,
    ) -> Result<(), NativeError> {
        context.validate_operation_kind(id, 160)?;
        context.await_operation(id)
    }

    #[hks(name = "cancel", selector = "CameraOperation", receiver, effect = control)]
    fn cancel_camera_operation(
        context: &mut StoryHostContext,
        CameraOperation(id): CameraOperation,
    ) -> Result<(), NativeError> {
        context.validate_operation_kind(id, 160)?;
        context.cancel_operation(id)
    }

    pub(crate) fn native_at(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        position: ActorPlacement,
    ) -> Result<ActorIdentity, NativeError> {
        let canvas_size = context.canvas_size();
        context
            .actors.at(actor, position, canvas_size)
            .map_err(|error| NativeError::message(error.to_string()))
    }

    pub(crate) fn native_scale(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        scale: f64,
    ) -> Result<ActorIdentity, NativeError> {
        context
            .actors.scale(actor, scale)
            .map_err(|error| NativeError::message(error.to_string()))
    }

    pub(crate) fn native_actor_rotation(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        degrees: f64,
    ) -> Result<ActorIdentity, NativeError> {
        if !degrees.is_finite() || !(degrees as f32).is_finite() {
            return Err(NativeError::message("actor rotation must be finite"));
        }
        let pending = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?;
        pending.rotation = degrees as f32;
        pending.dirty = true;
        Ok(actor)
    }

    /// Scene-space depth, shared by aliases but independent for clones. Leave
    /// one unit below the curtain for stable ordering within each depth band.
    pub(crate) fn native_actor_depth(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        depth: f64,
    ) -> Result<ActorIdentity, NativeError> {
        if !depth.is_finite() || !(0.0..=29.0).contains(&depth) {
            return Err(NativeError::message(
                "actor depth must be finite and in 0..=29 (below the curtain)",
            ));
        }
        let id = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?
            .display_instance
            .clone();
        context.push_effect(StoryEffect::SetActorDepth {
            id,
            depth: depth as f32,
        });
        Ok(actor)
    }

    /// Clipping belongs to the display identity, shared by aliases but not clones.
    pub(crate) fn native_actor_clip(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        region: Option<String>,
    ) -> Result<ActorIdentity, NativeError> {
        let id = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?
            .display_instance
            .clone();
        context.push_effect(StoryEffect::Clip(
            crate::scene::clipping::ClipCommand::Actor { id, region },
        ));
        Ok(actor)
    }

    pub(crate) fn native_actor_dissolve(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        mask: String,
        softness: f64,
    ) -> Result<ActorIdentity, NativeError> {
        if mask.is_empty() || !softness.is_finite() || !(0.0..=1.0).contains(&softness) {
            return Err(NativeError::message(
                "actor dissolve needs a texture and softness between 0 and 1",
            ));
        }
        let pending = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?;
        pending.dissolve = Some((mask, softness as f32));
        pending.dirty = true;
        Ok(actor)
    }

    pub(crate) fn native_focus(
        context: &mut StoryHostContext,
        actor: ActorIdentity,
        focused: Option<bool>,
    ) -> Result<ActorIdentity, NativeError> {
        context
            .actors.focus(actor, focused.unwrap_or(true))
            .map_err(|error| NativeError::message(error.to_string()))
    }

    #[hks]
    fn native_log(context: &mut StoryHostContext, message: String) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::Log(message));
        Ok(())
    }



    #[hks(effect = control)]
    fn native_exit(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::Exit);
        Ok(())
    }

    #[hks]
    fn native_adjust_setting(
        context: &mut StoryHostContext,
        name: String,
        delta: f64,
    ) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::AdjustSetting {
            name,
            delta: delta as f32,
        });
        Ok(())
    }

    #[hks(name = "camera", label = "Camera", category = "Camera")]
    fn native_camera(
        context: &mut StoryHostContext,
        #[hks(label = "Scope")] scope: Option<CameraScope>,
    ) -> Result<CameraHandle, NativeError> {
        context.camera.begin(scope.unwrap_or(CameraScope::Scene))
    }

    /// Reset the selected view, retaining this builder's timing and easing.
    #[hks(name = "reset", selector = "CameraBuilder", receiver, label = "Reset", fluent(group = "Transform", order = 24))]
    fn native_camera_reset(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
    ) -> Result<CameraHandle, NativeError> {
        let camera = context.camera.pending_mut(handle)?;
        camera.blur = Some(0.0);
        camera.zoom = Some(1.0);
        camera.zoom_view_space = false;
        camera.offset = Some([0.0; 3]);
        camera.anchor = None;
        camera.rotation = Some([0.0; 3]);
        camera.projection = Some(CameraProjectionMode::Orthographic);
        Ok(CameraHandle(handle))
    }

    #[hks(name = "blur", selector = "CameraBuilder", receiver, label = "Blur", fluent(group = "Appearance", order = 30))]
    fn native_camera_blur(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(label = "Intensity", subtype = "pixel", range(0.0, 128.0, step = 0.5, soft_min = 0.0, soft_max = 32.0, decimals = 1), seed = 0.0)] intensity: f64,
    ) -> Result<CameraHandle, NativeError> {
        if !is_finite_f32(intensity) || intensity < 0.0 {
            return Err(NativeError::message(
                "camera blur intensity must be finite, non-negative and representable",
            ));
        }
        context.camera.pending_mut(handle)?.blur = Some(intensity as f32);
        Ok(CameraHandle(handle))
    }

    #[hks(name = "zoom", selector = "CameraBuilder", receiver, label = "Zoom", fluent(group = "Transform", order = 12))]
    fn native_camera_zoom(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(label = "Zoom", subtype = "multiplier", range(0.01, 100.0, step = 0.01, soft_min = 0.25, soft_max = 4.0, decimals = 2), seed = 1.0)] zoom: f64,
    ) -> Result<CameraHandle, NativeError> {
        let zoom = zoom as f32;
        if !zoom.is_finite() || zoom <= 0.0 {
            return Err(NativeError::message(
                "camera zoom must be finite, positive and representable",
            ));
        }
        context.camera.pending_mut(handle)?.zoom = Some(zoom);
        context.camera.pending_mut(handle)?.zoom_view_space = false;
        Ok(CameraHandle(handle))
    }

    /// Scale of the visible camera area relative to the default view.
    /// Unlike zoom(), transitions interpolate view size, not magnification.
    #[hks(name = "viewScale", selector = "CameraBuilder", receiver, label = "View Scale", fluent(group = "Transform", order = 16))]
    fn native_camera_view_scale(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(label = "Scale", subtype = "multiplier", range(0.0001, 100.0, step = 0.01, soft_min = 0.25, soft_max = 4.0, decimals = 2), seed = 1.0)] scale: f64,
    ) -> Result<CameraHandle, NativeError> {
        if !scale.is_finite() || !(0.0001..=100.0).contains(&scale) {
            return Err(NativeError::message(
                "camera viewScale must be in 0.0001..=100",
            ));
        }
        let camera = context.camera.pending_mut(handle)?;
        camera.zoom = Some((1.0 / scale) as f32);
        camera.zoom_view_space = true;
        Ok(CameraHandle(handle))
    }

    /// Relative anchors resolve against the active canvas at submission.
    #[hks(name = "at", selector = "CameraBuilder", receiver, label = "Position", fluent(group = "Transform", order = 10))]
    fn native_camera_at(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(label = "Position")] position: Point,
    ) -> Result<CameraHandle, NativeError> {
        let (offset, anchor) = match position {
            Point::Absolute(x, y) => {
                if ![x, y].into_iter().all(is_finite_f32) {
                    return Err(NativeError::message(
                        "camera position must be finite and representable",
                    ));
                }
                (Some([x as f32, y as f32, 0.0]), None)
            }
            Point::Relative(x, y) => {
                Point::rel(x, y)?;
                (None, Some([x as f32, y as f32]))
            }
        };
        let camera = context.camera.pending_mut(handle)?;
        camera.offset = offset;
        camera.anchor = anchor;
        Ok(CameraHandle(handle))
    }

    #[hks(name = "offset", selector = "CameraBuilder", receiver, label = "Offset", fluent(group = "Transform", order = 14))]
    fn native_camera_offset(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(label = "X")] x: f64,
        #[hks(label = "Y")] y: f64,
        #[hks(label = "Z")] z: f64,
    ) -> Result<CameraHandle, NativeError> {
        if ![x, y, z].into_iter().all(is_finite_f32) {
            return Err(NativeError::message(
                "camera offset must be finite and representable",
            ));
        }
        let camera = context.camera.pending_mut(handle)?;
        if camera.scope != CameraEffectScope::World && z != 0.0 {
            return Err(NativeError::message(
                "background/UI/canvas cameras are planar; offset z must be zero",
            ));
        }
        camera.offset = Some([x as f32, y as f32, z as f32]);
        camera.anchor = None;
        Ok(CameraHandle(handle))
    }

    #[hks(name = "rotation", selector = "CameraBuilder", receiver, label = "Rotation", fluent(group = "Transform", order = 18))]
    fn native_camera_rotation(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(label = "X", subtype = "angleDeg")] x: f64,
        #[hks(label = "Y", subtype = "angleDeg")] y: f64,
        #[hks(label = "Z", subtype = "angleDeg")] z: f64,
    ) -> Result<CameraHandle, NativeError> {
        if ![x, y, z].into_iter().all(is_finite_f32) {
            return Err(NativeError::message(
                "camera rotation must be finite and representable",
            ));
        }
        let camera = context.camera.pending_mut(handle)?;
        if camera.scope != CameraEffectScope::World && (x != 0.0 || y != 0.0) {
            return Err(NativeError::message(
                "background/UI/canvas cameras are planar; use roll or rotation(0, 0, degrees)",
            ));
        }
        camera.rotation = Some([x as f32, y as f32, z as f32]);
        Ok(CameraHandle(handle))
    }

    #[hks(name = "roll", selector = "CameraBuilder", receiver, label = "Roll", fluent(group = "Transform", order = 20))]
    fn native_camera_roll(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(label = "Degrees", subtype = "angleDeg", range(-3600.0, 3600.0, step = 1.0, soft_min = -180.0, soft_max = 180.0, decimals = 1), seed = 0.0)] degrees: f64,
    ) -> Result<CameraHandle, NativeError> {
        if !is_finite_f32(degrees) {
            return Err(NativeError::message(
                "camera roll must be finite and representable",
            ));
        }
        let pending = context.camera.pending_mut(handle)?;
        let mut rotation = pending.rotation.unwrap_or([0.0; 3]);
        rotation[2] = degrees as f32;
        pending.rotation = Some(rotation);
        Ok(CameraHandle(handle))
    }

    #[hks(name = "projection", selector = "CameraBuilder", receiver, label = "Projection", fluent(group = "Transform", order = 22))]
    fn native_camera_projection(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(label = "Projection")] projection: CameraProjection,
    ) -> Result<CameraHandle, NativeError> {
        let camera = context.camera.pending_mut(handle)?;
        if camera.scope != CameraEffectScope::World && projection == CameraProjection::Perspective {
            return Err(NativeError::message(
                "perspective projection requires the scene camera",
            ));
        }
        camera.projection = Some(match projection {
            CameraProjection::Orthographic => CameraProjectionMode::Orthographic,
            CameraProjection::Perspective => CameraProjectionMode::Perspective,
        });
        Ok(CameraHandle(handle))
    }

    #[hks(name = "time", selector = "CameraBuilder", receiver, label = "Duration", fluent(group = "Timing", order = 50))]
    fn native_camera_time(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(name = "duration", label = "Duration")] time: ScriptDuration,
    ) -> Result<CameraHandle, NativeError> {
        let duration = duration(time)?;
        context.camera.pending_mut(handle)?.duration = duration;
        Ok(CameraHandle(handle))
    }

    #[hks(name = "easing", selector = "CameraBuilder", receiver, label = "Easing", fluent(group = "Timing", order = 52))]
    fn native_camera_easing(
        context: &mut StoryHostContext,
        CameraHandle(handle): CameraHandle,
        #[hks(label = "Easing", subtype = "easing")] easing: Easing,
    ) -> Result<CameraHandle, NativeError> {
        easing.validate()?;
        context.camera.pending_mut(handle)?.ease = easing;
        Ok(CameraHandle(handle))
    }

    #[hks(effect = control)]
    pub(crate) fn native_narrate(
        context: &mut StoryHostContext,
        text: TextTemplate,
    ) -> Result<(), NativeError> {
        native_say(context, TextTemplate(String::new().into()), text)
    }

    /// Story-authored speed, independent of the user's text-speed preference.
    #[hks(name = "speed", selector = "printer", label = "Text Speed", category = "Printer")]
    fn native_printer_speed(
        context: &mut StoryHostContext,
        #[hks(label = "Multiplier", subtype = "multiplier", range(0.05, 20.0, step = 0.05, soft_min = 0.25, soft_max = 4.0, decimals = 2), seed = 1.0)] multiplier: f64,
    ) -> Result<(), NativeError> {
        if !multiplier.is_finite()
            || (multiplier as f32) <= 0.0
            || multiplier > f32::MAX as f64 / 30.0
        {
            return Err(NativeError::message(
                "printer.speed requires a finite positive multiplier",
            ));
        }
        context.push_effect(StoryEffect::DialogueSpeed(multiplier as f32));
        Ok(())
    }

    /// Speakers are translatable text like the line itself; the template was
    /// already rendered in the original language when the call was prepared.
    #[hks(name = "intrinsics.engine.say", effect = control)]
    pub(crate) fn native_say(
        context: &mut StoryHostContext,
        speaker: TextTemplate,
        text: TextTemplate,
    ) -> Result<(), NativeError> {
        publish_dialogue(context, speaker.0.source, text.0.source, None, false, true, None)
    }

    #[hks(name = "intrinsics.engine.presentDialogue")]
    fn native_present_dialogue(
        context: &mut StoryHostContext,
        speaker: TextTemplate,
        text: TextTemplate,
    ) -> Result<(), NativeError> {
        publish_dialogue(context, speaker.0.source, text.0.source, None, false, false, None)
    }

    #[hks(name = "intrinsics.engine.writeDialogue", effect = control)]
    fn native_write_dialogue(
        context: &mut StoryHostContext,
        speaker: TextTemplate,
        text: TextTemplate,
        reading: String,
        language: String,
        new_line: bool,
        wait: bool,
        summary: Option<String>,
    ) -> Result<(), NativeError> {
        let reading = (!reading.is_empty() || !language.is_empty())
            .then_some(crate::scene::speech::Reading { text: reading, language });
        publish_dialogue(context, speaker.0.source, text.0.source, reading, new_line, wait, summary)
    }

    fn publish_dialogue(
        context: &mut StoryHostContext,
        speaker: String,
        text: String,
        reading: Option<crate::scene::speech::Reading>,
        new_line: bool,
        wait: bool,
        summary: Option<String>,
    ) -> Result<(), NativeError> {
        context.dialogue.speaker = Some(speaker.clone());
        if new_line && let Some(buffer) = context.dialogue.buffer.as_mut().filter(|s| !s.is_empty()) {
            buffer.push('\n');
            buffer.push_str(&text);
        } else {
            context.dialogue.buffer = Some(text.clone());
        }
        let voice = String::new();
        let keep_on_advance = std::mem::take(&mut context.dialogue.keep_on_advance);
        if wait {
            context.push_effect(StoryEffect::Say {
                speaker,
                text,
                voice,
                voice_channel: None,
                voice_suppressed: false,
                reading,
                new_line,
                summary,
                reading_site: None,
                keep_on_advance,
            });
            context.commands.push(NativeSubmission::Wait(StoryWait::DialogueAdvance));
        } else {
            context.push_effect(StoryEffect::PresentDialogue {
                speaker,
                text,
                voice,
                voice_channel: None,
                voice_suppressed: false,
                reading,
                summary,
            });
        }
        Ok(())
    }

    #[hks(name = "intrinsics.engine.continueDialogue", effect = control)]
    fn native_continue_dialogue(
        context: &mut StoryHostContext,
        text: TextTemplate,
    ) -> Result<(), NativeError> {
        let text = text.0.source;
        let keep_on_advance = std::mem::take(&mut context.dialogue.keep_on_advance);
        if let Some(buffer) = context.dialogue.buffer.as_mut() {
            buffer.push_str(&text);
            context.push_effect(StoryEffect::ContinueDialogue {
                text: text.clone(),
                reading_site: None,
                keep_on_advance,
            });
            context.commands.push(NativeSubmission::Wait(StoryWait::DialogueAdvance));
        } else {
            bevy::log::warn!("`...` has no dialogue buffer; treating it as narration");
            context.dialogue.keep_on_advance = keep_on_advance;
            native_narrate(context, TextTemplate(text.into()))?;
        }
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn legacy_actor_time_signatures_include_explicit_migration_help() {
        for source in [
            "char(\"alice\").hide(200)",
            "char(\"alice\").time(0.3)",
        ] {
            let error = compile_story_bytecode("old.hks", source).expect_err("old time API");
            assert!(error.contains("Duration") || error.contains("positional duration was removed"), "{error}");
            assert!(error.contains(".time("), "{error}");
        }
    }

    #[cfg(test)]
    #[test]
    fn camera_commits_once_and_preserves_one_nanosecond() {
        let mut host = StoryNativeHost::new();
        let builder = native_camera(&mut host.context, None).expect("builder");
        native_camera_zoom(&mut host.context, builder, 1.2).expect("zoom");
        let before = host.context.camera.pending[&builder.0].clone();
        assert!(native_camera_time(
            &mut host.context, builder, ScriptDuration::from_nanos(-1),
        ).is_err());
        assert_eq!(host.context.camera.pending[&builder.0], before);
        native_camera_time(&mut host.context, builder, ScriptDuration::from_nanos(1))
            .expect("exact duration");
        assert!(host.drain_submissions().next().is_none());
        let operation = commit_camera(&mut host.context, builder).expect("commit");
        assert!(commit_camera(&mut host.context, builder).is_err());
        let submissions = host.drain_submissions().collect::<Vec<_>>();
        let [NativeSubmission::Operation(submission)] = submissions.as_slice() else { panic!("one committed camera operation") };
        assert_eq!(submission.id, operation.0);
        assert!(matches!(
            submission.effects.as_slice(),
            [StoryEffect::SetCamera { duration, .. }] if *duration == Duration::from_nanos(1)
        ));
    }

    #[cfg(test)]
    #[test]
    fn camera_reset_and_planar_validation_share_the_same_builder() {
        let mut host = StoryNativeHost::new();
        for scope in [
            CameraScope::Background,
            CameraScope::Scene,
            CameraScope::Ui,
            CameraScope::Canvas,
        ] {
            let camera = native_camera(&mut host.context, Some(scope)).expect("camera");
            native_camera_zoom(&mut host.context, camera, 2.0).expect("zoom");
            native_camera_roll(&mut host.context, camera, 30.0).expect("roll");
            native_camera_offset(&mut host.context, camera, 20.0, -30.0, 0.0).expect("pan");
            native_camera_time(&mut host.context, camera, ScriptDuration::from_nanos(500_000_000)).expect("duration");
            native_camera_reset(&mut host.context, camera).expect("reset");
            let before = host.context.camera.pending[&camera.0].clone();
            assert_eq!(before.zoom, Some(1.0));
            assert_eq!(before.offset, Some([0.0; 3]));
            assert_eq!(before.duration, Duration::from_millis(500));
            if scope != CameraScope::Scene {
                assert!(native_camera_offset(&mut host.context, camera, 0.0, 0.0, 1.0).is_err());
                assert!(native_camera_rotation(&mut host.context, camera, 1.0, 0.0, 0.0).is_err());
                assert!(
                    native_camera_projection(
                        &mut host.context,
                        camera,
                        CameraProjection::Perspective
                    )
                    .is_err()
                );
                assert_eq!(host.context.camera.pending[&camera.0], before);
            }
        }
    }

    #[cfg(test)]
    #[test]
    fn camera_anchor_and_offset_are_one_last_write_wins_position_patch() {
        let mut host = StoryNativeHost::new();
        let camera =
            native_camera(&mut host.context, Some(CameraScope::Background)).expect("camera");
        native_camera_offset(&mut host.context, camera, 12.0, 34.0, 0.0).expect("offset");
        native_camera_at(&mut host.context, camera, Point::Relative(75.0, 50.0)).expect("anchor");
        assert_eq!(
            host.context.camera.pending[&camera.0].anchor,
            Some([75.0, 50.0])
        );
        assert_eq!(host.context.camera.pending[&camera.0].offset, None);
        let before = host.context.camera.pending[&camera.0].clone();
        assert!(
            native_camera_at(&mut host.context, camera, Point::Relative(f64::NAN, 0.0)).is_err()
        );
        assert_eq!(host.context.camera.pending[&camera.0], before);
        native_camera_offset(&mut host.context, camera, 10.0, 0.0, 0.0).expect("override anchor");
        assert_eq!(host.context.camera.pending[&camera.0].anchor, None);
        native_camera_at(&mut host.context, camera, Point::Relative(25.0, 50.0)).expect("anchor");
        native_camera_reset(&mut host.context, camera).expect("reset");
        assert_eq!(host.context.camera.pending[&camera.0].anchor, None);
        assert_eq!(
            host.context.camera.pending[&camera.0].offset,
            Some([0.0; 3])
        );
    }

    #[cfg(test)]
    #[test]
    fn camera_numeric_validation_preserves_pending_state_on_failure() {
        let mut host = StoryNativeHost::new();
        let camera = native_camera(&mut host.context, None).expect("camera");
        native_camera_blur(&mut host.context, camera, 2.0).expect("blur");
        native_camera_view_scale(&mut host.context, camera, 0.5).expect("view scale");
        native_camera_offset(&mut host.context, camera, -10.0, 20.0, 3.0).expect("offset");
        native_camera_rotation(&mut host.context, camera, -5.0, 10.0, 15.0).expect("rotation");
        let initial = host.snapshot();
        for invalid in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            -f64::MAX,
        ] {
            assert!(native_camera_blur(&mut host.context, camera, invalid).is_err());
            assert_eq!(host.snapshot(), initial);
            assert!(native_camera_zoom(&mut host.context, camera, invalid).is_err());
            assert_eq!(host.snapshot(), initial);
            assert!(native_camera_roll(&mut host.context, camera, invalid).is_err());
            assert_eq!(host.snapshot(), initial);
            for [x, y, z] in [
                [invalid, 0.0, 0.0],
                [0.0, invalid, 0.0],
                [0.0, 0.0, invalid],
            ] {
                assert!(native_camera_offset(&mut host.context, camera, x, y, z).is_err());
                assert_eq!(host.snapshot(), initial);
                assert!(native_camera_rotation(&mut host.context, camera, x, y, z).is_err());
                assert_eq!(host.snapshot(), initial);
            }
        }
        for invalid in [0.0, -1.0, f64::MIN_POSITIVE] {
            assert!(native_camera_zoom(&mut host.context, camera, invalid).is_err());
            assert_eq!(host.snapshot(), initial);
        }
        assert!(native_camera_blur(&mut host.context, camera, -1.0).is_err());
        assert_eq!(host.snapshot(), initial);
        native_camera_blur(&mut host.context, camera, 0.0).expect("zero blur");
        native_camera_roll(&mut host.context, camera, -90.0).expect("negative roll");
        native_camera_zoom(&mut host.context, camera, f32::MIN_POSITIVE as f64)
            .expect("positive representable zoom");
        native_camera_zoom(&mut host.context, camera, f32::MAX as f64)
            .expect("largest finite zoom");
    }
}

#[hiraku_script::hks_module("story", effect = effect)]
mod story_api {
    use crate::script::capabilities::{NativeError, NavigationOptions, NavigationRequest, StoryEffect, StoryHostContext};


    #[hks(name = "markScene")]
    fn mark_scene(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::MarkScene { origin: false });
        Ok(())
    }

    #[hks(name = "markOrigin")]
    fn mark_origin(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::MarkScene { origin: true });
        Ok(())
    }

    #[hks(name = "sceneTitles", label = "Scene Titles")]
    fn scene_titles(context: &mut StoryHostContext, #[hks(label = "Titles")] titles: Vec<String>) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::SceneTitles(titles));
        Ok(())
    }

    #[hks(name = "goto", effect = control, label = "Go To Script")]
    fn native_goto_story(
        context: &mut StoryHostContext,
        #[hks(name = "target", label = "Target", asset = "script")] _target: hiraku_script::native::ModuleValue,
        #[hks(name = "options", label = "Options")] _options: Option<NavigationOptions>,
    ) -> Result<hiraku_script::native::Never, NativeError> {
        let _ = context;
        Err(NativeError::message(
            "story.goto requires a story execution host",
        ))
    }

    #[hks(name = "call", effect = control, label = "Call Script")]
    fn native_call_story(
        context: &mut StoryHostContext,
        #[hks(label = "Target", asset = "script")] target: hiraku_script::native::ModuleValue,
    ) -> Result<(), NativeError> {
        let path = crate::script::navigation::module_name_to_path(&target.0);
        context.push_effect(StoryEffect::Navigate(NavigationRequest::call(path)?));
        Ok(())
    }
}


#[cfg(test)]
mod tests;
#[hiraku_script::hks_module("profile", effect = effect)]
mod profile_api {
    use crate::script::capabilities::{NativeError, StoryHostContext, Value};
    #[hks(name = "read_raw", effect = query)]
    fn read_raw(
        context: &mut StoryHostContext,
        key: String,
    ) -> Result<Option<Value>, NativeError> {
        let value = if context.storage_blocking {
            return crate::storage::profile::read_object(&key, &context.symbols)
                .map_err(NativeError::message);
        } else {
            crate::storage::ui_queries::profile_record(&key, crate::storage::ui_queries::ReadMode::Cached)?
        };
        value.map(|value| hiraku_script::persistence::from_value(value, &context.symbols))
            .transpose().map_err(NativeError::message)
    }
    #[hks(name = "write_any", replay = skip)]
    fn write_any(context: &mut StoryHostContext, key: String, value: Value) -> Result<(), NativeError> {
        if !context.storage_blocking {
            return crate::storage::profile::try_write_object_cached(&key, &value, &context.symbols);
        }
        crate::storage::profile::write_object(&key, &value, &context.symbols)
            .map_err(NativeError::message)
    }
}
