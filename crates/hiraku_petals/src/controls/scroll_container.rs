//! Clamped pointer-scroll container with explicit axis and edge-bubbling policies.

use bevy::{
    input::mouse::MouseScrollPixelsPerLine,
    picking::events::PointerScroll,
    prelude::*,
    ui_widgets::ScrollArea,
};

use super::helpers::column;

/// Bundle for a native Bevy vertical [`ScrollArea`].
pub fn scroll_area_bundle() -> impl Bundle {
    (
        ScrollArea,
        Node {
            overflow: Overflow::scroll_y(),
            min_height: px(0),
            ..column()
        },
    )
}

/// Spawns a native Bevy vertical [`ScrollArea`] child under `parent`.
pub fn spawn_vertical_scroll_area(world: &mut World, parent: Entity) -> Entity {
    world.spawn((ChildOf(parent), scroll_area_bundle())).id()
}

/// Scroll axis enabled on a [`ScrollContainer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
    Both,
}

/// Controls whether wheel events bubble to ancestor scroll containers at scroll limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryPolicy {
    Contain,
    BubbleAtEdge,
}

/// How maximum scroll offsets are determined for a [`ScrollContainer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollExtent {
    Computed,
    Explicit(Vec2),
}

/// Managed scroll container. Use instead of [`ScrollArea`].
/// Explicit extents are maximum offsets in logical pixels.
#[derive(Component, Clone, Copy, Debug)]
#[require(ScrollPosition)]
pub struct ScrollContainer {
    pub axis: ScrollAxis,
    pub boundary: BoundaryPolicy,
    pub extent: ScrollExtent,
}

type ScrollTarget<'a> = (
    &'a ScrollContainer,
    Option<&'a ComputedNode>,
    &'a mut ScrollPosition,
    Has<ScrollArea>,
);

/// Global observer routing [`PointerScroll`] events into [`ScrollContainer`] components.
pub fn on_scroll_container_pointer_scroll(
    mut ev: On<PointerScroll>,
    mut targets: Query<ScrollTarget>,
    ratio: Res<MouseScrollPixelsPerLine>,
) {
    let Ok((container, node, mut position, native)) = targets.get_mut(ev.entity) else {
        return;
    };
    debug_assert!(!native, "Use only one scroll handler per entity");
    let max = match container.extent {
        ScrollExtent::Computed => node.map_or(Vec2::ZERO, |n| {
            (n.content_size() - n.size()) * n.inverse_scale_factor
        }),
        ScrollExtent::Explicit(size) => size,
    }
    .max(Vec2::ZERO);
    let scroll = ev.to_pixels(&ratio);
    let before = position.0;
    if container.axis != ScrollAxis::Vertical {
        position.x = (position.x - scroll.x).clamp(0., max.x);
    }
    if container.axis != ScrollAxis::Horizontal {
        position.y = (position.y - scroll.y).clamp(0., max.y);
    }
    if container.boundary == BoundaryPolicy::Contain || before != position.0 {
        ev.propagate(false);
    }
}
