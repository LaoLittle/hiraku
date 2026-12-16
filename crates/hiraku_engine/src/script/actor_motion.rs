//! One relative actor translation. Sequencing belongs to story execution.
use super::animation::AnimationSpec;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// A persistent additive displacement, independent of the owner's placement animation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct JitterSpec {
    amplitude: [f32; 2],
    interval_ns: u64,
}

impl JitterSpec {
    pub(crate) fn new(x: f64, y: f64, interval: Duration) -> Result<Self, &'static str> {
        if [x, y].iter().any(|v| !v.is_finite() || v.abs() > 100000.0) {
            return Err("jitter requires finite amplitudes within ±100000");
        }
        Ok(Self {
            amplitude: [x as f32, y as f32],
            interval_ns: interval.as_nanos().try_into().map_err(|_| "jitter interval too large")?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct JitterState {
    pub(crate) spec: JitterSpec,
    seed: u64,
    /// Elapsed nanoseconds for timed sampling; advancing update count for zero interval.
    clock: u64,
}

impl JitterState {
    pub(crate) fn owner_seed(domain: u8, owner: &str) -> u64 {
        use std::hash::BuildHasher;
        foldhash::fast::FixedState::with_seed(0).hash_one((domain, owner))
    }

    pub(crate) fn install(slot: &mut Option<Self>, spec: JitterSpec, seed: u64) {
        // Reattaching a committed operation after load must not restart its clock.
        if slot.as_ref().is_some_and(|state| state.spec == spec) {
            return;
        }
        *slot = Some(Self { spec, seed, clock: 0 });
    }

    pub(crate) fn advance(&mut self, delta: Duration) {
        let increment = if self.spec.interval_ns == 0 {
            u64::from(!delta.is_zero())
        } else {
            u64::try_from(delta.as_nanos()).unwrap_or(u64::MAX)
        };
        self.clock = self.clock.saturating_add(increment);
    }

    pub(crate) fn sample(&self) -> [f32; 2] {
        let step = self.clock.checked_div(self.spec.interval_ns).unwrap_or(self.clock);
        std::array::from_fn(|axis| jitter_sample(self.seed, step, axis) * self.spec.amplitude[axis])
    }
}

fn jitter_sample(seed: u64, step: u64, axis: usize) -> f32 {
    if step == 0 { return 0.0; }
    let mut bits = seed.wrapping_add(step.wrapping_mul(0x9e3779b97f4a7c15)).wrapping_add(axis as u64);
    bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d049bb133111eb);
    bits ^= bits >> 31;
    (bits >> 40) as f32 / 16777216.0 * 2.0 - 1.0
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActorOffset {
    /// A transient additive wave; never replaces the actor's placement trajectory.
    pub oscillation: Option<ActorOscillation>,
    pub target: [f32; 2],
    pub animation: AnimationSpec,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ActorOscillation {
    Sine {
        amplitude: [f32; 2],
        period: [f32; 2],
    },
    Jitter {
        amplitude: [f32; 2],
        interval: f32,
    },
}

impl ActorOffset {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let seconds = self.animation.seconds();
        self.animation
            .easing()
            .validate()
            .map_err(|e| e.to_string())?;
        if self
            .target
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 100000.0)
            || !seconds.is_finite()
            || !(0.0..=3600.0).contains(&seconds)
            || self.animation.repeats()
        {
            return Err("actor offset requires finite pixel coordinates and a non-repeating animation in 0..=3600 seconds".into());
        }
        if let Some(wave) = self.oscillation {
            let (amplitude, timing) = match wave {
                ActorOscillation::Sine { amplitude, period } => (amplitude, period),
                ActorOscillation::Jitter {
                    amplitude,
                    interval,
                } => (amplitude, [interval; 2]),
            };
            if amplitude
                .iter()
                .any(|x| !x.is_finite() || x.abs() > 100000.0)
                || timing.iter().any(|x| !x.is_finite() || *x <= 0.0)
            {
                return Err(
                    "actor wave requires finite amplitudes and positive periods or interval".into(),
                );
            }
        }
        Ok(())
    }
}

/// Retain completed revisions so restored executions can reattach their wait.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActorMotion {
    pub revision: u64,
    pub transition: ActorOffset,
    pub origin: [f32; 2],
    pub offset: [f32; 2],
    pub elapsed: f32,
    pub finished: bool,
    #[serde(default)]
    pub(crate) jitter: Option<JitterState>,
    #[serde(skip)]
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

impl ActorMotion {
    /// Cancel translation at its sampled pose; remove transient waves.
    pub(crate) fn stop(&mut self) {
        self.jitter = None;
        if self.transition.oscillation.take().is_some() {
            self.offset = self.origin;
        }
        self.transition.target = self.offset;
        self.finish();
    }
    pub(crate) fn finish(&mut self) {
        self.offset = if self.transition.oscillation.is_some() {
            self.origin
        } else {
            self.transition.target
        };
        self.elapsed = self.transition.animation.duration();
        self.finished = true;
    }

    pub(crate) fn new(revision: u64, transition: ActorOffset, origin: [f32; 2]) -> Self {
        Self {
            revision,
            transition,
            origin,
            offset: origin,
            elapsed: 0.0,
            finished: false,
            jitter: None,
            animation_id: None,
        }
    }

    pub(crate) fn stationary() -> Self {
        let mut motion = Self::new(0, ActorOffset {
            oscillation: None,
            target: [0.0; 2],
            animation: AnimationSpec::Linear(0.0, false),
        }, [0.0; 2]);
        motion.finish();
        motion
    }

    pub(crate) fn displayed_offset(&self) -> [f32; 2] {
        let jitter = self.jitter.as_ref().map_or([0.0; 2], JitterState::sample);
        [self.offset[0] + jitter[0], self.offset[1] + jitter[1]]
    }

    pub(crate) fn advance(&mut self, seconds: f32) {
        if self.finished {
            return;
        }
        let duration = self.transition.animation.duration();
        self.elapsed = (self.elapsed + seconds).min(duration);
        self.finished = self.elapsed >= duration;
        if let Some(wave) = self.transition.oscillation {
            let phase_time = if self.finished {
                duration
            } else {
                self.transition.animation.sample(self.elapsed / duration) * duration
            };
            for axis in 0..2 {
                let displacement = if self.finished {
                    0.0
                } else {
                    match wave {
                        ActorOscillation::Sine { amplitude, period } => {
                            amplitude[axis]
                                * (std::f32::consts::TAU * phase_time / period[axis]).sin()
                        }
                        ActorOscillation::Jitter {
                            amplitude,
                            interval,
                        } => {
                            let step = (phase_time / interval).floor() as u64;
                            jitter_sample(self.revision, step, axis) * amplitude[axis]
                        }
                    }
                };
                self.offset[axis] = self.origin[axis] + displacement;
            }
            return;
        }
        let t = if self.finished {
            1.0
        } else {
            self.transition.animation.sample(self.elapsed / duration)
        };
        for i in 0..2 {
            self.offset[i] = self.origin[i] + (self.transition.target[i] - self.origin[i]) * t;
        }
    }
}

const fn default_clip_motion_speed() -> f32 {
    1.0
}

/// Kind of data-driven actor clip/preset motion requested by `.motion(name)`, `.play(name)`, or `.clearMotion()`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ActorClipMotionKind {
    /// Persistent looping motion state (`.motion(name)`).
    /// Awaits only the transition/cross-dissolve into the target loop, never blocking forever.
    #[default]
    Loop,
    /// Finite one-shot motion/clip playback (`.play(name)`).
    /// Awaits completion of the one-shot clip, then settles (returning to `motion` if active).
    OneShot,
    /// Fades out / clears any active clip motion without disturbing 2D offset/jitter (`.clearMotion()`).
    Clear,
}

/// Persistent snapshot state for an actor's active data-driven motion (`Layered2d`, `Video`, or `Gltf`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActorClipMotionState {
    pub revision: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub character_name: String,
    /// Active persistent looping motion name set via `.motion(name)` (or character `default_motion`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<String>,
    /// Active finite one-shot motion name set via `.play(name)` while still playing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_shot: Option<String>,
    /// Playback elapsed time in seconds within the current motion clip.
    #[serde(default)]
    pub elapsed: f32,
    #[serde(default = "default_clip_motion_speed")]
    pub speed: f32,
    #[serde(default)]
    pub finished: bool,
    #[serde(skip)]
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

impl Default for ActorClipMotionState {
    fn default() -> Self {
        Self {
            revision: 0,
            character_name: String::new(),
            motion: None,
            one_shot: None,
            elapsed: 0.0,
            speed: 1.0,
            finished: true,
            animation_id: None,
        }
    }
}

impl ActorClipMotionState {
    pub(crate) fn apply_command(
        &mut self,
        revision: u64,
        character_name: String,
        name: Option<String>,
        kind: ActorClipMotionKind,
    ) {
        self.revision = revision;
        if !character_name.is_empty() {
            self.character_name = character_name;
        }
        match kind {
            ActorClipMotionKind::Loop => {
                self.motion = name;
                self.one_shot = None;
                self.elapsed = 0.0;
                self.finished = false;
            }
            ActorClipMotionKind::OneShot => {
                self.one_shot = name;
                self.elapsed = 0.0;
                self.finished = false;
            }
            ActorClipMotionKind::Clear => {
                self.motion = None;
                self.one_shot = None;
                self.elapsed = 0.0;
                self.finished = false;
            }
        }
    }

    pub(crate) fn finish_transition_or_one_shot(&mut self) {
        if self.one_shot.is_some() {
            self.one_shot = None;
            self.elapsed = 0.0;
        }
        self.finished = true;
    }

    pub(crate) fn stop(&mut self) {
        self.motion = None;
        self.one_shot = None;
        self.elapsed = 0.0;
        self.finished = true;
    }

    #[allow(dead_code)]
    pub(crate) fn active_motion(&self) -> Option<&str> {
        self.one_shot.as_deref().or(self.motion.as_deref())
    }
}

#[cfg(test)]
mod tests ;
