//! Recognize one cardinal stroke, independent of the physical pointer device.
use bevy::math::Vec2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction { Up, Down, Left, Right }

/// Accumulate motion on the dominant axis, resetting that axis on reversal. A
/// second distinct direction makes a compound gesture, never a click or swipe.
#[derive(Clone, Copy, Debug, Default)]
pub struct CardinalStroke {
    distance: Vec2,
    first: Option<Direction>,
    compound: bool,
}

impl CardinalStroke {
    /// Keep the physical extent of the gesture consistent across logical canvas resolutions.
    pub fn threshold(canvas_height: u32) -> f32 { canvas_height as f32 * (50.0 / 720.0) }

    pub fn update(&mut self, delta: Vec2, threshold: f32) {
        if self.compound { return; }
        let (axis, amount, negative, positive) = if delta.x.abs() > delta.y.abs() {
            (&mut self.distance.x, delta.x, Direction::Left, Direction::Right)
        } else if delta.y.abs() > delta.x.abs() {
            (&mut self.distance.y, delta.y, Direction::Up, Direction::Down)
        } else { return };
        *axis = if axis.signum() == amount.signum() { *axis + amount } else { amount };
        if axis.abs() <= threshold { return; }
        let direction = if amount < 0.0 { negative } else { positive };
        self.distance = Vec2::ZERO;
        self.compound = self.first.is_some_and(|first| first != direction);
        self.first.get_or_insert(direction);
    }

    pub fn moved(&self) -> bool { self.first.is_some() }

    pub fn direction(&self) -> Option<Direction> {
        if self.compound { None } else { self.first }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversal_corners_and_diagonals_do_not_become_another_shortcut() {
        let mut stroke = CardinalStroke::default();
        for delta in [Vec2::new(60., 60.), Vec2::new(0., 40.), Vec2::new(0., -45.)] {
            stroke.update(delta, 50.);
            assert!(!stroke.moved());
        }
        stroke.update(Vec2::new(0., -6.), 50.);
        assert_eq!(stroke.direction(), Some(Direction::Up));
        stroke.update(Vec2::new(-51., 0.), 50.);
        assert!(stroke.moved());
        assert_eq!(stroke.direction(), None);
    }
}
