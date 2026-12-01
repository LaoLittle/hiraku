use super::{CameraState, WorldCamera};
use crate::{
    scene::{AnimationState, complete_missing_animation, playback::StoryTime},
    script::story::{AnimationId, CameraEffectScope, EffectInstanceId},
    state::SceneSharedState,
};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraShakeSpec {
    pub amplitude: [f32; 2],
    pub interval: Duration,
}

/// `None` in an older checkpoint means no shake track was recorded. `Stopped`
/// means a checkpoint *did* record that any outstanding finite request ended.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum CameraShake {
    Stopped,
    Finite {
        amplitude: Vec2,
        interval: f32,
        duration: Duration,
        elapsed: Duration,
        seed: u64,
        instance: Option<EffectInstanceId>,
    },
    Persistent {
        spec: CameraShakeSpec,
        seed: u64,
        step: u64,
        phase: Duration,
    },
}

impl CameraShake {
    // Validate here so disk slots, rollback points and seek checkpoints all
    // enforce the same invariant before their clocks can reach the renderer.
    pub(crate) fn deserialize_track<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Self>, D::Error> {
        let track = Option::<Self>::deserialize(deserializer)?;
        if let Some(track) = &track {
            track.validate().map_err(serde::de::Error::custom)?;
        }
        Ok(track)
    }

    fn validate(&self) -> Result<(), &'static str> {
        let valid = match *self {
            Self::Stopped => true,
            Self::Finite { amplitude, interval, duration, elapsed, .. } => {
                amplitude.is_finite() && amplitude.min_element() >= 0.0
                    && (0.001..=60.0).contains(&interval) && elapsed < duration
            }
            Self::Persistent { spec, phase, .. } => {
                spec.amplitude.into_iter().all(|a| a.is_finite() && a >= 0.0)
                    && (Duration::from_millis(1)..=Duration::from_secs(60)).contains(&spec.interval)
                    && phase < spec.interval
            }
        };
        valid.then_some(()).ok_or("invalid camera shake track")
    }

    fn advance(&mut self, delta: Duration) {
        match self {
            Self::Stopped => (),
            Self::Finite { elapsed, duration, .. } => {
                *elapsed = elapsed.saturating_add(delta);
                if *elapsed >= *duration { *self = Self::Stopped; }
            }
            Self::Persistent { spec, phase, step, .. } => {
                // Keep only the remainder, not an ever-growing float or a timer
                // with an artificial end. A single update may span many samples.
                let nanos = phase.as_nanos() + delta.as_nanos();
                let interval = spec.interval.as_nanos();
                *step = step.wrapping_add((nanos / interval) as u64);
                *phase = Duration::from_nanos((nanos % interval) as u64);
            }
        }
    }

    fn displacement(&self) -> Vec2 {
        let (amplitude, seed, step) = match *self {
            Self::Stopped => return Vec2::ZERO,
            Self::Finite { amplitude, interval, elapsed, seed, .. } => {
                // Preserve finite scene.shake's original sampling boundaries.
                (amplitude, seed, (elapsed.as_secs_f32() / interval).floor() as u64)
            }
            Self::Persistent { spec, seed, step, .. } => (Vec2::from_array(spec.amplitude), seed, step),
        };
        if step == 0 { return Vec2::ZERO; }
        let sample = |axis: u64| {
            let mut bits = seed.wrapping_add(step.wrapping_mul(0x9e3779b97f4a7c15)).wrapping_add(axis);
            bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d049bb133111eb);
            bits ^= bits >> 31;
            (bits >> 40) as f32 / 16777216.0 * 2.0 - 1.0
        };
        Vec2::new(sample(0), sample(1)) * amplitude
    }
}

/// Only the transient completion route lives outside the scene snapshot.
#[derive(Resource, Default)]
pub struct CameraShakeState {
    pub(crate) animation_id: Option<AnimationId>,
    snapshot_backed: bool,
}

impl CameraShakeState {
    pub(crate) fn restored(snapshot_backed: bool) -> Self {
        Self { animation_id: None, snapshot_backed }
    }

    pub(crate) fn set_persistent(
        &mut self,
        track: &mut Option<CameraShake>,
        spec: Option<CameraShakeSpec>,
        seed: u64,
        animations: &mut AnimationState,
    ) {
        complete_missing_animation(animations, self.animation_id.take());
        *track = Some(spec.map_or(CameraShake::Stopped, |spec| CameraShake::Persistent {
            spec, seed, step: 0, phase: Duration::ZERO,
        }));
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn set_finite(
        &mut self,
        track: &mut Option<CameraShake>,
        amplitude: Vec2,
        interval: f32,
        duration: Duration,
        seed: u64,
        instance: Option<EffectInstanceId>,
        reconnect: bool,
        id: Option<AnimationId>,
        animations: &mut AnimationState,
    ) {
        if reconnect && self.snapshot_backed {
            // Two identical operations can own different waits. A superseded
            // operation is already complete and must not revive or steal the track.
            if instance.is_some() && matches!(track, Some(CameraShake::Finite { instance: saved, .. }) if *saved == instance) {
                self.animation_id = id;
            } else {
                complete_missing_animation(animations, id);
            }
            return;
        }
        complete_missing_animation(animations, self.animation_id.take());
        *track = Some(if duration.is_zero() {
            complete_missing_animation(animations, id);
            CameraShake::Stopped
        } else {
            self.animation_id = id;
            CameraShake::Finite { amplitude, interval, duration, seed, instance, elapsed: Duration::ZERO }
        });
    }
}

pub(crate) fn animate_camera_shake(
    mut redraw: crate::redraw::Redraw,
    time: StoryTime,
    settings: Option<Res<crate::UserSettings>>,
    mut animations: ResMut<AnimationState>,
    mut transport: ResMut<CameraShakeState>,
    mut shared: ResMut<SceneSharedState>,
    camera_state: Res<CameraState>,
    mut cameras: Query<&mut Transform, With<WorldCamera>>,
) {
    if settings.as_deref().is_some_and(|s| !s.screen_effects)
        && matches!(shared.0.camera.shake, Some(CameraShake::Persistent { .. } | CameraShake::Finite { .. })) {
        shared.0.camera.shake = Some(CameraShake::Stopped);
        complete_missing_animation(&mut animations, transport.animation_id.take());
        redraw.request();
    }
    let delta = match &shared.0.camera.shake {
        Some(CameraShake::Persistent { .. }) => Some(time.scene_delta()),
        Some(CameraShake::Finite { .. }) => Some(time.delta()),
        None | Some(CameraShake::Stopped) => None,
    };
    if let Some(delta) = delta {
        redraw.request();
        if !delta.is_zero() {
            let track = shared.0.camera.shake.as_mut().expect("active camera shake");
            track.advance(delta);
            if matches!(track, CameraShake::Stopped) {
                complete_missing_animation(&mut animations, transport.animation_id.take());
            }
        }
    }
    let offset = camera_state.view(CameraEffectScope::World).offset.truncate()
        + shared.0.camera.shake.as_ref().map_or(Vec2::ZERO, CameraShake::displacement);
    for mut camera in &mut cameras {
        camera.translation.x = offset.x;
        camera.translation.y = offset.y;
    }
}

#[cfg(test)]
#[path = "camera_shake_tests.rs"]
mod tests;
