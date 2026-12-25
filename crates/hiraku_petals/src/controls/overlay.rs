//! Layered overlay stack, viewport clamping, focus restoration, and Escape dismissal.

use bevy::{
    input_focus::{FocusCause, InputFocus},
    picking::events::PointerClick,
    prelude::*,
    window::PrimaryWindow,
};

use super::helpers::{frame, is_within};
use crate::theme::WidgetStyle;

/// Ordering set for overlay stack systems in [`Update`].
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PetalsOverlaySystems {
    /// Dismisses the topmost overlay when Escape is pressed.
    Escape,
}

/// Optional host hook resolving the target UI camera and logical viewport size for an anchor entity.
///
/// Multi-window or headless hosts can insert this resource to resolve secondary window viewports;
/// when absent, [`overlay_viewport`] falls back to `UiTargetCamera` and `PrimaryWindow`.
#[derive(Resource, Clone, Copy)]
pub struct OverlayViewportResolver(pub fn(&mut World, Entity) -> (Option<Entity>, Vec2));

/// Cause of an overlay dismissal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayDismissReason {
    EscapeKey,
    OutsideClick,
    SelectionMade,
    Programmatic,
}

/// Emitted on the overlay root immediately before it is despawned.
#[derive(EntityEvent, Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayDismissed {
    #[event_target]
    pub entity: Entity,
    pub reason: OverlayDismissReason,
}

/// Entry tracked in [`OverlayStack`].
#[derive(Clone, Copy, Debug)]
pub struct OverlayEntry {
    pub entity: Entity,
    pub seq: u64,
    pub previous_focus: Option<Entity>,
}

/// Global LIFO stack of active overlays (popovers, context menus, dropdowns).
#[derive(Resource, Default)]
pub struct OverlayStack {
    pub entries: Vec<OverlayEntry>,
    pub next_seq: u64,
    pub escaped_this_frame: bool,
    /// Set by focused inner controls (e.g. `PetalsScalarInput` or `PetalsColorPanel` active drag/hex
    /// edit) when they consume `Escape` earlier in the frame so `escape_overlays` does not also
    /// dismiss the enclosing popover on the same key press.
    pub escape_consumed_by_control: bool,
}

impl OverlayStack {
    pub fn top(&self) -> Option<Entity> {
        self.entries.last().map(|entry| entry.entity)
    }

    pub fn push(&mut self, entity: Entity, previous_focus: Option<Entity>) -> u64 {
        self.next_seq += 1;
        self.entries.push(OverlayEntry {
            entity,
            seq: self.next_seq,
            previous_focus,
        });
        self.next_seq
    }
}

/// Handles for a spawned overlay backdrop + positioned panel.
#[derive(Component, Clone, Copy, Debug)]
pub struct Overlay {
    pub root: Entity,
    pub panel: Entity,
    pub anchor: Entity,
}

/// Dismisses `entity` from [`OverlayStack`], triggers [`OverlayDismissed`], restores prior focus
/// if it was topmost, and despawns the overlay subtree.
pub fn dismiss_overlay(world: &mut World, entity: Entity, reason: OverlayDismissReason) {
    let mut stack = world.resource_mut::<OverlayStack>();
    let Some(index) = stack
        .entries
        .iter()
        .position(|entry| entry.entity == entity)
    else {
        return;
    };
    let entry = stack.entries.remove(index);
    let restore = index == stack.entries.len();
    world.trigger(OverlayDismissed { entity, reason });
    if restore
        && let Some(focus) = world.get_resource::<InputFocus>().and_then(InputFocus::get)
        && is_within(world, focus, entity)
    {
        let previous = entry
            .previous_focus
            .filter(|e| world.get_entity(*e).is_ok());
        let mut focus = world.resource_mut::<InputFocus>();
        if let Some(previous) = previous {
            focus.set(previous, FocusCause::Navigated)
        } else {
            focus.clear()
        }
    }
    if let Ok(root) = world.get_entity_mut(entity) {
        root.despawn();
    }
}

/// Dismisses the topmost overlay in [`OverlayStack`] when Escape is pressed.
pub fn escape_overlays(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut stack: ResMut<OverlayStack>,
    entities: Query<()>,
    mut commands: Commands,
) {
    stack.escaped_this_frame = false;
    let consumed_by_inner = std::mem::take(&mut stack.escape_consumed_by_control);
    stack
        .entries
        .retain(|entry| entities.contains(entry.entity));
    if consumed_by_inner {
        stack.escaped_this_frame = true;
        return;
    }
    if keys.is_some_and(|k| k.just_pressed(KeyCode::Escape))
        && let Some(entity) = stack.top()
    {
        stack.escaped_this_frame = true;
        commands.queue(move |world: &mut World| {
            dismiss_overlay(world, entity, OverlayDismissReason::EscapeKey)
        });
    }
}

/// Resolves the target UI camera and logical viewport size for `anchor`.
pub fn overlay_viewport(world: &mut World, anchor: Entity) -> (Option<Entity>, Vec2) {
    if let Some(resolver) = world.get_resource::<OverlayViewportResolver>().copied() {
        return (resolver.0)(world, anchor);
    }
    default_overlay_viewport(world, anchor)
}

/// Default single-window viewport resolver using `UiTargetCamera` and `PrimaryWindow`.
pub fn default_overlay_viewport(world: &mut World, anchor: Entity) -> (Option<Entity>, Vec2) {
    let mut node = Some(anchor);
    let mut camera = None;
    while let Some(e) = node {
        camera = world
            .get::<UiTargetCamera>(e)
            .map(|target| target.0)
            .or_else(|| {
                world
                    .get::<ComputedUiTargetCamera>(e)
                    .and_then(ComputedUiTargetCamera::get)
            });
        if camera.is_some() {
            break;
        }
        node = world.get::<ChildOf>(e).map(ChildOf::parent);
    }
    let size = world
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .iter(world)
        .next()
        .map(Window::size)
        .unwrap_or(Vec2::splat(1024.));
    (camera, size)
}

/// Minimum inset from viewport edges when clamping popovers and context menus.
pub const VIEWPORT_MARGIN: f32 = 6.;

/// Clamps an overlay of `size` near `position` so it remains inside `viewport` with [`VIEWPORT_MARGIN`].
pub fn clamp_overlay(position: Vec2, size: Vec2, viewport: Vec2) -> Rect {
    let margin = Vec2::splat(VIEWPORT_MARGIN).min(viewport * 0.5);
    let size = size.max(Vec2::ZERO).min(viewport - margin * 2.);
    let min = position.clamp(margin, (viewport - margin - size).max(margin));
    Rect {
        min,
        max: min + size,
    }
}

/// Spawns a click-outside-dismissible overlay backdrop + positioned panel registered in [`OverlayStack`].
pub fn spawn_panel(
    world: &mut World,
    anchor: Entity,
    camera: Option<Entity>,
    rect: Rect,
) -> Overlay {
    world.init_resource::<OverlayStack>();
    let previous = world.get_resource::<InputFocus>().and_then(InputFocus::get);
    let root = world
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
            BackgroundColor(Color::NONE),
            Pickable::default(),
        ))
        .id();
    let seq = world.resource_mut::<OverlayStack>().push(root, previous);
    world
        .entity_mut(root)
        .insert(GlobalZIndex(200 + seq.min(i32::MAX as u64 - 200) as i32))
        .observe(outside_click);
    if let Some(cam) = camera {
        world.entity_mut(root).insert(UiTargetCamera(cam));
    }
    let panel = world
        .spawn((
            ChildOf(root),
            Node {
                position_type: PositionType::Absolute,
                left: px(rect.min.x),
                top: px(rect.min.y),
                width: px(rect.width()),
                height: px(rect.height()),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                ..frame()
            },
            WidgetStyle::overlay_panel(),
        ))
        .id();
    let overlay = Overlay {
        root,
        panel,
        anchor,
    };
    world.entity_mut(root).insert(overlay);
    overlay
}

fn outside_click(mut ev: On<PointerClick>, stack: Res<OverlayStack>, mut commands: Commands) {
    ev.propagate(false);
    let entity = ev.entity;
    if ev.original_event_target() == entity && stack.top() == Some(entity) {
        commands.queue(move |world: &mut World| {
            dismiss_overlay(world, entity, OverlayDismissReason::OutsideClick)
        });
    }
}
