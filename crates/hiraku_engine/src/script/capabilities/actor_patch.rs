//! Native detached actor patches.
use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};
use hiraku_script::{Value, native::{NativeError, NativeRegistry}};
use crate::script::actor_motion::ActorClipMotionKind;
use crate::script::animation::{AnimationSpec, Easing};
use crate::script::capabilities::{StoryHostContext, ActorIdentity, StoryEffect, duration, native_api};
use hiraku_script::ScriptDuration;
use crate::script::capabilities::geometry::{ActorPlacement, Point};
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "ActorBuilder", handle_type = 70)]
struct ActorBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "ActorOperation", handle_type = 170)]
struct ActorOperation(u64);
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ActorPatch {
    expressions: Vec<String>,
    position: Option<ActorPlacement>,
    scale: Option<f64>,
    focus: Option<bool>,
    blur: Option<f64>,
    tint: Option<[i64; 4]>,
    color_grade: Option<([i64; 4], f64, f64)>,
    rotation: Option<f64>,
    depth: Option<f64>,
    clip: Option<Option<String>>,
    dissolve_mask: Option<String>,
    dissolve_softness: Option<f64>,
    showing: Option<bool>,
    hiding: Option<bool>,
    offset: Option<Point>,
    oscillation: Option<Point>,
    jitter: Option<Point>,
    jitter_interval: f64,
    period_x: f64,
    period_y: f64,
    stopping: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    clip_motion: Option<(ActorClipMotionKind, Option<String>)>,
    time: Option<std::time::Duration>,
    easing: Option<Easing>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ActorPatchState {
    next: u64,
    pending: BTreeMap<u64, (u64, String, ActorPatch)>,
}
impl ActorPatchState {
    pub(crate) fn discard_builders(&mut self) {
        self.pending.clear();
    }
    pub(crate) fn has_pending_builders(&self) -> bool {
        !self.pending.is_empty()
    }
}
fn patch(context: &mut StoryHostContext, builder: ActorBuilder) -> Result<&mut ActorPatch, NativeError> {
    context.actors.patches.pending.get_mut(&builder.0).map(|(_, _, p)| p).ok_or_else(|| NativeError::message("actor builder already committed"))
}
pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>) {
    api::register_hks(registry).expect("actor patch API must be consistent");
    registry.removed_selector("ActorBuilder", "e", "use .pose(component); repeated .pose calls combine components").expect("removed actor builder shorthand");
    registry.removed_selector("Actor", "e", "use .pose(component); repeated .pose calls combine components").expect("removed actor shorthand");
    for (name, help) in [
        ("hide", "remove positional fade time; use .hide().time(duration), for example .hide().time(200ms)"),
        ("time", "Actor.time accepts Duration; use .time(0.3s) or .time(1s * seconds) instead of a numeric seconds argument"),
        ("oscillate", "waveform periods accept Duration, for example .oscillate(.pos(5, 5), 100ms, 200ms); total duration belongs in .time(duration)"),
        ("jitter", "waveform interval accepts Duration, for example .jitter(.pos(5, 5), 40ms); total duration belongs in .time(duration)"),
    ] {
        let builtin = registry.manifest().resolve_selector("ActorBuilder", name).expect("registered actor modifier");
        registry.set_migration_hint(builtin, help).expect("actor modifier migration hint");
    }

}
fn apply_patch(context: &mut StoryHostContext, actor: ActorIdentity, patch: ActorPatch) -> Result<(), NativeError> {
    let ActorPatch { expressions, position, scale, focus, blur, tint, color_grade, rotation, depth, clip, dissolve_mask, dissolve_softness, showing, hiding, offset, oscillation, jitter, jitter_interval, period_x, period_y, stopping, clip_motion, time, easing } = patch;
    let seconds = time.map(|value| value.as_secs_f64());
    // Validate the complete detached patch before touching presentation state.
    if position.is_some_and(|value| !value.resolve_for(context.canvas_size()).into_iter().all(f32::is_finite))
        || scale.is_some_and(|value| !value.is_finite() || !(value as f32).is_finite() || value <= 0.0)
        || rotation.is_some_and(|value| !value.is_finite() || !(value as f32).is_finite())
        || depth.is_some_and(|value| !value.is_finite() || !(0.0..=29.0).contains(&value)) {
        return Err(NativeError::message("invalid actor placement"));
    }
    if let Some(mask) = &dissolve_mask {
        if mask.is_empty() || !dissolve_softness.is_some_and(|value| value.is_finite() && (0.0..=1.0).contains(&value)) {
            return Err(NativeError::message("Actor.dissolve needs a texture and softness between 0 and 1"));
        }
    } else if dissolve_softness.is_some() {
        return Err(NativeError::message("Actor.dissolve requires a mask"));
    }
    let animation = AnimationSpec::Linear(0.3, false)
        .with_time(seconds.unwrap_or(0.3))?
        .with_easing(easing.unwrap_or(Easing::Linear))?;
    for value in [offset, oscillation, jitter].into_iter().flatten() {
        let Point::Absolute(x, y) = value else {
            return Err(NativeError::message("actor motion requires pixel coordinates: .pos(x, y)"));
        };
        crate::script::actor_motion::ActorOffset { target: [x as f32, y as f32], oscillation: None, animation }
            .validate().map_err(NativeError::message)?;
    }

    let tint = tint.map(|channels| channels.map(|value| value as f32 / 255.0));
    let color_grade = color_grade.map(|(channels, brightness, contrast)| {
        crate::script::actor_color_grade::ColorGradeSpec {
            overlay: channels.map(|value| value as f32 / 255.0),
            brightness: brightness as f32,
            contrast: contrast as f32,
        }
    });
    if let Some(grade) = color_grade {
        grade.validate().map_err(NativeError::message)?;
    }
    if blur.is_some_and(|radius| !radius.is_finite() || radius < 0.0 || radius > f32::MAX as f64) {
        return Err(NativeError::message(
            "Actor.blur requires a finite, non-negative radius",
        ));
    }
    if let Some((kind, ref motion_name)) = clip_motion
        && matches!(kind, ActorClipMotionKind::Loop | ActorClipMotionKind::OneShot)
        && motion_name.as_deref().is_none_or(|s| s.trim().is_empty())
    {
        return Err(NativeError::message("Actor motion name must not be empty"));
    }
    let appearance_only = (blur.is_some() || tint.is_some() || color_grade.is_some() || clip_motion.is_some())
        && expressions.is_empty()
        && position.is_none()
        && scale.is_none()
        && focus.is_none()
        && rotation.is_none()
        && depth.is_none()
        && clip.is_none()
        && dissolve_mask.is_none()
        && showing.is_none()
        && hiding.is_none()
        && offset.is_none()
        && oscillation.is_none()
        && jitter.is_none()
        && !stopping;

    // Visibility owns its own timeline. A hide must not create a placement
    // animation just to consume `.time`, or leave one behind for the next show.
    let hide_duration = (hiding == Some(true)).then(|| time.unwrap_or_default());

    for expression in expressions {
        native_api::native_emotion(context, actor, expression)?;
    }
    if let Some(position) = position {
        native_api::native_at(context, actor, position)?;
    }
    if let Some(scale) = scale {
        native_api::native_scale(context, actor, scale)?;
    }
    if let Some(focused) = focus {
        native_api::native_focus(context, actor, Some(focused))?;
    }
    if let Some(rotation) = rotation {
        native_api::native_actor_rotation(context, actor, rotation)?;
    }
    if let Some(depth) = depth {
        native_api::native_actor_depth(context, actor, depth)?;
    }
    if let Some(clip) = clip {
        native_api::native_actor_clip(context, actor, clip)?;
    }
    if let Some(mask) = dissolve_mask {
        native_api::native_actor_dissolve(
            context,
            actor,
            mask,
            dissolve_softness
                .ok_or_else(|| NativeError::message("Actor.dissolve requires softness"))?,
        )?;
    } else if dissolve_softness.is_some() {
        return Err(NativeError::message("Actor.dissolve requires a mask"));
    }
    if showing == Some(true) {
        native_api::native_show(context, actor)?;
    }
    if stopping {
        native_api::native_actor_stop_motion(context, actor)?;
    }
    if let Some(offset) = offset {
        native_api::native_actor_offset(context, actor, offset)?;
    }
    if let Some(amplitude) = oscillation {
        native_api::native_actor_oscillate(context, actor, amplitude, period_x, period_y)?;
    }
    if let Some(amplitude) = jitter {
        native_api::native_actor_jitter(context, actor, amplitude, jitter_interval)?;
    }
    if let Some(seconds) = seconds.filter(|_| hide_duration.is_none() && !appearance_only) {
        native_api::actor_time(context, actor, seconds)?;
    }
    if let Some(easing) = easing.filter(|_| hide_duration.is_none() && !appearance_only) {
        native_api::actor_easing(context, actor, easing)?;
    }
    if let Some(hide_duration) = hide_duration {
        native_api::native_hide(context, actor, hide_duration, easing.unwrap_or_default())?;
    }
    if let Some(radius) = blur {
        let animation = AnimationSpec::Linear(0.3, false)
            .with_time(seconds.unwrap_or(0.3))?
            .with_easing(easing.unwrap_or(Easing::Linear))?;
        let actor_id = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?
            .display_instance
            .clone();
        context.push_effect(StoryEffect::ActorBlur {
            actor_id,
            radius: radius as f32,
            animation,
        });
    }
    if let Some(color) = tint {
        let animation = AnimationSpec::Linear(0.3, false)
            .with_time(seconds.unwrap_or(0.3))?
            .with_easing(easing.unwrap_or(Easing::Linear))?;
        let actor_id = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?
            .display_instance
            .clone();
        context.push_effect(StoryEffect::ActorTint {
            actor_id,
            color,
            animation,
        });
    }
    if let Some(grade) = color_grade {
        let animation = AnimationSpec::Linear(0.3, false)
            .with_time(seconds.unwrap_or(0.3))?
            .with_easing(easing.unwrap_or(Easing::Linear))?;
        let actor_id = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?
            .display_instance
            .clone();
        context.push_effect(StoryEffect::ActorColorGrade {
            actor_id,
            grade,
            animation,
        });
    }
    context
        .commit_actor(actor.0)
        .map_err(|error| NativeError::message(error.to_string()))?;
    if hiding != Some(true)
        && let Some((kind, motion_name)) = clip_motion
    {
        context
            .push_actor_clip_motion(
                actor.0,
                kind,
                motion_name,
                time,
                easing.unwrap_or_default(),
            )
            .map_err(|error| NativeError::message(error.to_string()))?;
    }
    Ok(())
}

#[hiraku_script::hks_module(effect = effect)]
mod api {
    use crate::script::capabilities::actor_patch::{ActorBuilder, ActorClipMotionKind, ActorIdentity, ActorOperation, ActorPatch, ActorPlacement, Easing, NativeError, Point, ScriptDuration, StoryHostContext, Value, apply_patch, duration, native_api, patch};
    use crate::script::capabilities::{duration_seconds, NativeSubmission};
    use hiraku_script::TextTemplate;
    #[hks(name = "intrinsics.engine.actorBuilder")]
    fn start(context: &mut StoryHostContext, actor: ActorIdentity, speaker: String) -> Result<ActorBuilder, NativeError> {
        context.actors.actor_mut(actor.0).map_err(|error| NativeError::message(error.to_string()))?;
        context.actors.patches.next = context.actors.patches.next.checked_add(1).ok_or_else(|| NativeError::message("actor builders exhausted"))?;
        let id = context.actors.patches.next;
        context.actors.patches.pending.insert(id, (actor.0, speaker, ActorPatch::default()));
        Ok(ActorBuilder(id))
    }
    #[hks(name = "at", selector = "ActorBuilder", receiver, label = "Position", preview = "liveOverride", fluent(group = "Transform", order = 20))]
    fn actor_modifier_0(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Position")] value: ActorPlacement) -> Result<ActorBuilder, NativeError> { if !value.resolve_for(context.canvas_size()).into_iter().all(f32::is_finite) { return Err(NativeError::message("invalid actor position")); } patch(context, b)?.position = Some(value); Ok(b) }
    #[hks(name = "scale", selector = "ActorBuilder", receiver, label = "Scale", preview = "liveOverride", fluent(group = "Transform", order = 22))]
    fn actor_modifier_1(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Scale", subtype = "multiplier", range(0.001, 100.0, step = 0.01, soft_min = 0.1, soft_max = 4.0, decimals = 2), seed = 1.0)] value: f64) -> Result<ActorBuilder, NativeError> { if !value.is_finite() || !(value as f32).is_finite() || value <= 0.0 { return Err(NativeError::message("invalid actor scale")); } patch(context, b)?.scale = Some(value); Ok(b) }
    #[hks(name = "rotation", selector = "ActorBuilder", receiver, label = "Rotation", preview = "liveOverride", fluent(group = "Transform", order = 26))]
    fn actor_modifier_2(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Degrees", subtype = "angleDeg", range(-3600.0, 3600.0, step = 1.0, soft_min = -180.0, soft_max = 180.0, decimals = 1), seed = 0.0)] value: f64) -> Result<ActorBuilder, NativeError> { if !value.is_finite() || !(value as f32).is_finite() { return Err(NativeError::message("invalid actor rotation")); } patch(context, b)?.rotation = Some(value); Ok(b) }
    #[hks(name = "depth", selector = "ActorBuilder", receiver, label = "Depth", preview = "liveOverride", fluent(group = "Transform", order = 28))]
    fn actor_modifier_3(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Depth", range(0.0, 29.0, step = 0.1, soft_min = 0.0, soft_max = 29.0, decimals = 1), seed = 0.0)] value: f64) -> Result<ActorBuilder, NativeError> { if !value.is_finite() || !(0.0..=29.0).contains(&value) { return Err(NativeError::message("invalid actor depth")); } patch(context, b)?.depth = Some(value); Ok(b) }
    #[hks(name = "easing", selector = "ActorBuilder", receiver, label = "Easing", fluent(group = "Timing", order = 62))]
    fn actor_modifier_4(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Easing", subtype = "easing")] value: Easing) -> Result<ActorBuilder, NativeError> { value.validate().map_err(|error| NativeError::message(error.to_string()))?; patch(context, b)?.easing = Some(value); Ok(b) }
    #[hks(name = "clip", selector = "ActorBuilder", receiver, label = "Clip", fluent(group = "Appearance", order = 44))]
    fn actor_modifier_5(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Region")] value: Option<String>) -> Result<ActorBuilder, NativeError> { patch(context, b)?.clip = Some(value); Ok(b) }
    #[hks(name = "pose", selector = "ActorBuilder", receiver, label = "Poses", preview = "liveOverride", fluent(group = "Character", repeatable, order = 10))]
    fn actor_modifier_6(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Pose", asset = "characterPose")] value: String) -> Result<ActorBuilder, NativeError> { let p = patch(context, b)?; p.expressions.retain(|v| v != &value); p.expressions.push(value); Ok(b) }
    #[hks(name = "focus", selector = "ActorBuilder", receiver, label = "Focus", fluent(group = "Appearance", order = 48))]
    fn actor_modifier_7(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Focused")] value: Option<bool>) -> Result<ActorBuilder, NativeError> { patch(context, b)?.focus = Some(value.unwrap_or(true)); Ok(b) }
    #[hks(name = "blur", selector = "ActorBuilder", receiver, label = "Blur", fluent(group = "Appearance", order = 42))]
    fn actor_modifier_8(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Radius", subtype = "pixel", range(0.0, 128.0, step = 0.5, soft_min = 0.0, soft_max = 32.0, decimals = 1), seed = 0.0)] radius: f64) -> Result<ActorBuilder, NativeError> { if !radius.is_finite() || radius < 0.0 || radius > f32::MAX as f64 { return Err(NativeError::message("Actor.blur requires a finite, non-negative radius")); } patch(context, b)?.blur = Some(radius); Ok(b) }
    #[hks(name = "tint", selector = "ActorBuilder", receiver, label = "Tint", fluent(group = "Appearance", order = 40))]
    fn actor_modifier_9(
        context: &mut StoryHostContext,
        b: ActorBuilder,
        #[hks(label = "Red", range(0, 255, step = 1), seed = 255)] red: i64,
        #[hks(label = "Green", range(0, 255, step = 1), seed = 255)] green: i64,
        #[hks(label = "Blue", range(0, 255, step = 1), seed = 255)] blue: i64,
        #[hks(label = "Alpha", range(0, 255, step = 1), seed = 255)] alpha: i64,
    ) -> Result<ActorBuilder, NativeError> { let values = [red, green, blue, alpha]; if values.iter().any(|v| !(0..=255).contains(v)) { return Err(NativeError::message("Actor.tint requires four color bytes in 0..255")); } patch(context, b)?.tint = Some(values); Ok(b) }
    #[hks(name = "colorGrade", selector = "ActorBuilder", receiver, label = "Color Grade", fluent(group = "Appearance", order = 46))]
    fn actor_modifier_color_grade(
        context: &mut StoryHostContext,
        b: ActorBuilder,
        #[hks(label = "Red", range(0, 255, step = 1), seed = 255)] red: i64,
        #[hks(label = "Green", range(0, 255, step = 1), seed = 255)] green: i64,
        #[hks(label = "Blue", range(0, 255, step = 1), seed = 255)] blue: i64,
        #[hks(label = "Alpha", range(0, 255, step = 1), seed = 255)] alpha: i64,
        #[hks(label = "Brightness", range(-1.0, 1.0, step = 0.01, decimals = 2), seed = 0.0)] brightness: f64,
        #[hks(label = "Contrast", range(-1.0, 1.0, step = 0.01, decimals = 2), seed = 0.0)] contrast: f64,
    ) -> Result<ActorBuilder, NativeError> {
        let values = [red, green, blue, alpha];
        if values.iter().any(|v| !(0..=255).contains(v)) || !brightness.is_finite() || !(-1.0..=1.0).contains(&brightness) || !contrast.is_finite() || !(-1.0..=1.0).contains(&contrast) {
            return Err(NativeError::message("Actor.colorGrade requires four bytes in 0..255 and brightness/contrast in -1..1"));
        }
        patch(context, b)?.color_grade = Some((values, brightness, contrast));
        Ok(b)
    }
    #[hks(name = "dissolve", selector = "ActorBuilder", receiver, label = "Dissolve Mask", fluent(group = "Timing", order = 64))]
    fn actor_modifier_10(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Mask", asset = "texture")] mask: String, #[hks(label = "Softness", subtype = "factor", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.1)] softness: f64) -> Result<ActorBuilder, NativeError> { if mask.is_empty() || !softness.is_finite() || !(0.0..=1.0).contains(&softness) { return Err(NativeError::message("Actor.dissolve needs a texture and softness between 0 and 1")); } let p = patch(context, b)?; p.dissolve_mask = Some(mask); p.dissolve_softness = Some(softness); Ok(b) }
    #[hks(name = "show", selector = "ActorBuilder", receiver, label = "Show", fluent(group = "Character", order = 15))]
    fn actor_modifier_11(context: &mut StoryHostContext, b: ActorBuilder) -> Result<ActorBuilder, NativeError> { let p = patch(context, b)?; p.showing = Some(true); p.hiding = None; Ok(b) }
    #[hks(name = "hide", selector = "ActorBuilder", receiver, label = "Hide", fluent(group = "Character", order = 16))]
    fn actor_modifier_12(context: &mut StoryHostContext, b: ActorBuilder) -> Result<ActorBuilder, NativeError> { let p = patch(context, b)?; p.showing = Some(false); p.hiding = Some(true); Ok(b) }
    #[hks(name = "time", selector = "ActorBuilder", receiver, label = "Duration", fluent(group = "Timing", order = 60))]
    fn actor_modifier_13(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<ActorBuilder, NativeError> { let value = duration(value)?; patch(context, b)?.time = Some(value); Ok(b) }
    #[hks(name = "offset", selector = "ActorBuilder", receiver, label = "Offset", fluent(group = "Transform", order = 24))]
    fn actor_modifier_14(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Offset")] value: Point) -> Result<ActorBuilder, NativeError> { let Point::Absolute(x, y) = value else { return Err(NativeError::message("actor motion requires .pos(x, y)")); }; if [x, y].iter().any(|v| !v.is_finite() || v.abs() > 100000.0) { return Err(NativeError::message("invalid actor motion coordinates")); } let p = patch(context, b)?; p.offset = None; p.oscillation = None; p.jitter = None; p.stopping = false; p.offset = Some(value); Ok(b) }
    #[hks(name = "oscillate", selector = "ActorBuilder", receiver, label = "Oscillate", fluent(group = "Motion", order = 80))]
    fn actor_modifier_15(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Amplitude")] value: Point, #[hks(label = "Period X")] period_x: ScriptDuration, #[hks(label = "Period Y")] period_y: ScriptDuration) -> Result<ActorBuilder, NativeError> { let period_x = duration_seconds(period_x)?; let period_y = duration_seconds(period_y)?; if period_x <= 0.0 || period_y <= 0.0 { return Err(NativeError::message("actor periods must be positive")); } let Point::Absolute(x, y) = value else { return Err(NativeError::message("actor motion requires .pos(x, y)")); }; if [x, y].iter().any(|v| !v.is_finite() || v.abs() > 100000.0) { return Err(NativeError::message("invalid actor motion coordinates")); } let p = patch(context, b)?; p.offset = None; p.oscillation = None; p.jitter = None; p.stopping = false; p.oscillation = Some(value);p.period_x = period_x; p.period_y = period_y; Ok(b) }
    #[hks(name = "jitter", selector = "ActorBuilder", receiver, label = "Jitter", fluent(group = "Motion", order = 82))]
    fn actor_modifier_16(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Amplitude")] value: Point, #[hks(label = "Interval")] interval: ScriptDuration) -> Result<ActorBuilder, NativeError> { let interval = duration_seconds(interval)?; if interval <= 0.0 { return Err(NativeError::message("actor interval must be positive")); } let Point::Absolute(x, y) = value else { return Err(NativeError::message("actor motion requires .pos(x, y)")); }; if [x, y].iter().any(|v| !v.is_finite() || v.abs() > 100000.0) { return Err(NativeError::message("invalid actor motion coordinates")); } let p = patch(context, b)?; p.offset = None; p.oscillation = None; p.jitter = None; p.stopping = false; p.jitter = Some(value);p.jitter_interval = interval; Ok(b) }
    #[hks(name = "stopMotion", selector = "ActorBuilder", receiver, label = "Stop Motion", fluent(group = "Motion", order = 86))]
    fn actor_modifier_17(context: &mut StoryHostContext, b: ActorBuilder) -> Result<ActorBuilder, NativeError> { let p = patch(context, b)?; p.offset = None; p.oscillation = None; p.jitter = None; p.clip_motion = None; p.stopping = true; Ok(b) }
    #[hks(name = "motion", selector = "ActorBuilder", receiver, label = "Motion", fluent(group = "Motion", order = 76))]
    fn actor_modifier_motion(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Motion", asset = "characterMotion")] name: String) -> Result<ActorBuilder, NativeError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(NativeError::message("Actor.motion requires a non-empty motion name"));
        }
        let p = patch(context, b)?;
        p.clip_motion = Some((ActorClipMotionKind::Loop, Some(trimmed.to_string())));
        Ok(b)
    }
    #[hks(name = "play", selector = "ActorBuilder", receiver, label = "Play Clip", fluent(group = "Motion", order = 78))]
    fn actor_modifier_play(context: &mut StoryHostContext, b: ActorBuilder, #[hks(label = "Motion", asset = "characterMotion")] name: String) -> Result<ActorBuilder, NativeError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(NativeError::message("Actor.play requires a non-empty motion name"));
        }
        let p = patch(context, b)?;
        p.clip_motion = Some((ActorClipMotionKind::OneShot, Some(trimmed.to_string())));
        Ok(b)
    }
    #[hks(name = "clearMotion", selector = "ActorBuilder", receiver, label = "Clear Motion", fluent(group = "Motion", order = 88))]
    fn actor_modifier_clear_motion(context: &mut StoryHostContext, b: ActorBuilder) -> Result<ActorBuilder, NativeError> {
        let p = patch(context, b)?;
        p.clip_motion = Some((ActorClipMotionKind::Clear, None));
        Ok(b)
    }
    #[hks(name = "commit", selector = "ActorBuilder", receiver, statement_commit)]
    fn commit(context: &mut StoryHostContext, b: ActorBuilder) -> Result<ActorOperation, NativeError> {
        let (actor, _, patch) = context.actors.patches.pending.remove(&b.0).ok_or_else(|| NativeError::message("actor builder already committed"))?;
        let start = context.commands.len();
        apply_patch(context, ActorIdentity(actor), patch)?;
        let effects = context.commands.drain(start..).map(|submission| match submission {
            NativeSubmission::Effect(effect) => effect,
            _ => unreachable!("applying an actor patch only publishes its detached effects"),
        }).collect::<Vec<_>>();
        let id = context.submit_operation(effects, Value::Unit)?;
        context.register_operation_kind(id, 170)?;
        Ok(ActorOperation(id))
    }
    #[hks(name = "intrinsics.engine.actorBuilderSay", effect = control)]
    fn say_builder(context: &mut StoryHostContext, builder: ActorBuilder, text: TextTemplate) -> Result<(), NativeError> {
        let (_, speaker, patch) = context.actors.patches.pending.get_mut(&builder.0)
            .ok_or_else(|| NativeError::message("actor builder already committed"))?;
        let speaker = speaker.clone();
        if patch.showing.is_none() && patch.hiding.is_none() {
            patch.showing = Some(true);
        }
        commit(context, builder)?;
        native_api::native_say(context, TextTemplate(speaker.into()), text)
    }
    #[hks(name = "await", selector = "ActorBuilder", receiver, effect = control)]
    fn await_builder(context: &mut StoryHostContext, b: ActorBuilder) -> Result<(), NativeError> { let op = commit(context, b)?; await_operation(context, op) }
    #[hks(name = "await", selector = "ActorOperation", receiver, effect = control)]
    fn await_operation(context: &mut StoryHostContext, op: ActorOperation) -> Result<(), NativeError> { context.validate_operation_kind(op.0, 170)?; context.await_operation(op.0) }
    #[hks(name = "cancel", selector = "ActorOperation", receiver, effect = control)]
    fn cancel(context: &mut StoryHostContext, op: ActorOperation) -> Result<(), NativeError> { context.validate_operation_kind(op.0, 170)?; context.cancel_operation(op.0) }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::capabilities::compile_story_bytecode;
    use crate::script::{story::{StoryRuntime, StoryRuntimeEvent}};

    #[test]
    fn actor_placement_keeps_slots_distinct_and_pose_components_composable() {
        for (placement, expected) in [
            (".left", [-600.0, -200.0]),
            (".center", [0.0, -200.0]),
            (".right", [600.0, -200.0]),
            (".pos(25, 50)", [25.0, 50.0]),
            (".rel(25, 50)", [-480.0, 0.0]),
            ("Point.rel(100, 100)", [960.0, 540.0]),
            ("ActorSlot.left", [-600.0, -200.0]),
        ] {
            let code = compile_story_bytecode("placement.hks", &format!(
                "char(\"alice\").at({placement}).pose(\"body\").pose(\"happy\").pose(\"body\").show()"
            )).expect("typed actor placement");
            let mut runtime = StoryRuntime::new(code).expect("runtime");
            let Some(StoryRuntimeEvent::TaskEffect { effect: StoryEffect::ShowCharacter { position, expressions, .. }, .. }) =
                runtime.step().expect("actor placement")
            else { panic!("expected actor show for {placement}"); };
            assert_eq!(position, expected, "{placement}");
            assert_eq!(expressions, ["happy", "body"]);
        }
        for source in [
            "char(\"alice\").offset(.left)",
            "char(\"alice\").oscillate(.center, 1s, 1s)",
            "char(\"alice\").jitter(.right, 1s)",
            "char(\"alice\").e(\"happy\")",
            "char(\"alice\").show().e(\"happy\")",
        ] { assert!(compile_story_bytecode("geometry-rejection.hks", source).is_err(), "{source}"); }
        for motion in ["offset(.rel(50, 50))", "oscillate(.rel(1, 1), 1s, 1s)", "jitter(.rel(1, 1), 1s)"] {
            let code = compile_story_bytecode("motion.hks", &format!("char(\"alice\").{motion}")).expect("Point signature");
            let mut runtime = StoryRuntime::new(code).expect("runtime");
            assert!(runtime.step().expect_err("motion remains absolute-only").to_string().contains("actor motion"));
        }
    }

    #[test]
    fn tint_rejects_out_of_range_bytes_before_submitting_effects() {
        let code = compile_story_bytecode("test.hks", "char(\"alice\").tint(256, 0, 0, 255)")
            .expect("integer signature");
        let mut runtime = StoryRuntime::new(code).expect("runtime");
        let error = runtime.step().expect_err("invalid color byte");
        assert!(error.to_string().contains("0..255"));
        assert!(
            compile_story_bytecode("test.hks", "char(\"alice\").tint(\"red\", 0, 0, 255)").is_err()
        );
    }

    #[test]
    fn color_grade_accepts_int_bytes_and_float_light_adjustments() {
        for source in [
            "char(\"thim\").colorGrade(111, 63, 63, 191, 0, 0).blur(0).tint(255, 255, 255, 255).time(0ms)",
            "char(\"thim\").colorGrade(0, 38, 181, 165, -0.098, -0.25).blur(0).tint(255, 255, 255, 255).time(0ms)",
        ] {
            let code = compile_story_bytecode("grade.hks", source).expect("compile colorGrade");
            let mut runtime = StoryRuntime::new(code).expect("runtime");
            let mut saw_grade = false;
            while let Some(ev) = runtime.step().expect("step colorGrade") {
                if matches!(ev, StoryRuntimeEvent::TaskEffect { effect: StoryEffect::ActorColorGrade { .. }, .. }) {
                    saw_grade = true;
                }
            }
            assert!(saw_grade, "expected ActorColorGrade effect for {source}");
        }
    }

    #[test]
    fn actor_dissolve_is_a_one_shot_typed_show_modifier() {
        let code = compile_story_bytecode(
            "test.hks",
            "char(\"alice\").dissolve(\"rule/door\", 0.25).show().time(0.5s).await()",
        )
        .expect("compile actor dissolve");
        let mut runtime = StoryRuntime::new(code).expect("runtime");
        assert!(matches!(
            runtime.step().expect("submit actor dissolve"),
            Some(StoryRuntimeEvent::TaskEffect {
                effect: StoryEffect::ShowCharacter {
                    dissolve: Some((ref path, softness)), ..
                }, ..
            }) if path == "rule/door" && (softness - 0.25).abs() < f32::EPSILON
        ));
    }

    #[test]
    fn hide_time_controls_visibility_in_either_modifier_order() {
        for (modifiers, duration) in [
            (".hide().time(0.4s)", 400),
            (".time(0.4s).hide()", 400),
            (".at(.right).time(0.4s).hide()", 400),
            (".hide().time(200ms).time(0s)", 0),
            (".hide().time(120s)", 120000),
        ] {
            let code = compile_story_bytecode(
                "test.hks",
                &format!("let alice = char(\"alice\")\nalice{modifiers}.await()\nalice.show()"),
            )
            .expect("typed actor visibility");
            let mut runtime = StoryRuntime::new(code).expect("runtime");
            let Some(StoryRuntimeEvent::TaskEffect { instance, effect, .. }) = runtime.step().expect("hide") else { panic!("expected awaitable hide: {modifiers}"); };
            assert!(
                matches!(&effect, StoryEffect::HideCharacter { duration: actual, .. } if *actual == std::time::Duration::from_millis(duration)),
                "{modifiers}: {effect:?}"
            );
            runtime.complete_task_effect(instance)
                .expect("complete hide");
            let Some(StoryRuntimeEvent::TaskEffect { effect: StoryEffect::ShowCharacter {
                placement_animation,
                ..
            }, .. }) = runtime.step().expect("show")
            else {
                panic!("expected show");
            };
            assert!(
                placement_animation.is_none(),
                "hide timing must not leak into show"
            );
        }
    }

    #[test]
    fn older_actor_hide_effect_deserializes_as_linear() {
        let effect = StoryEffect::HideCharacter {
            actor_id: Some("cat".into()), duration: std::time::Duration::from_millis(400), easing: Easing::Linear,
        };
        let restored: StoryEffect = hiraku_script::hson::from_str(
            r#".{HideCharacter: .{actor_id: "cat", duration: .{secs: 0, nanos: 400000000}}}"#,
        ).expect("restore hide saved before visibility easing");
        assert_eq!(restored, effect);
    }

    #[test]
    fn actor_motion_and_play_emit_typed_clip_effects_and_preserve_stop_motion_compat() {
        let code = compile_story_bytecode(
            "actor_clip_motion.hks",
            r#"
            let hero = char("hero")
            hero.at(.center).motion("idle").show()
            hero.motion("thinking").time(0s).await()
            hero.play("nod").time(250ms).await()
            hero.clearMotion().time(120ms)
            hero.stopMotion()
            "#,
        )
        .expect("compile unified actor motion & play API");
        let mut runtime = StoryRuntime::new(code).expect("runtime");

        // 1) `hero.at(.center).motion("idle").show()` -> ShowCharacter then ActorClipMotion(Loop, None)
        let Some(StoryRuntimeEvent::TaskEffect {
            instance: show_inst,
            effect: StoryEffect::ShowCharacter { actor_id, .. },
            ..
        }) = runtime.step().expect("step show")
        else {
            panic!("expected ShowCharacter first");
        };
        assert_eq!(actor_id, "hero");
        let Some(StoryRuntimeEvent::TaskEffect {
            instance: idle_inst,
            effect:
                StoryEffect::ActorClipMotion {
                    actor_id,
                    character_name,
                    motion,
                    kind,
                    duration,
                    ..
                },
            ..
        }) = runtime.step().expect("step initial motion")
        else {
            panic!("expected ActorClipMotion after ShowCharacter");
        };
        assert_eq!(actor_id, "hero");
        assert_eq!(character_name, "hero");
        assert_eq!(motion.as_deref(), Some("idle"));
        assert_eq!(kind, ActorClipMotionKind::Loop);
        assert_eq!(duration, None);
        runtime.complete_task_effect(show_inst).unwrap();
        runtime.complete_task_effect(idle_inst).unwrap();

        // 2) `hero.motion("thinking").time(0s).await()` -> instant cut (`Some(0s)`) without `!actor.dirty` error
        let Some(StoryRuntimeEvent::TaskEffect {
            instance: cut_inst,
            effect:
                StoryEffect::ActorClipMotion {
                    motion,
                    kind,
                    duration,
                    ..
                },
            ..
        }) = runtime.step().expect("step instant motion cut")
        else {
            panic!("expected instant cut ActorClipMotion");
        };
        assert_eq!(motion.as_deref(), Some("thinking"));
        assert_eq!(kind, ActorClipMotionKind::Loop);
        assert_eq!(duration, Some(std::time::Duration::ZERO));
        assert!(
            runtime.step().expect("awaiting transition").is_none(),
            ".await() must wait until transition completes"
        );
        runtime.complete_task_effect(cut_inst).unwrap();

        // 3) `hero.play("nod").time(250ms).await()` -> finite one-shot clip
        let Some(StoryRuntimeEvent::TaskEffect {
            instance: play_inst,
            effect:
                StoryEffect::ActorClipMotion {
                    motion,
                    kind,
                    duration,
                    ..
                },
            ..
        }) = runtime.step().expect("step one-shot play")
        else {
            panic!("expected one-shot ActorClipMotion");
        };
        assert_eq!(motion.as_deref(), Some("nod"));
        assert_eq!(kind, ActorClipMotionKind::OneShot);
        assert_eq!(duration, Some(std::time::Duration::from_millis(250)));
        runtime.complete_task_effect(play_inst).unwrap();

        // 4) `hero.clearMotion().time(120ms)` -> Clear clip motion
        let Some(StoryRuntimeEvent::TaskEffect {
            instance: clear_inst,
            effect:
                StoryEffect::ActorClipMotion {
                    motion,
                    kind,
                    duration,
                    ..
                },
            ..
        }) = runtime.step().expect("step clearMotion")
        else {
            panic!("expected clear ActorClipMotion");
        };
        assert!(motion.is_none());
        assert_eq!(kind, ActorClipMotionKind::Clear);
        assert_eq!(duration, Some(std::time::Duration::from_millis(120)));
        runtime.complete_task_effect(clear_inst).unwrap();

        // 5) `hero.stopMotion()` -> backward-compatible StopActorMotion
        let Some(StoryRuntimeEvent::TaskEffect {
            effect: StoryEffect::StopActorMotion { actor_id },
            ..
        }) = runtime.step().expect("step stopMotion")
        else {
            panic!("expected StopActorMotion");
        };
        assert_eq!(actor_id, "hero");
    }

    #[test]
    fn scene_snapshot_persists_actor_clip_motions_and_omits_when_empty() {
        use crate::script::actor_motion::ActorClipMotionState;
        use crate::state::SceneSnapshot;

        let default_snap = SceneSnapshot::default();
        let encoded_empty = hiraku_script::hson::to_string(&default_snap).expect("encode default");
        assert!(
            !encoded_empty.contains("actor_clip_motions"),
            "empty actor_clip_motions must be omitted for legacy snapshot parity"
        );
        let decoded_legacy: SceneSnapshot =
            hiraku_script::hson::from_str(&encoded_empty).expect("decode legacy snapshot");
        assert!(decoded_legacy.actor_clip_motions.is_empty());

        let mut snap = SceneSnapshot::default();
        let mut state = ActorClipMotionState::default();
        state.apply_command(
            3,
            "hero".into(),
            Some("idle".into()),
            ActorClipMotionKind::Loop,
        );
        state.finish_transition_or_one_shot();
        snap.actor_clip_motions.insert("hero".into(), state);

        let encoded = hiraku_script::hson::to_string(&snap).expect("encode clip motion snapshot");
        let restored: SceneSnapshot =
            hiraku_script::hson::from_str(&encoded).expect("decode clip motion snapshot");
        assert_eq!(
            restored.actor_clip_motions["hero"].motion.as_deref(),
            Some("idle")
        );
        assert_eq!(restored.actor_clip_motions["hero"].revision, 3);
        assert!(restored.actor_clip_motions["hero"].finished);
    }
}
