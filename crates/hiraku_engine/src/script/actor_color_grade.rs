use crate::script::animation::AnimationSpec;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ColorGradeSpec {
    pub overlay: [f32; 4],
    pub brightness: f32,
    pub contrast: f32,
}

impl ColorGradeSpec {
    pub fn validate(&self) -> Result<(), String> {
        if self
            .overlay
            .into_iter()
            .any(|c| !c.is_finite() || !(0.0..=1.0).contains(&c))
            || !self.brightness.is_finite()
            || !(-1.0..=1.0).contains(&self.brightness)
            || !self.contrast.is_finite()
            || !(-1.0..=1.0).contains(&self.contrast)
        {
            return Err("invalid actor color grade values".into());
        }
        Ok(())
    }

    pub fn to_sprite_color_grade(self) -> hiraku_sprite3d::SpriteColorGrade {
        hiraku_sprite3d::SpriteColorGrade {
            overlay: self.overlay,
            brightness: self.brightness,
            contrast: self.contrast,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActorColorGrade {
    pub grade: ColorGradeSpec,
    pub from: ColorGradeSpec,
    pub target: ColorGradeSpec,
    pub elapsed: f32,
    pub animation: AnimationSpec,
    #[serde(skip)]
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

impl ActorColorGrade {
    pub(crate) fn new(
        mut from: ColorGradeSpec,
        target: ColorGradeSpec,
        animation: AnimationSpec,
        animation_id: Option<crate::script::story::AnimationId>,
    ) -> Self {
        if from.overlay[3] <= 0.0 && target.overlay[3] > 0.0 {
            from.overlay[0] = target.overlay[0];
            from.overlay[1] = target.overlay[1];
            from.overlay[2] = target.overlay[2];
        }
        Self {
            grade: from,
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
        self.grade.validate()?;
        self.from.validate()?;
        self.target.validate()?;
        if !self.elapsed.is_finite() || self.elapsed < 0.0 || self.elapsed > self.animation.duration() {
            return Err("invalid actor color grade timeline".into());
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
        let hold_rgb = self.target.overlay[3] <= 0.0 && self.from.overlay[3] > 0.0;
        let overlay = std::array::from_fn(|i| {
            if hold_rgb && i < 3 {
                self.from.overlay[i]
            } else {
                (self.from.overlay[i] + (self.target.overlay[i] - self.from.overlay[i]) * fraction)
                    .clamp(0.0, 1.0)
            }
        });
        let brightness = (self.from.brightness
            + (self.target.brightness - self.from.brightness) * fraction)
            .clamp(-1.0, 1.0);
        let contrast = (self.from.contrast
            + (self.target.contrast - self.from.contrast) * fraction)
            .clamp(-1.0, 1.0);
        self.grade = ColorGradeSpec {
            overlay,
            brightness,
            contrast,
        };
        if progress >= 1.0 {
            self.grade = self.target;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests;
