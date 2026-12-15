//! Actor-local appearance timeline, independent of placement and group opacity.
use crate::script::animation::AnimationSpec;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActorBlur {
    pub radius: f32,
    pub target: f32,
    pub from: f32,
    pub elapsed: f32,
    pub animation: AnimationSpec,
    #[serde(skip)]
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

impl ActorBlur {
    pub fn validate(&self) -> Result<(), String> {
        super::actor_motion::ActorOffset {
            oscillation: None,
            target: [0.0; 2],
            animation: self.animation,
        }
        .validate()?;
        if [self.radius, self.target, self.from, self.elapsed]
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
            || self.elapsed > self.animation.duration()
        {
            return Err("invalid actor blur timeline".into());
        }
        Ok(())
    }
    pub(crate) fn new(
        from: f32,
        target: f32,
        animation: AnimationSpec,
        animation_id: Option<crate::script::story::AnimationId>,
    ) -> Self {
        Self {
            radius: from,
            target,
            from,
            elapsed: 0.0,
            animation,
            animation_id,
        }
    }
    pub fn advance(&mut self, delta: f32) -> bool {
        self.elapsed = (self.elapsed + delta).min(self.animation.duration());
        let fraction = if self.animation.duration() <= 0.0 {
            1.0
        } else {
            self.elapsed / self.animation.duration()
        };
        self.radius =
            (self.from + (self.target - self.from) * self.animation.sample(fraction)).max(0.0);
        if fraction >= 1.0 {
            self.radius = self.target;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests ;
