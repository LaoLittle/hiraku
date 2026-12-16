//! Procedural and expression-sequence motions for `Layered2d` actors.
//!
//! Procedural presets (`"breathe"`, `"bob"`, `"sway"`, `"nod"`, `"bounce"`, `"pulse"`)
//! evaluate smooth displacement and scale factors applied to `CompositeDisplay` in
//! [`super::character_composite`] so logical part transforms and [`crate::state::SpriteSnapshot`]
//! coordinates remain 100% drift-free across save/restore cycles. Expression-frame
//! sequences defined in `.hson` step through declared character expressions on
//! [`crate::scene::playback::StoryTime`].

use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};
use std::time::Duration;

use bevy::prelude::*;

use crate::{
    scene::{AnimationState, StageState, complete_missing_animation},
    script::story::AnimationId,
};

pub(crate) const DEFAULT_LAYERED_MOTION_FADE: Duration = Duration::from_millis(180);
const DEFAULT_FRAME_STEP_SECS: f32 = 0.14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProceduralPreset {
    Breathe,
    Bob,
    Sway,
    Nod,
    Bounce,
    Pulse,
}

impl ProceduralPreset {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let name = trimmed.strip_prefix("procedural:").unwrap_or(trimmed);
        match name.to_ascii_lowercase().as_str() {
            "breathe" | "idle_breathe" | "breathing" => Some(Self::Breathe),
            "bob" | "idle_bob" => Some(Self::Bob),
            "sway" | "idle_sway" => Some(Self::Sway),
            "nod" => Some(Self::Nod),
            "bounce" | "hop" => Some(Self::Bounce),
            "pulse" => Some(Self::Pulse),
            _ => None,
        }
    }

    pub(crate) fn base_period_secs(self) -> f32 {
        match self {
            Self::Breathe => 3.2,
            Self::Bob => 1.4,
            Self::Sway => 2.8,
            Self::Nod => 0.55,
            Self::Bounce => 0.5,
            Self::Pulse => 1.2,
        }
    }

    /// Evaluates `(offset_xy_pixels, uniform_scale_multiplier_delta)` at normalized
    /// cycle phase `phase` (`0.0..1.0`).
    pub(crate) fn evaluate(self, phase: f32) -> (Vec2, f32) {
        let p = phase.clamp(0.0, 1.0);
        match self {
            Self::Breathe => {
                // Smooth cosine rise-and-fall starting at 0 at phase=0: `0.5 * (1 - cos(2pi*p))`
                let wave = 0.5 * (1.0 - (p * TAU).cos());
                (Vec2::new(0.0, wave * 4.0), wave * 0.008)
            }
            Self::Bob => {
                let y = (p * TAU).sin() * 6.5;
                let x = (p * TAU * 0.5).sin() * 1.5;
                (Vec2::new(x, y), 0.0)
            }
            Self::Sway => {
                let x = (p * TAU).sin() * 6.0;
                let y = -0.5 * (1.0 - (p * TAU * 2.0).cos()) * 1.8;
                (Vec2::new(x, y), 0.0)
            }
            Self::Nod => {
                let envelope = (p * PI).sin();
                let y = -(p * TAU).sin().abs() * 10.0 * envelope;
                (Vec2::new(0.0, y), 0.0)
            }
            Self::Bounce => {
                let y = (p * PI).sin().max(0.0) * 18.0;
                (Vec2::new(0.0, y), (p * PI).sin().max(0.0) * 0.012)
            }
            Self::Pulse => {
                let s = (p * PI).sin().max(0.0) * 0.025;
                (Vec2::ZERO, s)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum LayeredMotionKind {
    Procedural(ProceduralPreset),
    ExpressionSequence {
        frames: Vec<String>,
        frame_duration: f32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayeredMotionSpec {
    pub(crate) id: String,
    pub(crate) kind: LayeredMotionKind,
    pub(crate) looped: bool,
    pub(crate) speed: f32,
}

impl LayeredMotionSpec {
    pub(crate) fn from_clip_str(
        id: &str,
        clip: &str,
        looped: bool,
        speed: f32,
    ) -> Option<Self> {
        let speed = if speed.is_finite() && speed > 0.0 {
            speed
        } else {
            1.0
        };
        if let Some(preset) = ProceduralPreset::parse(clip).or_else(|| ProceduralPreset::parse(id))
        {
            return Some(Self {
                id: id.to_owned(),
                kind: LayeredMotionKind::Procedural(preset),
                looped,
                speed,
            });
        }
        let frames: Vec<String> = clip
            .split([',', ';', '|'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if frames.is_empty() {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            kind: LayeredMotionKind::ExpressionSequence {
                frames,
                frame_duration: (DEFAULT_FRAME_STEP_SECS / speed).max(0.02),
            },
            looped,
            speed,
        })
    }

    pub(crate) fn cycle_duration(&self) -> f32 {
        let speed = self.speed.max(0.01);
        match &self.kind {
            LayeredMotionKind::Procedural(preset) => (preset.base_period_secs() / speed).max(0.05),
            LayeredMotionKind::ExpressionSequence {
                frames,
                frame_duration,
            } => (frames.len().max(1) as f32 * *frame_duration).max(0.05),
        }
    }
}

/// Sampled composite offset and uniform scale factor for a `Layered2d` actor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayeredCompositeSample {
    pub(crate) offset: Vec2,
    pub(crate) scale_factor: f32,
}

impl Default for LayeredCompositeSample {
    fn default() -> Self {
        Self {
            offset: Vec2::ZERO,
            scale_factor: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
struct ActiveLayeredTrack {
    spec: LayeredMotionSpec,
    elapsed: f32,
    looped: bool,
    weight: f32,
    base_weight: f32,
    last_emitted_frame: Option<usize>,
}

impl ActiveLayeredTrack {
    fn sample_procedural(&self) -> (Vec2, f32) {
        let LayeredMotionKind::Procedural(preset) = self.spec.kind else {
            return (Vec2::ZERO, 0.0);
        };
        let dur = self.spec.cycle_duration();
        let phase = if self.looped {
            (self.elapsed / dur).rem_euclid(1.0)
        } else {
            (self.elapsed / dur).clamp(0.0, 1.0)
        };
        let (off, dscale) = preset.evaluate(phase);
        // Smoothly taper finite one-shot procedural waves back to 0 at completion.
        let tail = if !self.looped && phase > 0.8 {
            ((1.0 - phase) / 0.2).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let w = self.weight * tail;
        (off * w, dscale * w)
    }

    fn current_expression_frame(&mut self) -> Option<(String, Duration)> {
        let LayeredMotionKind::ExpressionSequence {
            frames,
            frame_duration,
        } = &self.spec.kind
        else {
            return None;
        };
        if frames.is_empty() {
            return None;
        }
        let raw_idx = (self.elapsed / frame_duration.max(0.01)).floor().max(0.0) as usize;
        let idx = if self.looped {
            raw_idx % frames.len()
        } else {
            raw_idx.min(frames.len() - 1)
        };
        if self.last_emitted_frame != Some(idx) {
            self.last_emitted_frame = Some(idx);
            let fade = Duration::from_secs_f32((*frame_duration * 0.45).clamp(0.0, 0.12));
            return Some((frames[idx].clone(), fade));
        }
        None
    }
}

#[derive(Clone, Debug)]
struct WeightRamp {
    elapsed: f32,
    duration: f32,
    stopping: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LayeredActorMotionMachine {
    current_motion: Option<String>,
    outgoing: Vec<ActiveLayeredTrack>,
    primary: Option<ActiveLayeredTrack>,
    ramp: Option<WeightRamp>,
    after_bridge: Option<(LayeredMotionSpec, Duration, bool, Option<AnimationId>)>,
    completion_on_ramp: Option<AnimationId>,
    completion_on_end: Option<AnimationId>,
}

impl LayeredActorMotionMachine {
    pub(crate) fn current_motion(&self) -> Option<&str> {
        if let Some((target, _, _, _)) = &self.after_bridge {
            Some(target.id.as_str())
        } else {
            self.current_motion.as_deref()
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.primary.is_some() || !self.outgoing.is_empty() || self.ramp.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_motion(
        &mut self,
        target: LayeredMotionSpec,
        requested_fade: Option<Duration>,
        default_fade: Duration,
        bridge: Option<(LayeredMotionSpec, Duration, Duration)>,
        one_shot: bool,
        animation_id: Option<AnimationId>,
        completed: &mut Vec<AnimationId>,
    ) {
        if !one_shot
            && target.looped
            && self.current_motion.as_deref() == Some(target.id.as_str())
            && self.ramp.is_none()
            && self.after_bridge.is_none()
            && self.completion_on_end.is_none()
            && self.primary.is_some()
        {
            if let Some(id) = animation_id {
                completed.push(id);
            }
            return;
        }

        self.settle_pending_tokens(completed);

        let instant = requested_fade == Some(Duration::ZERO);
        if !instant
            && self.primary.is_some()
            && self.ramp.is_none()
            && self.after_bridge.is_none()
            && let Some((mut bridge_spec, entry_fade, exit_fade)) = bridge
        {
            bridge_spec.looped = false;
            self.install_track(bridge_spec, false, entry_fade);
            self.after_bridge = Some((target, exit_fade, one_shot, animation_id));
            return;
        }

        let fade = if instant {
            Duration::ZERO
        } else {
            requested_fade.unwrap_or(default_fade)
        };
        let looped = !one_shot && target.looped;
        self.current_motion = Some(target.id.clone());
        self.install_track(target, looped, fade);
        if one_shot {
            self.completion_on_end = animation_id;
        } else if self.ramp.is_none() {
            if let Some(id) = animation_id {
                completed.push(id);
            }
        } else {
            self.completion_on_ramp = animation_id;
        }
    }

    pub(crate) fn stop(
        &mut self,
        fade: Duration,
        animation_id: Option<AnimationId>,
        completed: &mut Vec<AnimationId>,
    ) {
        self.settle_pending_tokens(completed);
        let secs = fade.as_secs_f32();
        if secs <= 0.0 || (self.primary.is_none() && self.outgoing.is_empty()) {
            self.primary = None;
            self.outgoing.clear();
            self.ramp = None;
            self.current_motion = None;
            if let Some(id) = animation_id {
                completed.push(id);
            }
            return;
        }
        let mut all = std::mem::take(&mut self.outgoing);
        if let Some(mut p) = self.primary.take() {
            p.base_weight = p.weight;
            all.push(p);
        }
        for t in &mut all {
            t.base_weight = t.weight;
        }
        self.outgoing = all;
        self.current_motion = None;
        self.ramp = Some(WeightRamp {
            elapsed: 0.0,
            duration: secs,
            stopping: true,
        });
        self.completion_on_ramp = animation_id;
    }

    fn settle_pending_tokens(&mut self, completed: &mut Vec<AnimationId>) {
        if let Some((_, _, _, Some(id))) = self.after_bridge.take() {
            completed.push(id);
        }
        if let Some(id) = self.completion_on_ramp.take() {
            completed.push(id);
        }
        if let Some(id) = self.completion_on_end.take() {
            completed.push(id);
        }
    }

    fn install_track(&mut self, spec: LayeredMotionSpec, looped: bool, fade: Duration) {
        let secs = fade.as_secs_f32();
        let mut next = ActiveLayeredTrack {
            spec,
            elapsed: 0.0,
            looped,
            weight: if secs <= 0.0 { 1.0 } else { 0.0 },
            base_weight: 1.0,
            last_emitted_frame: None,
        };
        if secs <= 0.0 {
            self.outgoing.clear();
            self.ramp = None;
            self.primary = Some(next);
            return;
        }
        let mut out = Vec::new();
        for mut track in self.outgoing.drain(..) {
            if track.weight > 1e-4 {
                track.base_weight = track.weight;
                out.push(track);
            }
        }
        if let Some(mut prev) = self.primary.take()
            && prev.weight > 1e-4
        {
            prev.base_weight = prev.weight;
            out.push(prev);
        }
        next.weight = 0.0;
        self.outgoing = out;
        self.primary = Some(next);
        self.ramp = Some(WeightRamp {
            elapsed: 0.0,
            duration: secs,
            stopping: false,
        });
    }

    /// Advances active tracks and returns optional `(expression_name, crossfade)` if an
    /// expression-sequence motion stepped to a new frame on this tick.
    pub(crate) fn tick(
        &mut self,
        delta_secs: f32,
        completed: &mut Vec<AnimationId>,
    ) -> Option<(String, Duration)> {
        let dt = delta_secs.max(0.0);
        for track in &mut self.outgoing {
            track.elapsed += dt;
        }
        let mut primary_done = false;
        let mut emitted_expr = None;
        if let Some(primary) = &mut self.primary {
            emitted_expr = primary.current_expression_frame();
            primary.elapsed += dt;
            if emitted_expr.is_none() {
                emitted_expr = primary.current_expression_frame();
            }
            if !primary.looped && primary.elapsed >= primary.spec.cycle_duration() {
                primary.elapsed = primary.spec.cycle_duration();
                primary_done = true;
            }
        }

        if let Some(ramp) = &mut self.ramp {
            ramp.elapsed = (ramp.elapsed + dt).min(ramp.duration);
            let p = if ramp.duration > 0.0 {
                (ramp.elapsed / ramp.duration).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let out_scale = 1.0 - p;
            for track in &mut self.outgoing {
                track.weight = track.base_weight * out_scale;
            }
            if !ramp.stopping
                && let Some(primary) = &mut self.primary
            {
                primary.weight = p;
            }
            if ramp.elapsed >= ramp.duration {
                let stopping = ramp.stopping;
                self.ramp = None;
                self.outgoing.clear();
                if stopping {
                    self.primary = None;
                } else if let Some(primary) = &mut self.primary {
                    primary.weight = 1.0;
                }
                if let Some(id) = self.completion_on_ramp.take() {
                    completed.push(id);
                }
            }
        }

        if primary_done {
            if let Some((target, exit_fade, one_shot, anim_id)) = self.after_bridge.take() {
                let looped = !one_shot && target.looped;
                self.current_motion = Some(target.id.clone());
                self.install_track(target, looped, exit_fade);
                if one_shot {
                    self.completion_on_end = anim_id;
                } else if self.ramp.is_none() {
                    if let Some(id) = anim_id {
                        completed.push(id);
                    }
                } else {
                    self.completion_on_ramp = anim_id;
                }
            } else if self.ramp.is_none() {
                if let Some(id) = self.completion_on_end.take() {
                    completed.push(id);
                }
                if self.primary.as_ref().is_some_and(|p| !p.looped) {
                    self.primary = None;
                    self.current_motion = None;
                }
            }
        }

        emitted_expr
    }

    pub(crate) fn composite_sample(&self) -> LayeredCompositeSample {
        let mut offset = Vec2::ZERO;
        let mut scale_delta = 0.0;
        for track in self.outgoing.iter().chain(self.primary.iter()) {
            let (o, s) = track.sample_procedural();
            offset += o;
            scale_delta += s;
        }
        LayeredCompositeSample {
            offset,
            scale_factor: (1.0 + scale_delta).max(0.05),
        }
    }
}

#[derive(Resource, Default)]
pub(crate) struct LayeredMotionRuntime {
    pub(crate) actors: BTreeMap<String, LayeredActorMotionMachine>,
    /// Queued `(actor_id, expression_name, fade)` step changes emitted by expression sequences.
    pub(crate) pending_expression_steps: Vec<(String, String, Duration)>,
}

impl LayeredMotionRuntime {
    pub(crate) fn sample(&self, actor_id: &str) -> LayeredCompositeSample {
        self.actors
            .get(actor_id)
            .map(LayeredActorMotionMachine::composite_sample)
            .unwrap_or_default()
    }

    pub(crate) fn remove_actor(&mut self, actor_id: &str, animations: &mut AnimationState) {
        if let Some(mut machine) = self.actors.remove(actor_id) {
            let mut completed = Vec::new();
            machine.stop(Duration::ZERO, None, &mut completed);
            for id in completed {
                complete_missing_animation(animations, Some(id));
            }
        }
    }

    pub(crate) fn clear_all(&mut self, animations: &mut AnimationState) {
        let keys: Vec<String> = self.actors.keys().cloned().collect();
        for key in keys {
            self.remove_actor(&key, animations);
        }
        self.pending_expression_steps.clear();
    }
}

pub(crate) fn animate_layered_actor_motions(
    mut redraw: crate::redraw::Redraw,
    time: crate::scene::playback::StoryTime,
    settings: Option<Res<crate::UserSettings>>,
    stage: Res<StageState>,
    mut runtime: ResMut<LayeredMotionRuntime>,
    mut animations: ResMut<AnimationState>,
) {
    if runtime.actors.is_empty() {
        return;
    }
    let suppress = settings.as_deref().is_some_and(|s| !s.screen_effects);
    let dt = time.delta_secs();

    let mut to_remove = Vec::new();
    let mut expr_steps = Vec::new();
    for (actor_id, machine) in &mut runtime.actors {
        let alive = stage.character_active_parts.contains_key(actor_id)
            || stage.character_exiting.contains(actor_id);
        if !alive || suppress {
            to_remove.push(actor_id.clone());
            continue;
        }
        if machine.is_active() {
            redraw.request();
        }
        let mut completed = Vec::new();
        if let Some((expr_name, fade)) = machine.tick(dt, &mut completed) {
            expr_steps.push((actor_id.clone(), expr_name, fade));
        }
        for id in completed {
            complete_missing_animation(&mut animations, Some(id));
        }
        if !machine.is_active() {
            to_remove.push(actor_id.clone());
        }
    }
    for actor_id in to_remove {
        runtime.remove_actor(&actor_id, &mut animations);
    }
    runtime.pending_expression_steps.extend(expr_steps);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::story::ScriptRequestId;

    #[test]
    fn procedural_breathe_fades_in_smoothly_and_completes_transition_wait_without_blocking_loop() {
        let mut machine = LayeredActorMotionMachine::default();
        let mut completed = Vec::new();
        let spec = LayeredMotionSpec::from_clip_str("breathe", "breathe", true, 1.0).unwrap();
        let wait_id = AnimationId::new(ScriptRequestId(50));

        machine.request_motion(
            spec,
            Some(Duration::from_millis(200)),
            DEFAULT_LAYERED_MOTION_FADE,
            None,
            false,
            Some(wait_id),
            &mut completed,
        );
        assert!(completed.is_empty());
        assert_eq!(machine.composite_sample().offset, Vec2::ZERO);

        // Mid fade-in (100ms): non-zero smooth breathing offset, wait still active.
        machine.tick(0.1, &mut completed);
        assert!(completed.is_empty());
        assert!(machine.composite_sample().offset.y > 0.0);
        assert!(machine.composite_sample().scale_factor > 1.0);

        // Fade-in finishes at 200ms -> wait completes while loop keeps running!
        machine.tick(0.1, &mut completed);
        assert_eq!(completed, vec![wait_id]);
        completed.clear();
        assert!(machine.is_active());

        // Smooth fade-out stop over 150ms.
        let stop_id = AnimationId::new(ScriptRequestId(51));
        machine.stop(Duration::from_millis(150), Some(stop_id), &mut completed);
        machine.tick(0.15, &mut completed);
        assert_eq!(completed, vec![stop_id]);
        assert!(!machine.is_active());
        assert_eq!(machine.composite_sample(), LayeredCompositeSample::default());
    }

    #[test]
    fn expression_sequence_one_shot_emits_frames_in_order_and_completes_at_end() {
        let mut machine = LayeredActorMotionMachine::default();
        let mut completed = Vec::new();
        let spec =
            LayeredMotionSpec::from_clip_str("blink_once", "blink_half, blink_closed, neutral", false, 1.0)
                .unwrap();
        let play_id = AnimationId::new(ScriptRequestId(52));

        machine.request_motion(
            spec,
            Some(Duration::ZERO),
            DEFAULT_LAYERED_MOTION_FADE,
            None,
            true,
            Some(play_id),
            &mut completed,
        );

        let mut emitted = Vec::new();
        for _ in 0..10 {
            if let Some((expr, _)) = machine.tick(0.06, &mut completed) {
                emitted.push(expr);
            }
        }
        assert_eq!(emitted, vec!["blink_half", "blink_closed", "neutral"]);
        assert_eq!(completed, vec![play_id]);
        assert!(!machine.is_active());
    }
}
