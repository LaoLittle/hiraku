//! Anchored popover placement and spawning.

use bevy::prelude::*;

use super::overlay::{Overlay, VIEWPORT_MARGIN, clamp_overlay, overlay_viewport, spawn_panel};

/// Preferred placement of a popover relative to its anchor rect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopoverPlacement {
    #[default]
    BottomStart,
    BottomEnd,
    TopStart,
    TopEnd,
    RightStart,
    LeftStart,
}

/// Computes the top-left position for a popover of `popover_size` anchored to `anchor_rect`,
/// flipping across the primary axis if needed and clamping within `viewport_size`.
pub fn compute_popover_position(
    anchor_rect: Rect,
    popover_size: Vec2,
    viewport_size: Vec2,
    placement: PopoverPlacement,
    gap: f32,
) -> Vec2 {
    use PopoverPlacement::*;
    let a = anchor_rect;
    let s = popover_size;
    let choose = |first: f32, second: f32, length: f32, limit: f32| {
        let spill = |start: f32| {
            (VIEWPORT_MARGIN - start).max(0.) + (start + length + VIEWPORT_MARGIN - limit).max(0.)
        };
        if spill(second) < spill(first) {
            second
        } else {
            first
        }
    };
    let (bottom, top) = (a.max.y + gap, a.min.y - gap - s.y);
    let (right, left) = (a.max.x + gap, a.min.x - gap - s.x);
    let x = match placement {
        RightStart => choose(right, left, s.x, viewport_size.x),
        LeftStart => choose(left, right, s.x, viewport_size.x),
        BottomEnd | TopEnd => choose(a.max.x - s.x, a.min.x, s.x, viewport_size.x),
        _ => choose(a.min.x, a.max.x - s.x, s.x, viewport_size.x),
    };
    let y = match placement {
        BottomStart | BottomEnd => choose(bottom, top, s.y, viewport_size.y),
        TopStart | TopEnd => choose(top, bottom, s.y, viewport_size.y),
        _ => a.min.y,
    };
    clamp_overlay(Vec2::new(x, y), s, viewport_size).min
}

/// Spawns an overlay popover anchored to `anchor` using the active viewport resolver.
pub fn spawn_anchored_popover(
    world: &mut World,
    anchor: Entity,
    size: Vec2,
    placement: PopoverPlacement,
    gap: f32,
) -> Overlay {
    let (camera, viewport) = overlay_viewport(world, anchor);
    let rect = match (
        world.get::<ComputedNode>(anchor),
        world.get::<UiGlobalTransform>(anchor),
    ) {
        (Some(n), Some(t)) => {
            let transform: bevy::math::Affine2 = t.into();
            Rect::from_center_size(
                transform.translation * n.inverse_scale_factor,
                n.size() * n.inverse_scale_factor,
            )
        }
        _ => Rect::default(),
    };
    let pos = compute_popover_position(rect, size, viewport, placement, gap);
    spawn_panel(world, anchor, camera, clamp_overlay(pos, size, viewport))
}
