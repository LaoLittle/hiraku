//! Statement-scoped scene presentation builders, unrelated to anchored 3D stages.
use std::{collections::BTreeMap, time::Duration};

use hiraku_script::native::{NativeError, NativeRegistry};
use serde::{Deserialize, Serialize};

use super::{CameraScope, StoryHostContext, StoryEffect, geometry::Point};
use crate::scene::clipping::{ClipCommand, ClipRegion};
use crate::render::camera::CameraShakeSpec;
use crate::scene::pictures::PictureCommand;

mod builders;
pub(crate) use builders::CompositionRevealHandle;
pub(crate) use builders::{PictureShowHandle, PictureTransformHandle, PictureHideHandle, PictureExitHandle, CurtainTransitionHandle, FadeTransitionHandle, TimedSceneTransitionHandle, SceneEffectHandle, StageCameraTransitionHandle, StageViewTransitionHandle, PictureTintHandle, StageAnimationHandle, StageShakeHandle, ClipBuilderHandle, DelayHandle};

hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, PartialEq)]
enum PictureTransition {
    Tween,
    Fade,
}
impl PictureTransition {
    #[getter]
    fn tween() -> PictureTransition { Self::Tween }
    #[getter]
    fn fade() -> PictureTransition { Self::Fade }
}
}

hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BlendMode {
    Normal,
    Add,
    Multiply,
    Screen,
    Subtract,
}
impl BlendMode {
    #[getter]
    fn normal() -> BlendMode { Self::Normal }
    #[getter]
    fn add() -> BlendMode { Self::Add }
    #[getter]
    fn multiply() -> BlendMode { Self::Multiply }
    #[getter]
    fn screen() -> BlendMode { Self::Screen }
    #[getter]
    fn subtract() -> BlendMode { Self::Subtract }
}
}

impl From<BlendMode> for crate::render::world_sprite::PictureBlendMode {
    fn from(mode: BlendMode) -> Self {
        match mode {
            BlendMode::Normal => Self::Normal,
            BlendMode::Add => Self::Add,
            BlendMode::Multiply => Self::Multiply,
            BlendMode::Screen => Self::Screen,
            BlendMode::Subtract => Self::Subtract,
        }
    }
}


// Internal identity only: public handles expose the modifiers supported by
// their operation, rather than one universal scene-builder method table.
#[derive(Clone, Copy)]
pub(crate) struct SceneTransitionHandle(pub(crate) u64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum SceneVisualTarget {
    Shake {
        amplitude: [f32; 2],
        interval: f32,
    },
    Spatial(crate::stage::StageRuntimeCommand),
    Clip {
        name: String,
        region: ClipRegion,
    },
    HideCharacters,
    Picture(PictureCommand),
    Curtain {
        color: [u8; 3],
        opacity: f32,
        mask: Option<String>,
        softness: f32,
    },
    CompositionReveal {
        mask: Option<String>,
        softness: f32,
        easing: crate::script::animation::Easing,
    },
    Delay {
        interruptible: bool,
        #[serde(default)]
        unscaled: bool,
    },
    Effect(StoryEffect),
}

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SceneVisualState {
    next: u64,
    pub(crate) pending: BTreeMap<u64, (SceneVisualTarget, Option<Duration>)>,
}

impl SceneVisualState {
    pub(crate) fn hide_characters(&mut self) -> Result<FadeTransitionHandle, NativeError> {
        self.begin_as(SceneVisualTarget::HideCharacters)
    }
    pub(crate) fn begin_as<T: From<SceneTransitionHandle>>(
        &mut self,
        target: SceneVisualTarget,
    ) -> Result<T, NativeError> {
        self.begin(target).map(Into::into)
    }
    pub(crate) fn begin(
        &mut self,
        target: SceneVisualTarget,
    ) -> Result<SceneTransitionHandle, NativeError> {
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| NativeError::message("scene transition identifiers exhausted"))?;
        self.pending.insert(self.next, (target, None));
        Ok(SceneTransitionHandle(self.next))
    }

}

pub(crate) fn commit_transition(
    context: &mut StoryHostContext,
    SceneTransitionHandle(id): SceneTransitionHandle,
) -> Result<u64, NativeError> {
    let (target, duration) = context.scene_visuals.pending.remove(&id)
        .ok_or_else(|| NativeError::message("scene builder has already committed"))?;
    let effect = match target {
        SceneVisualTarget::Shake { amplitude, interval } => StoryEffect::ShakeCamera {
            amplitude, interval, duration: duration.unwrap_or_default(),
        },
        SceneVisualTarget::Spatial(command) => StoryEffect::Spatial(command),
        SceneVisualTarget::Clip { name, region } => StoryEffect::Clip(ClipCommand::Define { name, region }),
        SceneVisualTarget::HideCharacters => {
            context.actors.invalidate_actor_motions(None)?;
            for actor in context.actors.presentations.values_mut() {
                actor.dirty = false;
                actor.visible = false;
            }
            StoryEffect::HideCharacter {
                actor_id: None, duration: duration.unwrap_or_default(),
                easing: Default::default(),
            }
        }
        SceneVisualTarget::Picture(mut picture) => {
            if let Some(duration) = duration {
                let seconds = duration.as_secs_f64();
                match &mut picture {
                    PictureCommand::Show { seconds: time, .. }
                    | PictureCommand::Hide { seconds: time, .. }
                    | PictureCommand::Transform { seconds: time, .. }
                    | PictureCommand::Exit { seconds: time, .. }
                    | PictureCommand::Blur { seconds: time, .. }
                    | PictureCommand::Tint { seconds: time, .. }
                    | PictureCommand::Oscillate { seconds: time, .. } => *time = seconds,
                    _ => {}
                }
            }
            StoryEffect::Picture(picture)
        }
        SceneVisualTarget::Curtain { color, opacity, mask, softness } =>
            StoryEffect::SetCurtain { color, opacity, duration, mask, softness },
        SceneVisualTarget::CompositionReveal { mask, softness, easing } =>
            StoryEffect::Composition(crate::scene::composition::CompositionCommand::Reveal {
                mask, softness, easing, duration: duration.unwrap_or_default(),
            }),
        SceneVisualTarget::Delay { interruptible, unscaled } =>
            StoryEffect::Delay { duration: duration.unwrap_or_default(), interruptible, unscaled },
        SceneVisualTarget::Effect(effect) => effect,
    };
    context.submit_operation([effect], hiraku_script::Value::Unit)
}

pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>) {
    BlendMode::register_hks(registry)
        .expect("blend mode type registration must be internally consistent");
    api::register_hks(registry)
        .expect("scene presentation API registration must be internally consistent");
    builders::register(registry)
        .expect("scene builder API registration must be internally consistent");
    let builtin = registry.manifest().resolve_selector("scene", "movePicture").expect("registered picture movement");
    registry.set_migration_hint(builtin, "use movePicture(id, x, y).time(duration).easing(Easing); positional time and easing arguments were removed").expect("picture migration hint");
}

fn shake_spec(x: f64, y: f64, interval: hiraku_script::ScriptDuration) -> Result<CameraShakeSpec, NativeError> {
    let interval = super::duration(interval)?;
    let amplitudes = 0.0..=f64::from(f32::MAX);
    if !amplitudes.contains(&x) || !amplitudes.contains(&y)
        || !(Duration::from_millis(1)..=Duration::from_secs(60)).contains(&interval)
    {
        return Err(NativeError::message(
            "shake requires nonnegative finite amplitudes and an interval in 0.001..60 seconds",
        ));
    }
    Ok(CameraShakeSpec { amplitude: [x as f32, y as f32], interval })
}


#[hiraku_script::hks_module(effect = effect)]
mod api {
    use crate::script::capabilities::scene_visuals::{BlendMode, CameraScope, ClipBuilderHandle, ClipCommand, ClipRegion, CurtainTransitionHandle, DelayHandle, FadeTransitionHandle, NativeError, PictureCommand, PictureHideHandle, PictureShowHandle, PictureTintHandle, PictureTransformHandle, PictureTransition, Point, SceneEffectHandle, SceneTransitionHandle, SceneVisualTarget, StoryEffect, StoryHostContext, TimedSceneTransitionHandle};
    use crate::script::capabilities::post_process::ShaderEffect;

    /// Additive, frame-stepped camera displacement in canvas units. No decay
    /// is imposed; the camera returns to its base transform at completion.
    #[hks(name = "shake", selector = "scene", label = "Shake Camera", category = "Scene")]
    fn shake(
        context: &mut StoryHostContext,
        #[hks(label = "X", range(0.0, 4096.0, step = 1.0, soft_min = 0.0, soft_max = 128.0))] x: f64,
        #[hks(label = "Y", range(0.0, 4096.0, step = 1.0, soft_min = 0.0, soft_max = 128.0))] y: f64,
        #[hks(label = "Interval")] interval: hiraku_script::ScriptDuration,
    ) -> Result<TimedSceneTransitionHandle, NativeError> {
        let spec = super::shake_spec(x, y, interval)?;
        context.scene_visuals.begin_as(SceneVisualTarget::Shake {
            amplitude: spec.amplitude,
            interval: spec.interval.as_secs_f64() as f32,
        })
    }

    /// Replace any camera shake with an unbounded stepped displacement.
    #[hks(name = "startShake", selector = "scene", label = "Start Camera Shake", category = "Scene")]
    fn start_shake(
        context: &mut StoryHostContext,
        #[hks(label = "X", range(0.0, 4096.0, step = 1.0, soft_min = 0.0, soft_max = 128.0))] x: f64,
        #[hks(label = "Y", range(0.0, 4096.0, step = 1.0, soft_min = 0.0, soft_max = 128.0))] y: f64,
        #[hks(label = "Interval")] interval: hiraku_script::ScriptDuration,
    ) -> Result<(), NativeError> {
        let spec = super::shake_spec(x, y, interval)?;
        context.push_effect(StoryEffect::SetPersistentCameraShake(Some(spec)));
        Ok(())
    }

    /// Immediately remove finite or persistent displacement from the base camera.
    #[hks(name = "stopShake", selector = "scene", label = "Stop Camera Shake", category = "Scene")]
    fn stop_shake(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::SetPersistentCameraShake(None));
        Ok(())
    }

    /// Dimensions and position are world-space canvas units, not percentages.
    #[hks(name = "clipRect", selector = "scene", label = "Define Clip Rect", category = "Scene")]
    fn clip_rect(
        context: &mut StoryHostContext,
        #[hks(label = "Name")] name: String,
        #[hks(label = "Width", subtype = "pixel")] width: f64,
        #[hks(label = "Height", subtype = "pixel")] height: f64,
    ) -> Result<ClipBuilderHandle, NativeError> {
        if name.trim().is_empty() {
            return Err(NativeError::message("clip name must not be empty"));
        }
        let region = ClipRegion {
            mask: None,
            center: [0.0; 2],
            size: [width as f32, height as f32],
            rotation: 0.0,
        };
        region.rect().map_err(NativeError::message)?;
        let handle = context
            .scene_visuals
            .begin(SceneVisualTarget::Clip { name, region })?;
        Ok(ClipBuilderHandle(handle.0))
    }

    /// Use texture alpha inside the world-space clip rectangle (pictures only).
    #[hks(name = "mask", selector = "SceneClipBuilder", receiver, label = "Mask Texture", fluent(group = "Appearance", order = 10))]
    fn clip_mask(
        context: &mut StoryHostContext,
        handle: ClipBuilderHandle,
        #[hks(label = "Mask", asset = "texture")] texture: String,
    ) -> Result<ClipBuilderHandle, NativeError> {
        if texture.trim().is_empty() {
            return Err(NativeError::message("clip mask texture must not be empty"));
        }
        let Some((SceneVisualTarget::Clip { region, .. }, _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("clip handle is not pending"));
        };
        region.mask = Some(texture);
        Ok(handle)
    }

    #[hks(name = "at", selector = "SceneClipBuilder", receiver, label = "Position", fluent(group = "Transform", order = 12))]
    fn clip_at(
        context: &mut StoryHostContext,
        handle: ClipBuilderHandle,
        #[hks(label = "Position")] position: Point,
    ) -> Result<ClipBuilderHandle, NativeError> {
        let Point::Absolute(x, y) = position else {
            return Err(NativeError::message(
                "clip position requires .pos(x, y) in world-space canvas units",
            ));
        };
        let Some((SceneVisualTarget::Clip { region, .. }, _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("clip builder has already committed"));
        };
        let mut next = region.clone();
        next.center = [x as f32, y as f32];
        next.rect().map_err(NativeError::message)?;
        *region = next;
        Ok(handle)
    }

    #[hks(name = "rotation", selector = "SceneClipBuilder", receiver, label = "Rotation", fluent(group = "Transform", order = 14))]
    fn clip_rotation(
        context: &mut StoryHostContext,
        handle: ClipBuilderHandle,
        #[hks(label = "Degrees", subtype = "angleDeg")] degrees: f64,
    ) -> Result<ClipBuilderHandle, NativeError> {
        let Some((SceneVisualTarget::Clip { region, .. }, _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("clip builder has already committed"));
        };
        let mut next = region.clone();
        next.rotation = degrees as f32;
        next.rect().map_err(NativeError::message)?;
        *region = next;
        Ok(handle)
    }

    #[hks(name = "removeClip", selector = "scene", label = "Remove Clip", category = "Scene")]
    fn remove_clip(context: &mut StoryHostContext, #[hks(label = "Name")] name: String) -> Result<SceneEffectHandle, NativeError> {
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::Clip(ClipCommand::Remove { name })))
    }

    /// Attach independently of picture visibility; replacement retains the clip.
    #[hks(name = "clipPicture", selector = "scene", label = "Clip Picture", category = "Picture")]
    fn clip_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "Region")] region: Option<String>,
    ) -> Result<SceneEffectHandle, NativeError> {
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::Clip(ClipCommand::Picture { id, region })))
    }

    #[hks(name = "picture", selector = "scene", label = "Show Picture", category = "Picture")]
    fn picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "Texture", asset = "texture")] texture: String,
    ) -> Result<PictureShowHandle, NativeError> {
        if id.trim().is_empty() || texture.trim().is_empty() {
            return Err(NativeError::message(
                "picture identity and texture must not be empty",
            ));
        }
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Picture(PictureCommand::Show {
                ease: Default::default(),
                dissolve: None,
                post_process: None,
                blend_mode: Default::default(),
                shader: None,
                video: None,
                replace: false,
                screen_space: false,
                view: crate::scene::pictures::PictureView::Scene,
                size: None,
                slice: None,
                color: None,
                id,
                path: texture,
                rect: None,
                position: [50.0, 50.0],
                scale: [1.0; 2],
                rotation: 0.0,
                layer: 1.0,
                seconds: 0.0,
            }))
    }

    /// Wait for this picture's texture or first uploaded video frame, not its
    /// animation or playback end. Observing a picture never takes ownership.
    #[hks(name = "waitPictureReady", selector = "scene", label = "Wait Picture Ready", category = "Picture")]
    fn wait_picture_ready(context: &mut StoryHostContext, #[hks(label = "ID")] id: String) -> Result<SceneEffectHandle, NativeError> {
        if id.trim().is_empty() {
            return Err(NativeError::message("picture identity must not be empty"));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::WaitPictureReady(id)))
    }

    /// A named animated picture; pose, transitions and hiding use Picture APIs.
    #[hks(name = "video", selector = "scene", label = "Show Video Picture", category = "Picture")]
    fn video(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "Movie", asset = "movie")] movie: String,
    ) -> Result<PictureShowHandle, NativeError> {
        let handle = picture(context, id, movie)?;
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { video, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("missing video builder"));
        };
        *video = Some(crate::scene::pictures::PictureVideo {
            layout: Default::default(),
            looping: false,
        });
        Ok(handle)
    }

    #[hks(name = "looped", receiver, label = "Looped", fluent(group = "Playback", order = 38))]
    fn video_looped(
        context: &mut StoryHostContext,
        handle: PictureShowHandle,
        #[hks(label = "Looped")] looped: bool,
    ) -> Result<PictureShowHandle, NativeError> {
        let Some((
            SceneVisualTarget::Picture(PictureCommand::Show {
                video: Some(video), ..
            }),
            _,
        )) = context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "looped requires an uncommitted video picture",
            ));
        };
        video.looping = looped;
        Ok(handle)
    }

    pub(crate) fn picture_at(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        position: Point,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let [x, y] = position.to_relative_percent(context.canvas_size());
        let Some((SceneVisualTarget::Picture(command), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "at requires an uncommitted picture or picture transform",
            ));
        };
        match command {
            PictureCommand::Show { position, .. } => *position = [x as f32, y as f32],
            PictureCommand::Transform { position, .. } => {
                *position = [Some(x as f32), Some(y as f32)]
            }
            _ => {
                return Err(NativeError::message(
                    "at requires a picture show or transform",
                ));
            }
        }
        Ok(handle)
    }

    pub(crate) fn screen_space(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let Some((
            SceneVisualTarget::Picture(PictureCommand::Show {
                screen_space, view, ..
            }),
            _,
        )) = context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "screenSpace requires an uncommitted picture",
            ));
        };
        if *view == crate::scene::pictures::PictureView::Background {
            return Err(NativeError::message(
                "background pictures cannot use screenSpace",
            ));
        }
        *screen_space = true;
        Ok(handle)
    }

    pub(crate) fn frame(
        context: &mut StoryHostContext,
        SceneTransitionHandle(id): SceneTransitionHandle,
        x: f64,
        y: f64,
        scale: f64,
        rotation: f64,
        layer: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        if ![x, y, scale, rotation]
            .iter()
            .all(|n| n.is_finite() && n.abs() <= 100000.0)
            || scale <= 0.0
        {
            return Err(NativeError::message(format!(
                "invalid picture frame: position ({x}, {y}), scale {scale}, rotation {rotation}; these values must be finite, within +/-100000, and scale must be positive"
            )));
        }
        if !(layer as f32).is_finite() {
            return Err(NativeError::message(format!(
                "picture frame layer must be representable as a finite f32, got {layer}"
            )));
        }
        let Some((
            SceneVisualTarget::Picture(PictureCommand::Show {
                position,
                scale: size,
                rotation: angle,
                layer: z,
                ..
            }),
            _,
        )) = context.scene_visuals.pending.get_mut(&id)
        else {
            return Err(NativeError::message(
                "frame requires an uncommitted picture",
            ));
        };
        *position = [x as f32, y as f32];
        *size = [scale as f32; 2];
        *angle = rotation as f32;
        *z = layer as f32;
        Ok(SceneTransitionHandle(id))
    }

    /// Presentation order independent of position, size and rotation.
    pub(crate) fn picture_layer(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        value: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        if !(value as f32).is_finite() {
            return Err(NativeError::message(
                "picture layer must be representable as a finite f32",
            ));
        }
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { layer, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "layer requires an uncommitted picture",
            ));
        };
        *layer = value as f32;
        Ok(handle)
    }

    pub(crate) fn picture_transition(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        transition: PictureTransition,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { replace, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "transition requires an uncommitted picture",
            ));
        };
        *replace = transition == PictureTransition::Fade;
        Ok(handle)
    }

    pub(crate) fn picture_size(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        width: f64,
        height: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        if ![width, height]
            .iter()
            .all(|n| n.is_finite() && *n > 0.0 && *n <= 100000.0)
        {
            return Err(NativeError::message(
                "picture dimensions must be finite and in (0, 100000]",
            ));
        }
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { size, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("size requires an uncommitted picture"));
        };
        *size = Some([width as f32, height as f32]);
        Ok(handle)
    }

    pub(crate) fn picture_blur(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        radius: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        if !radius.is_finite() || !(0.0..=128.0).contains(&radius) {
            return Err(NativeError::message(
                "blur radius must be in 0..=128 pixels",
            ));
        }
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { post_process, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("blur requires an uncommitted picture"));
        };
        post_process.get_or_insert_default().blur_radius = radius as f32;
        Ok(handle)
    }

    pub(crate) fn picture_grayscale_gamma(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        red: f64,
        green: f64,
        blue: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        if [red, green, blue]
            .into_iter()
            .any(|value| !value.is_finite() || !(0.0..=16.0).contains(&value) || value == 0.0)
        {
            return Err(NativeError::message("grayscale gamma must be in (0, 16]"));
        }
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { post_process, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "grayscaleGamma requires an uncommitted picture",
            ));
        };
        post_process.get_or_insert_default().grayscale_gamma =
            bevy::prelude::Vec4::new(red as f32, green as f32, blue as f32, 1.0);
        Ok(handle)
    }

    pub(crate) fn picture_blend(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        mode: BlendMode,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { blend_mode, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("blend requires an uncommitted picture"));
        };
        *blend_mode = mode.into();
        Ok(handle)
    }

    pub(crate) fn picture_shader(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        effect: ShaderEffect,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let state = effect.state()?;
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { shader, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("shader requires an uncommitted picture"));
        };
        *shader = state;
        Ok(handle)
    }

    #[hks(name = "blendPicture", selector = "scene", label = "Blend Picture", category = "Picture")]
    fn blend_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "Mode")] mode: BlendMode,
    ) -> Result<SceneEffectHandle, NativeError> {
        if id.trim().is_empty() {
            return Err(NativeError::message("picture identity must not be empty"));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Picture(
            PictureCommand::Blend {
                id,
                mode: mode.into(),
            },
        ))
    }

    pub(crate) fn picture_slice(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let borders = [left, top, right, bottom];
        if !borders
            .iter()
            .all(|n| n.is_finite() && *n >= 0.0 && *n <= 100000.0)
        {
            return Err(NativeError::message(
                "slice borders must be finite and in [0, 100000]",
            ));
        }
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { slice, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "slice requires an uncommitted picture",
            ));
        };
        *slice = Some(borders.map(|n| n as f32));
        Ok(handle)
    }

    pub(crate) fn picture_tint(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        red: i32,
        green: i32,
        blue: i32,
        alpha: i32,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let channels = [red, green, blue, alpha];
        if !channels.iter().all(|n| (0..=255).contains(n)) {
            return Err(NativeError::message("picture tint requires RGBA bytes"));
        }
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { color, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("tint requires an uncommitted picture"));
        };
        *color = Some(channels.map(|n| n as f32 / 255.0));
        Ok(handle)
    }

    /// Reveal an incoming picture through a full-canvas rule texture.
    pub(crate) fn picture_dissolve(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        texture: String,
        softness: Option<f64>,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let softness = softness.unwrap_or(0.0);
        if texture.trim().is_empty() || !softness.is_finite() || !(0.0..=1.0).contains(&softness) {
            return Err(NativeError::message(
                "picture dissolve needs a texture and softness between 0 and 1",
            ));
        }
        let Some((SceneVisualTarget::Picture(PictureCommand::Show { dissolve, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "dissolve requires an uncommitted scene.picture(...) or bg(...) builder",
            ));
        };
        *dissolve = Some(crate::scene::pictures::PictureDissolve {
            path: texture,
            softness: softness as f32,
        });
        Ok(handle)
    }

    /// Change only a shown picture's tint; channels use sRGB bytes.
    #[hks(name = "tintPicture", selector = "scene", label = "Tint Picture", category = "Picture")]
    fn tint_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "Red", range(0, 255, step = 1), seed = 255)] r: i32,
        #[hks(label = "Green", range(0, 255, step = 1), seed = 255)] g: i32,
        #[hks(label = "Blue", range(0, 255, step = 1), seed = 255)] b: i32,
        #[hks(label = "Alpha", range(0, 255, step = 1), seed = 255)] a: i32,
    ) -> Result<PictureTintHandle, NativeError> {
        let bytes = [r, g, b, a];
        if id.trim().is_empty() || !bytes.iter().all(|v| (0..=255).contains(v)) {
            return Err(NativeError::message(
                "tintPicture requires an identity and RGBA channels in 0..=255",
            ));
        }
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Picture(PictureCommand::Tint {
                id,
                color: bytes.map(|v| v as f32 / 255.0),
                seconds: 0.0,
                ease: crate::script::animation::Easing::Linear,
            }))
    }

    /// A frame-stepped monochrome raster. Uses story time, independent of wall
    /// time; pausing a story also pauses the noise. Dimensions are sample cells.
    #[hks(name = "noisePicture", selector = "scene", label = "Noise Picture", category = "Picture")]
    fn noise_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "Width", range(1, 16384, step = 1, soft_min = 16, soft_max = 1920))] width: i32,
        #[hks(label = "Height", range(1, 16384, step = 1, soft_min = 16, soft_max = 1080))] height: i32,
        #[hks(label = "Interval")] interval: hiraku_script::ScriptDuration,
    ) -> Result<SceneEffectHandle, NativeError> {
        let interval = crate::script::capabilities::duration_seconds(interval)?;
        if id.trim().is_empty()
            || !(1..=16384).contains(&width)
            || !(1..=16384).contains(&height)
            || interval <= 0.0
        {
            return Err(NativeError::message(
                "noisePicture requires an identity, grid in 1..=16384 and positive finite interval",
            ));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::Picture(PictureCommand::Noise {
                id,
                grid: [width as u32, height as u32],
                interval,
            })))
    }

    /// Radius is in source-image pixels, not a global camera blur amount.
    #[hks(name = "blurPicture", selector = "scene", label = "Blur Picture", category = "Picture")]
    fn blur_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "Radius", subtype = "pixel", range(0.0, 128.0, step = 0.5, soft_min = 0.0, soft_max = 32.0, decimals = 1))] radius: f64,
    ) -> Result<FadeTransitionHandle, NativeError> {
        if id.trim().is_empty() || !radius.is_finite() || !(0.0..=128.0).contains(&radius) {
            return Err(NativeError::message(
                "blurPicture requires an identity and radius in 0..=128 pixels",
            ));
        }
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Picture(PictureCommand::Blur {
                id,
                radius: radius as f32,
                seconds: 0.0,
            }))
    }

    #[hks(name = "hidePicture", selector = "scene", label = "Hide Picture", category = "Picture")]
    fn hide_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
    ) -> Result<PictureHideHandle, NativeError> {
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Picture(PictureCommand::Hide {
                ease: Default::default(),
                id,
                seconds: 0.0,
            }))
    }

    #[hks(name = "movePicture", selector = "scene", label = "Move Picture", category = "Picture")]
    fn move_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "X")] x: f64,
        #[hks(label = "Y")] y: f64,
    ) -> Result<PictureTransformHandle, NativeError> {
        if ![x, y].iter().all(|n| n.is_finite() && n.abs() <= 100000.0)
        {
            return Err(NativeError::message("invalid picture movement or easing"));
        }
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Picture(PictureCommand::Transform {
                id,
                position: [Some(x as f32), Some(y as f32)],
                scale: None,
                rotation: None,
                seconds: 0.0,
                ease: crate::script::animation::Easing::Linear,
            }))
    }

    /// Edit the displayed pose without showing/replacing the texture. Missing
    /// fields are resolved from the current pose when ECS applies the command.
    #[hks(name = "transformPicture", selector = "scene", label = "Transform Picture", category = "Picture")]
    fn transform_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
    ) -> Result<PictureTransformHandle, NativeError> {
        if id.trim().is_empty() {
            return Err(NativeError::message("picture identity must not be empty"));
        }
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Picture(PictureCommand::Transform {
                id,
                position: [None; 2],
                scale: None,
                rotation: None,
                seconds: 0.0,
                ease: "linear".into(),
            }))
    }

    fn transform_field(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        field: usize,
        value: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        if !value.is_finite() || value.abs() > 100000.0 {
            return Err(NativeError::message(
                "picture transform requires a finite coordinate within +/-100000",
            ));
        }
        if let Some((
            SceneVisualTarget::Picture(PictureCommand::Show {
                position,
                rotation,
                ..
            }),
            _,
        )) = context.scene_visuals.pending.get_mut(&handle.0)
        {
            match field {
                0 | 1 => position[field] = value as f32,
                _ => *rotation = value as f32,
            }
            return Ok(handle);
        }
        let Some((
            SceneVisualTarget::Picture(PictureCommand::Transform {
                position,
                rotation,
                ..
            }),
            _,
        )) = context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "transform property requires an uncommitted picture transform",
            ));
        };
        match field {
            0 | 1 => position[field] = Some(value as f32),
            _ => *rotation = Some(value as f32),
        }
        Ok(handle)
    }

    /// Virtual-canvas percentages; offscreen and fractional positions allowed.
    pub(crate) fn transform_x(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        value: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        transform_field(context, handle, 0, value)
    }

    pub(crate) fn transform_y(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        value: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        transform_field(context, handle, 1, value)
    }

    pub(crate) fn transform_scale(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        value: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        if !(value > 0.0 && value <= 100000.0) {
            return Err(NativeError::message("uniform picture scale must be positive and within 100000"));
        }
        transform_scale_axes(context, handle, value, value)
    }

    pub(crate) fn transform_scale_axes(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        x: f64,
        y: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let axes = [x as f32, y as f32];
        if !axes.into_iter().all(f32::is_finite) {
            return Err(NativeError::message("picture axis scales must be finite f32 values"));
        }
        match context.scene_visuals.pending.get_mut(&handle.0) {
            Some((SceneVisualTarget::Picture(PictureCommand::Show { scale, .. }), _)) => *scale = axes,
            Some((SceneVisualTarget::Picture(PictureCommand::Transform { scale, .. }), _)) => *scale = Some(axes),
            _ => return Err(NativeError::message("scaleAxes requires an uncommitted picture show or transform")),
        }
        Ok(handle)
    }

    pub(crate) fn transform_rotation(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        value: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        transform_field(context, handle, 3, value)
    }

    fn transition_spec(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
    ) -> Result<crate::script::animation::AnimationSpec, NativeError> {
        use crate::{script::animation::AnimationSpec, stage::StageRuntimeCommand};
        match context.scene_visuals.pending.get(&handle.0) {
            Some((
                SceneVisualTarget::Spatial(
                    StageRuntimeCommand::Camera { animation, .. }
                    | StageRuntimeCommand::View { animation, .. }
                    | StageRuntimeCommand::Shake { animation, .. },
                ),
                _,
            )) => Ok(*animation),
            Some((
                SceneVisualTarget::Picture(
                    PictureCommand::Transform { seconds, ease, .. }
                    | PictureCommand::Show { seconds, ease, .. }
                    | PictureCommand::Hide { seconds, ease, .. }
                    | PictureCommand::Exit { seconds, ease, .. }
                    | PictureCommand::Tint { seconds, ease, .. },
                ),
                _,
            )) => Ok(AnimationSpec::new(*seconds as f64, *ease, false)),
            _ => Err(NativeError::message(
                "time/easing requires an uncommitted scene transition",
            )),
        }
    }
    fn set_transition_spec(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        spec: crate::script::animation::AnimationSpec,
    ) -> Result<SceneTransitionHandle, NativeError> {
        use crate::stage::StageRuntimeCommand;
        match context.scene_visuals.pending.get_mut(&handle.0) {
            Some((
                SceneVisualTarget::Spatial(
                    StageRuntimeCommand::Camera { animation, .. }
                    | StageRuntimeCommand::View { animation, .. }
                    | StageRuntimeCommand::Shake { animation, .. },
                ),
                _,
            )) => *animation = spec,
            Some((
                SceneVisualTarget::Picture(
                    PictureCommand::Transform { seconds, ease, .. }
                    | PictureCommand::Show { seconds, ease, .. }
                    | PictureCommand::Hide { seconds, ease, .. }
                    | PictureCommand::Exit { seconds, ease, .. }
                    | PictureCommand::Tint { seconds, ease, .. },
                ),
                _,
            )) => {
                *seconds = spec.seconds();
                *ease = spec.easing();
            }
            _ => {
                return Err(NativeError::message(
                    "time/easing requires an uncommitted scene transition",
                ));
            }
        }
        Ok(handle)
    }
    pub(crate) fn transition_time(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        value: hiraku_script::ScriptDuration,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let duration = crate::script::capabilities::duration(value)?;
        let (target, time) = context.scene_visuals.pending.get_mut(&handle.0)
            .ok_or_else(|| NativeError::message("scene builder has already committed"))?;
        match target {
            SceneVisualTarget::Spatial(
                crate::stage::StageRuntimeCommand::Camera { animation, .. }
                | crate::stage::StageRuntimeCommand::View { animation, .. }
                | crate::stage::StageRuntimeCommand::Shake { animation, .. }
            ) => *animation = animation.with_time(duration.as_secs_f64())?,
            _ => *time = Some(duration),
        }
        Ok(handle)
    }
    pub(crate) fn transition_easing(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        easing: crate::script::animation::Easing,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let spec = transition_spec(context, handle)?.with_easing(easing)?;
        set_transition_spec(context, handle, spec)
    }

    /// One owned exit: final position and alpha finish before removal.
    pub(crate) fn exit_to(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        x: f64,
        y: f64,
    ) -> Result<SceneTransitionHandle, NativeError> {
        if !x.is_finite() || !y.is_finite() || x.abs() > 100000.0 || y.abs() > 100000.0 {
            return Err(NativeError::message("invalid picture exit position"));
        }
        let Some((SceneVisualTarget::Picture(command), duration_override)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "to requires an uncommitted picture exit",
            ));
        };
        let PictureCommand::Hide { id, seconds, ease } = command else {
            return Err(NativeError::message("to requires hidePicture"));
        };
        // Hide stores visibility timing as an override; Exit owns one motion
        // and fade timeline. Transfer that value once rather than leaving a
        // stale override that can hide or replace a later `.time(...)`.
        let seconds = duration_override
            .take()
            .map(|duration| duration.as_secs_f64())
            .unwrap_or(*seconds);
        *command = PictureCommand::Exit {
            id: id.clone(),
            position: [x as f32, y as f32],
            seconds,
            ease: *ease,
        };
        Ok(handle)
    }

    #[hks(name = "clearPictures", selector = "scene")]
    fn clear_pictures(context: &mut StoryHostContext) -> Result<SceneEffectHandle, NativeError> {
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::Picture(PictureCommand::Clear)))
    }

    /// Select the image point used by subsequent placement, scale and rotation.
    #[hks(name = "pivotPicture", selector = "scene", label = "Pivot Picture", category = "Picture")]
    fn pivot_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "X", subtype = "factor", range(0.0, 1.0, step = 0.01, decimals = 2))] x: f64,
        #[hks(label = "Y", subtype = "factor", range(0.0, 1.0, step = 0.01, decimals = 2))] y: f64,
    ) -> Result<SceneEffectHandle, NativeError> {
        if ![x, y]
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
        {
            return Err(NativeError::message("picture pivot must be within 0..1"));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::Picture(PictureCommand::Pivot {
                id,
                pivot: [x as f32, y as f32],
            })))
    }

    /// Install a persistent additive displacement in canvas percentages.
    #[hks(name = "startPictureJitter", selector = "scene", label = "Start Picture Jitter", category = "Picture")]
    fn start_picture_jitter(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "X")] x: f64,
        #[hks(label = "Y")] y: f64,
        #[hks(label = "Interval")] interval: hiraku_script::ScriptDuration,
    ) -> Result<SceneEffectHandle, NativeError> {
        let spec = crate::script::actor_motion::JitterSpec::new(
            x, y, crate::script::capabilities::duration(interval)?,
        ).map_err(NativeError::message)?;
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(
            StoryEffect::Picture(PictureCommand::StartJitter { id, spec }),
        ))
    }

    /// Freeze placement at its displayed value; tint, blur and fade continue.
    #[hks(name = "stopPictureMotion", selector = "scene", label = "Stop Picture Motion", category = "Picture")]
    fn stop_picture_motion(context: &mut StoryHostContext, #[hks(label = "ID")] id: String) -> Result<SceneEffectHandle, NativeError> {
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::Picture(PictureCommand::StopMotion { id })))
    }

    /// Amplitudes are canvas percentages; periods and total time use Duration.
    #[hks(name = "oscillatePicture", selector = "scene", label = "Oscillate Picture", category = "Picture")]
    fn oscillate_picture(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "X")] x: f64,
        #[hks(label = "Y")] y: f64,
        #[hks(label = "Period X")] period_x: hiraku_script::ScriptDuration,
        #[hks(label = "Period Y")] period_y: hiraku_script::ScriptDuration,
    ) -> Result<TimedSceneTransitionHandle, NativeError> {
        let period_x = crate::script::capabilities::duration_seconds(period_x)?;
        let period_y = crate::script::capabilities::duration_seconds(period_y)?;
        if ![x, y].iter().all(|v| v.is_finite() && v.abs() < 100000.0)
            || ![period_x, period_y]
                .iter()
                .all(|v| (0.001..=3600.0).contains(v))
        {
            return Err(NativeError::message(
                "invalid picture oscillation amplitude or period",
            ));
        }
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Picture(PictureCommand::Oscillate {
                id,
                amplitude: [x as f32, y as f32],
                period: [period_x, period_y],
                seconds: 0.0,
            }))
    }

    #[hks(name = "animatePictureX", selector = "scene", label = "Animate Picture X", category = "Picture")]
    fn animate_picture_x(
        context: &mut StoryHostContext,
        #[hks(label = "ID")] id: String,
        #[hks(label = "Offsets")] offsets: Vec<f64>,
        #[hks(label = "Step")] step: hiraku_script::ScriptDuration,
    ) -> Result<SceneEffectHandle, NativeError> {
        let step_seconds = crate::script::capabilities::duration_seconds(step)?;
        if offsets.is_empty()
            || offsets.len() > 4096
            || !offsets.iter().all(|n| n.is_finite() && n.abs() < 100000.0)
            || !(0.001..=60.0).contains(&step_seconds)
        {
            return Err(NativeError::message("invalid picture keyframes"));
        }
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Picture(PictureCommand::AnimateX {
                id,
                offsets: offsets.into_iter().map(|n| n as f32).collect(),
                step_seconds,
            }))
    }

    #[hks(name = "bg", label = "Background", category = "Scene")]
    fn background(
        context: &mut StoryHostContext,
        #[hks(label = "Texture", asset = "texture")] texture: String,
    ) -> Result<PictureShowHandle, NativeError> {
        let picture = picture(context, "Backgrounds".into(), texture)?;
        picture_view(
            context,
            SceneTransitionHandle(picture.0),
            CameraScope::Background,
        )?;
        Ok(picture)
    }

    pub(crate) fn picture_view(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        scope: CameraScope,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let next = match scope {
            CameraScope::Background => crate::scene::pictures::PictureView::Background,
            CameraScope::Scene => crate::scene::pictures::PictureView::Scene,
            _ => {
                return Err(NativeError::message(
                    "picture view must be background or scene; UI belongs to the UI tree",
                ));
            }
        };
        let Some((
            SceneVisualTarget::Picture(PictureCommand::Show {
                view, screen_space, ..
            }),
            _,
        )) = context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("view requires a picture show builder"));
        };
        if *screen_space && next == crate::scene::pictures::PictureView::Background {
            return Err(NativeError::message(
                "background pictures cannot use screenSpace",
            ));
        }
        *view = next;
        Ok(handle)
    }

    #[hks(name = "cg", label = "CG Still", category = "Scene")]
    fn cg(
        context: &mut StoryHostContext,
        #[hks(label = "Texture", asset = "texture")] texture: String,
    ) -> Result<PictureShowHandle, NativeError> {
        picture(context, "Stills".into(), texture)
    }

    /// Freeze the fully rendered stage (never screen UI). Await the capture
    /// before replacing actors, pictures or other stage presentation.
    #[hks(name = "captureComposition", selector = "scene")]
    fn capture_composition(context: &mut StoryHostContext) -> Result<SceneEffectHandle, NativeError> {
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::Composition(
            crate::scene::composition::CompositionCommand::Capture,
        )))
    }

    #[hks(name = "revealComposition", selector = "scene")]
    fn reveal_composition(context: &mut StoryHostContext) -> Result<crate::script::capabilities::scene_visuals::CompositionRevealHandle, NativeError> {
        context.scene_visuals.begin_as(SceneVisualTarget::CompositionReveal {
            mask: None, softness: 0.0, easing: crate::script::animation::Easing::Linear,
        })
    }

    pub(crate) fn composition_easing(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
        curve: crate::script::animation::Easing,
    ) -> Result<SceneTransitionHandle, NativeError> {
        curve.validate()?;
        let Some((SceneVisualTarget::CompositionReveal { easing, .. }, _)) = context.scene_visuals.pending.get_mut(&handle.0)
        else { return Err(NativeError::message("expected an uncommitted composition reveal")); };
        *easing = curve;
        Ok(handle)
    }

    /// A scene-space blackout, below script-owned UI. Independent of background
    /// identity, so replacing a background does not reveal it before the fade.
    #[hks(name = "curtain", selector = "scene", label = "Scene Curtain", category = "Scene")]
    fn curtain(
        context: &mut StoryHostContext,
        #[hks(label = "Opacity", subtype = "factor", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] opacity: f64,
    ) -> Result<CurtainTransitionHandle, NativeError> {
        if !(0.0..=1.0).contains(&opacity) {
            return Err(NativeError::message(
                "curtain opacity must be between 0 and 1",
            ));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Curtain {
            color: [0; 3],
            opacity: opacity as f32,
            mask: None,
            softness: 0.0,
        })
    }

    /// Select the curtain pigment; time controls its opacity transition independently.
    pub(crate) fn color(
        context: &mut StoryHostContext,
        SceneTransitionHandle(id): SceneTransitionHandle,
        red: i32,
        green: i32,
        blue: i32,
    ) -> Result<SceneTransitionHandle, NativeError> {
        if ![red, green, blue]
            .iter()
            .all(|value| (0..=255).contains(value))
        {
            return Err(NativeError::message(
                "curtain color requires RGB bytes in 0..=255",
            ));
        }
        let Some((SceneVisualTarget::Curtain { color, .. }, _)) =
            context.scene_visuals.pending.get_mut(&id)
        else {
            return Err(NativeError::message(
                "color requires an uncommitted scene.curtain(...)",
            ));
        };
        *color = [red as u8, green as u8, blue as u8];
        Ok(SceneTransitionHandle(id))
    }

    /// A red-channel threshold mask, sampled as linear data across the canvas.
    pub(crate) fn dissolve(
        context: &mut StoryHostContext,
        SceneTransitionHandle(id): SceneTransitionHandle,
        texture: String,
        softness: Option<f64>,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let softness = softness.unwrap_or(0.0);
        if texture.trim().is_empty() || !(0.0..=1.0).contains(&softness) {
            return Err(NativeError::message(
                "dissolve needs a texture and softness between 0 and 1",
            ));
        }
        let Some((
            SceneVisualTarget::Curtain { mask, softness: edge, .. }
            | SceneVisualTarget::CompositionReveal { mask, softness: edge, .. },
            _,
        )) = context.scene_visuals.pending.get_mut(&id)
        else {
            return Err(NativeError::message(
                "dissolve requires an uncommitted curtain or composition reveal",
            ));
        };
        *mask = Some(texture);
        *edge = softness as f32;
        Ok(SceneTransitionHandle(id))
    }

    #[hks(name = "delay")]
    fn delay(context: &mut StoryHostContext) -> Result<DelayHandle, NativeError> {
        context.scene_visuals.begin_as(SceneVisualTarget::Delay { interruptible: false, unscaled: false })
    }

    pub(crate) fn delay_interruptible(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let Some((SceneVisualTarget::Delay { interruptible, .. }, _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("delay builder has already committed"));
        };
        *interruptible = true;
        Ok(handle)
    }

    pub(crate) fn delay_unscaled(
        context: &mut StoryHostContext,
        handle: SceneTransitionHandle,
    ) -> Result<SceneTransitionHandle, NativeError> {
        let Some((SceneVisualTarget::Delay { unscaled, .. }, _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("delay builder has already committed"));
        };
        *unscaled = true;
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    
    fn plain_effect(runtime: &mut StoryRuntime) -> StoryEffect {
        match event(runtime) {
            StoryRuntimeEvent::Effect(effect) => effect,
            other => panic!("expected untracked control/presentation effect, got {other:?}"),
        }
    }

    #[test]
    fn pending_builder_survives_save_in_modifier_argument() {
        let code = compile_story_bytecode("pending_picture.hks", r#"
            global var calls = 0
            global var iterations = 0
            fn scaleAfterSave() -> Float {
                calls += 1
                storage.save("pending_picture")
                while iterations < 5000 {
                    iterations += 1
                }
                1.75
            }
            let operation = bg("room").time(0.000000001s).scale(scaleAfterSave())
            log("submitted")
            operation.await()
            log("joined")
        "#).expect("effectful modifier helper is valid");
        let mut runtime = StoryRuntime::new(code.clone()).expect("runtime");
        let StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::SaveSlot(slot), .. } =
            event(&mut runtime) else { panic!("save must precede builder commit") };
        assert_eq!(slot, "pending_picture");
        let request = crate::script::story::ScriptRequestId(1);
        runtime.bind_effect_request(request, instance).expect("bind storage publication");
        let bytes = hiraku_script::bhson::to_vec(&runtime.snapshot_after_storage_save(request).expect("snapshot pending builder"))
            .expect("serialize draft and VM receiver");
        runtime = StoryRuntime::restore(
            code.clone(), hiraku_script::bhson::from_slice(&bytes).expect("decode pending draft"),
        ).expect("restore during modifier helper");

        let mut restored_yield = false;
        let mut submitted = None;
        for _ in 0..64 {
            match runtime.step().expect("continue modifier helper") {
                None => {
                    if !restored_yield {
                        let bytes = hiraku_script::bhson::to_vec(
                            &runtime.snapshot().expect("snapshot cooperative yield with draft"),
                        ).expect("serialize cooperative continuation");
                        runtime = StoryRuntime::restore(
                            code.clone(), hiraku_script::bhson::from_slice(&bytes).unwrap(),
                        ).expect("restore cooperative continuation");
                        restored_yield = true;
                    }
                }
                Some(StoryRuntimeEvent::TaskEffect {
                    instance,
                    effect: StoryEffect::Picture(PictureCommand::Show { path, scale, seconds, .. }),
                    ..
                }) => {
                    assert_eq!(path, "room");
                    assert_eq!(scale, [1.75; 2]);
                    assert_eq!(seconds, 1e-9);
                    submitted = Some(instance);
                    break;
                }
                other => panic!("helper must not save again or publish before commit: {other:?}"),
            }
        }
        assert!(restored_yield, "long helper must expose a cooperative yield before commit");
        let instance = submitted.expect("exactly one picture submission");
        assert_eq!(runtime.export_global("pending_picture.calls").unwrap(), Some(Value::Int(1)));
        assert_eq!(runtime.export_global("pending_picture.iterations").unwrap(), Some(Value::Int(5000)));
        assert_eq!(plain_effect(&mut runtime), StoryEffect::Log("submitted".into()));
        assert!(runtime.step().expect("await submitted picture").is_none());
        runtime.complete_task_effect(instance).expect("picture finishes");
        assert_eq!(plain_effect(&mut runtime), StoryEffect::Log("joined".into()));
        assert!(matches!(event(&mut runtime), StoryRuntimeEvent::Completed(_)),
            "restoring an uncommitted draft must not duplicate its submission");
    }

    use super::*;

    #[test]
    fn checkpoint_reissue_is_distinct_from_a_new_identical_finite_shake() {
        let code = compile_story_bytecode("shake_checkpoint.hks", r#"
            let first = scene.shake(4, 8, 10ms).time(100ms)
            scene.stopShake()
            first.await()
            scene.shake(4, 8, 10ms).time(100ms)
        "#).unwrap();
        let mut live = StoryRuntime::new(code.clone()).unwrap();
        let StoryRuntimeEvent::TaskEffect { instance: first, effect, .. } = event(&mut live)
            else { panic!("finite shake") };
        assert_eq!(plain_effect(&mut live), StoryEffect::SetPersistentCameraShake(None));
        assert!(live.step().unwrap().is_none());
        let mut restored = StoryRuntime::restore(code, live.snapshot().unwrap()).unwrap();
        assert_eq!(restored.restored_effect_instance(), Some(first));
        assert!(matches!(event(&mut restored), StoryRuntimeEvent::TaskEffect { instance, .. } if instance == first));
        restored.complete_task_effect(first).unwrap();
        assert_eq!(restored.restored_effect_instance(), None);
        assert!(matches!(event(&mut restored),
            StoryRuntimeEvent::TaskEffect { instance, effect: next, .. } if instance != first && next == effect));
    }

    use crate::script::capabilities::compile_story_bytecode;
    use crate::script::{story::{StoryRuntime, StoryRuntimeEvent}};
    use hiraku_script::Value;

    fn runtime(source: &str) -> StoryRuntime {
        StoryRuntime::new(compile_story_bytecode("test.hks", source).expect("script compiles"))
            .expect("runtime initializes")
    }

    fn event(runtime: &mut StoryRuntime) -> StoryRuntimeEvent {
        for _ in 0..100 {
            if let Some(event) = runtime.step().expect("runtime steps") {
                return event;
            }
        }
        panic!("expected a runtime event");
    }

    #[test]
    fn picture_alpha_clip_builder_commits_texture_and_world_bounds() {
        let mut runtime = runtime(
            r#"
            scene.clipRect("split", 800, 600).mask("masks/split").at(.pos(20, -10))
        "#,
        );
        let StoryRuntimeEvent::TaskEffect { effect: StoryEffect::Clip(ClipCommand::Define { region, .. }), .. } =
            event(&mut runtime)
        else {
            panic!("expected clip definition");
        };
        assert_eq!(region.mask.as_deref(), Some("masks/split"));
        assert_eq!(region.center, [20.0, -10.0]);
        assert_eq!(region.size, [800.0, 600.0]);
    }

    #[test]
    fn event_layer_fades_join_before_dialogue() {
        let mut runtime = runtime(
            r#"
            par {
                scene.picture("alice", "mask").at(.rel(50, 50)).layer(12).transition(.fade).time(50ms)
                scene.picture("bob", "cover").at(.rel(50, 50)).layer(13).transition(.fade).time(100ms)
            }.await()
            "Ready"
        "#,
        );
        let StoryRuntimeEvent::TaskEffect {
            instance: first,
            ..
        } = event(&mut runtime)
        else {
            panic!("first picture must start asynchronously")
        };
        let StoryRuntimeEvent::TaskEffect {
            instance: second,
            ..
        } = event(&mut runtime)
        else {
            panic!("second picture must start before the first completes")
        };
        assert!(runtime.step().expect("waiting for fades").is_none());
        runtime
            .complete_task_effect(first)
            .expect("first fade finishes");
        assert!(
            runtime
                .step()
                .expect("second fade is still active")
                .is_none()
        );
        runtime
            .complete_task_effect(second)
            .expect("second fade finishes");
        assert!(matches!(
            event(&mut runtime),
            StoryRuntimeEvent::Effect(StoryEffect::Say { .. })
        ));
        assert!(matches!(event(&mut runtime), StoryRuntimeEvent::Wait(_)));
    }

    #[test]
    fn delay_in_a_choice_branch_waits_for_its_timer() {
        let mut runtime = runtime("choice { option(\"A\") { delay().time(100ms).await(); log(\"after\") } }");
        assert!(matches!(event(&mut runtime), StoryRuntimeEvent::Choice { .. }));
        runtime.resume(Value::Int(0)).unwrap();
        let StoryRuntimeEvent::TaskEffect { instance, effect: delay, .. } = event(&mut runtime) else { panic!("delay") };
        assert_eq!(delay, StoryEffect::Delay { duration: Duration::from_millis(100), interruptible: false, unscaled: false });
        assert!(runtime.step().unwrap().is_none());
        runtime.complete_task_effect(instance).unwrap();
        assert_eq!(plain_effect(&mut runtime), StoryEffect::Log("after".into()));
    }
}
