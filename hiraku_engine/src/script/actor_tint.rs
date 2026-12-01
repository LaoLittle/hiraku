use crate::script::animation::AnimationSpec;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActorTint {
    pub color: [f32; 4],
    pub from: [f32; 4],
    pub target: [f32; 4],
    pub elapsed: f32,
    pub animation: AnimationSpec,
    #[serde(skip)]
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}
impl ActorTint {
    pub(crate) fn new(
        from: [f32; 4],
        target: [f32; 4],
        animation: AnimationSpec,
        animation_id: Option<crate::script::story::AnimationId>,
    ) -> Self {
        Self {
            color: from,
            from,
            target,
            elapsed: 0.0,
            animation,
            animation_id,
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        super::actor_motion::ActorOffset {
            oscillation: None,
            target: [0.0; 2],
            animation: self.animation,
        }
        .validate()?;
        if self
            .color
            .into_iter()
            .chain(self.from)
            .chain(self.target)
            .any(|c| !c.is_finite() || !(0.0..=1.0).contains(&c))
            || !self.elapsed.is_finite()
            || self.elapsed < 0.0
            || self.elapsed > self.animation.duration()
        {
            return Err("invalid actor tint timeline".into());
        }
        Ok(())
    }
    pub fn advance(&mut self, delta: f32) -> bool {
        self.elapsed = (self.elapsed + delta.max(0.0)).min(self.animation.duration());
        let progress = if self.animation.duration() <= 0.0 {
            1.0
        } else {
            self.elapsed / self.animation.duration()
        };
        let fraction = self.animation.sample(progress);
        self.color = std::array::from_fn(|i| {
            (self.from[i] + (self.target[i] - self.from[i]) * fraction).clamp(0.0, 1.0)
        });
        if progress >= 1.0 {
            self.color = self.target;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests ;
