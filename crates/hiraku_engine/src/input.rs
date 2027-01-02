//! Platform-independent input boundary for an embedded Hiraku canvas.

use std::collections::HashMap;

use bevy::{
    camera::RenderTarget,
    picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput},
    prelude::*,
};
use uuid::Uuid;

use crate::{HirakuCanvas, HirakuInputTarget};
pub mod shortcut;
pub mod stroke;
pub(crate) mod multi_touch;
#[cfg(test)]
mod multi_touch_tests;
pub(crate) mod policy;
pub(crate) mod touch_hold;
pub use policy::InputPermissions;

/// Physical picking forwards canvas input after this frame's `First` bridge.
/// Wake the next update to consume it; reactive runners otherwise wait for
/// another OS event or their idle timeout. Independent readers never steal input.
pub(crate) fn request_input_redraw(
    mut redraw: crate::redraw::Redraw,
    mut pointers: MessageReader<HirakuPointerInput>,
    mut scrolls: MessageReader<HirakuScrollInput>,
    mut actions: MessageReader<HirakuActionInput>,
    mut text: MessageReader<HirakuTextInput>,
) {
    let pending = pointers.read().count()
        + scrolls.read().count()
        + actions.read().count()
        + text.read().count();
    if pending != 0 {
        redraw.request();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HirakuPointerPhase {
    Move,
    Press,
    Release,
    Cancel,
    /// Presentation geometry changed while the physical contact stayed stationary.
    /// Updates stored pointer location and rebases gesture anchors without
    /// accumulating physical swipe or scroll displacement.
    Reproject,
}

/// Host identities are namespaced so a finger never aliases the mouse or a
/// virtual cursor. The engine only interprets touch's direct-manipulation mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HirakuPointerId {
    Pointer(u64),
    Touch(u64),
}

impl HirakuPointerId {
    fn picking_id(self) -> PointerId {
        let value = match self {
            Self::Pointer(id) => id as u128 + 1,
            Self::Touch(id) => (1u128 << 65) | id as u128,
        };
        PointerId::Custom(Uuid::from_u128(value))
    }
}

/// A host-provided pointer sample. UV uses a top-left origin and is independent
/// of the engine canvas resolution.
/// Forward real touch samples from the presenting window in device order;
/// cancel its active contacts before switching windows or losing focus.
#[derive(Clone, Copy, Debug, Message)]
pub struct HirakuPointerInput {
    pub pointer: HirakuPointerId,
    pub uv: Vec2,
    pub phase: HirakuPointerPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HirakuScrollUnit {
    Line,
    Pixel,
}

/// Scroll at a canvas-relative position, using the same pointer identity as
/// move/press/release. Hosts decide how physical input maps to this message.
#[derive(Clone, Copy, Debug, Message)]
pub struct HirakuScrollInput {
    pub pointer: HirakuPointerId,
    pub uv: Vec2,
    pub delta: Vec2,
    pub unit: HirakuScrollUnit,
}

/// Hosts forward ordered canvas pointer samples in this `First` set before picking,
/// and keyboard/controller actions in `PreUpdate` before pacing and story timers.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct HirakuHostInput;

/// Present only for projects which opt into physical keyboard UI navigation.
#[derive(Resource, Default)]
pub struct HirakuKeyboardFocus;

/// `gamepadNavigation: true` keeps the original positional host mapping.
/// A settings record can instead opt into device-specific faces and repeat timing.
#[derive(Resource, Clone, Copy, Debug, serde::Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct HirakuGamepadNavigation {
    pub nintendo_confirm_east: bool,
    pub left_trigger_confirms: bool,
    pub right_trigger_skips: bool,
    pub cardinal_navigation: bool,
    pub stick_threshold: f32,
    pub repeat_interval_ms: u32,
}

impl Default for HirakuGamepadNavigation {
    fn default() -> Self {
        Self { nintendo_confirm_east: false, left_trigger_confirms: false, right_trigger_skips: false, cardinal_navigation: false,
            stick_threshold: 0.95, repeat_interval_ms: 70 }
    }
}

/// Canvas-relative navigation. Headless/embedded hosts can submit these
/// directly without installing a physical keyboard plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusCommand {
    Next, Previous, Left, Right, Up, Down,
    /// Activate the selection, or request ordinary advance if none exists.
    Confirm,
    /// Ends confirm's held appearance and press callbacks, including on focus loss.
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HirakuAction {
    /// Hosts send both press and release, including release on focus loss.
    FastForwardHeld(bool),
    ToggleFastForward,
    /// A player press without another story action (e.g. an unmapped key).
    InterruptFastForward,
    NextDialogue,
    RestoreInterface,
    Choice(usize),
    Focus(FocusCommand),
    Back,
}

#[derive(Clone, Copy, Debug, Message)]
pub struct HirakuActionInput(pub HirakuAction);

/// Host-independent text editing commands. Hosts forward committed text (including
/// IME commits) here; the engine never reads physical keyboard state.
#[derive(Clone, Debug, Message)]
pub enum HirakuTextInput {
    Insert(String),
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    SelectAll,
    Submit,
    Cancel,
    /// Composition is presentation only; it does not emit onChange.
    Preedit(String),
}

#[derive(Default, Resource)]
pub struct HirakuTextFocus(pub Option<Entity>);

/// Autonomous scroll-motion commands produced by drag-scroll gestures in `First`
/// and consumed by `handle_screen_scroll` in `Update` (subject to modal admission).
#[derive(Clone, Copy, Debug, PartialEq, Message)]
pub(crate) enum ScrollMotionEvent {
    /// Launch inertia/momentum on a scrollable entity with initial scroll-offset velocity (logical px/s).
    Fling { entity: Entity, velocity: Vec2 },
    /// Immediately cancel any active autonomous scroll motion (momentum or smooth wheel) on `entity`.
    Cancel { entity: Entity },
}

const DRAG_SCROLL_THRESHOLD_PX: f32 = 8.0;
/// Minimum release speed (logical px/s) to launch scroll momentum.
pub(crate) const SCROLL_FLING_MIN_SPEED: f32 = 40.0;
/// Upper bound on fling speed (logical px/s) to prevent sub-millisecond spikes.
pub(crate) const SCROLL_FLING_MAX_SPEED: f32 = 4500.0;
/// Stationary pause duration (seconds) after which drag velocity is considered stale and discarded.
const SCROLL_FLING_STALE_SECS: f64 = 0.09;
/// Exponential smoothing time constant (seconds) for drag velocity estimation.
const SCROLL_VELOCITY_SMOOTH_TAU: f32 = 0.035;
/// Minimum dt floor (240 Hz) when estimating instantaneous velocity.
const SCROLL_VELOCITY_MIN_DT: f32 = 1.0 / 240.0;

#[derive(Clone, Default)]
struct DragVelocityTracker {
    /// Exponentially smoothed pointer velocity in logical px/s.
    velocity: Vec2,
    has_velocity: bool,
    /// Real-clock timestamp (seconds) of the last flushed movement sample.
    last_flush_time: Option<f64>,
    /// Unflushed movement delta accumulated within a single frame timestamp.
    pending_time: Option<f64>,
    pending_fallback_dt: f32,
    pending_delta: Vec2,
}

impl DragVelocityTracker {
    fn reset(&mut self, now: Option<f64>) {
        self.velocity = Vec2::ZERO;
        self.has_velocity = false;
        self.last_flush_time = now;
        self.pending_time = None;
        self.pending_fallback_dt = 0.0;
        self.pending_delta = Vec2::ZERO;
    }

    fn flush_pending(&mut self) {
        let Some(sample_time) = self.pending_time.take() else {
            return;
        };
        let delta = std::mem::take(&mut self.pending_delta);
        let fallback_dt = self.pending_fallback_dt;
        self.pending_fallback_dt = 0.0;
        let raw_dt = match self.last_flush_time {
            Some(prev) if sample_time > prev => (sample_time - prev) as f32,
            _ => fallback_dt,
        };
        self.last_flush_time = Some(sample_time);
        if delta.length_squared() <= 1e-6 || !delta.is_finite() {
            return;
        }
        let dt = if f64::from(raw_dt) > SCROLL_FLING_STALE_SECS {
            // Pointer paused stationary before resuming movement: discard pre-pause velocity
            // and measure this first post-pause move against the frame dt.
            self.velocity = Vec2::ZERO;
            self.has_velocity = false;
            fallback_dt
        } else {
            raw_dt
        };
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        let inst = (delta / dt.max(SCROLL_VELOCITY_MIN_DT)).clamp_length_max(SCROLL_FLING_MAX_SPEED);
        if !self.has_velocity {
            self.velocity = inst;
            self.has_velocity = true;
        } else {
            let alpha = 1.0 - (-dt / SCROLL_VELOCITY_SMOOTH_TAU).exp();
            self.velocity = self.velocity.lerp(inst, alpha);
        }
    }

    fn record_move(&mut self, delta: Vec2, now: f64, fallback_dt: f32) {
        if !delta.is_finite() || delta.length_squared() <= 1e-6 {
            return;
        }
        match self.pending_time {
            Some(t) if (now - t).abs() <= 1e-9 => {
                self.pending_delta += delta;
                if fallback_dt > self.pending_fallback_dt {
                    self.pending_fallback_dt = fallback_dt;
                }
            }
            Some(_) => {
                self.flush_pending();
                self.pending_time = Some(now);
                self.pending_fallback_dt = fallback_dt;
                self.pending_delta = delta;
            }
            None => {
                self.pending_time = Some(now);
                self.pending_fallback_dt = fallback_dt;
                self.pending_delta = delta;
            }
        }
    }

    fn finish_release(&mut self, now: f64) -> Vec2 {
        self.flush_pending();
        if !self.has_velocity {
            return Vec2::ZERO;
        }
        let idle_secs = self
            .last_flush_time
            .map_or(f64::INFINITY, |t| (now - t).max(0.0));
        if idle_secs > SCROLL_FLING_STALE_SECS {
            return Vec2::ZERO;
        }
        self.velocity
    }
}

#[derive(Clone)]
pub(crate) struct TouchScrollGesture {
    origin: Vec2,
    last: Vec2,
    target: Option<(Entity, bevy::picking::backend::HitData)>,
    target_resolved: bool,
    dragging: bool,
    stroke: Option<multi_touch::Stroke>,
    velocity: DragVelocityTracker,
}

#[derive(Component)]
pub(crate) struct RetiredTouchPointer(bool);

pub(crate) fn cleanup_touch_pointers(
    mut commands: Commands,
    mut redraw: crate::redraw::Redraw,
    mut retired: Query<(
        Entity,
        &mut RetiredTouchPointer,
        &mut bevy::picking::pointer::PointerLocation,
    )>,
) {
    for (entity, mut retired, mut location) in &mut retired {
        if retired.0 {
            commands.entity(entity).try_despawn();
        } else {
            // Picking clears previous hovered entities by iterating live pointer
            // entities. Keep the finger for one location-less picking pass;
            // removing it immediately can leave widgets permanently Pressed.
            location.location = None;
            retired.0 = true;
            redraw.request();
        }
    }
}

/// Inactive/outside-canvas shader `pointer` uniform value:
/// `xy = (-1.0, -1.0)` (outside), `z = 0.0` (not pressed), `w = 0.0` (not hovering).
pub(crate) const INACTIVE_POINTER_UNIFORM: Vec4 = Vec4::new(-1.0, -1.0, 0.0, 0.0);

#[derive(Clone, Copy, Debug, PartialEq)]
struct ActivePointerEntry {
    uv: Vec2,
    pressed: bool,
}

/// Canonical canvas pointer state in normalized presentation UV space (`[0, 1] x [0, 1]`,
/// top-left `(0, 0)` to bottom-right `(1, 1)`), maintained by [`bridge_virtual_pointers`].
///
/// Exposed to custom UI shaders via `@group(1) @binding(11) var<uniform> pointer: vec4<f32>`:
/// - `xy`: normalized canvas UV `[0.0, 1.0]`, or `(-1.0, -1.0)` when cursor is outside/inactive
/// - `z`: `1.0` when primary pointer/touch is pressed while active on canvas, `0.0` otherwise
/// - `w`: `1.0` when pointer is inside/hovering the canvas, `0.0` otherwise
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct CanvasPointerState {
    entries: HashMap<HirakuPointerId, ActivePointerEntry>,
    active: Option<HirakuPointerId>,
    uniform: Vec4,
}

impl Default for CanvasPointerState {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            active: None,
            uniform: INACTIVE_POINTER_UNIFORM,
        }
    }
}

impl CanvasPointerState {
    /// Returns the packed shader uniform `(u, v, pressed, inside)` or `(-1.0, -1.0, 0.0, 0.0)`
    /// when outside/inactive.
    pub fn shader_vec4(&self) -> Vec4 {
        self.uniform
    }

    /// Returns the active normalized canvas UV in `[0.0, 1.0]` when inside the canvas.
    pub fn uv(&self) -> Option<Vec2> {
        self.active
            .and_then(|id| self.entries.get(&id))
            .map(|entry| entry.uv)
    }

    /// Returns `true` when the active pointer/touch is pressed on the canvas.
    pub fn is_pressed(&self) -> bool {
        self.active
            .and_then(|id| self.entries.get(&id))
            .is_some_and(|entry| entry.pressed)
    }

    /// Returns `true` when a pointer/touch is currently inside/hovering the canvas.
    pub fn is_inside(&self) -> bool {
        self.uv().is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.active = None;
        self.uniform = INACTIVE_POINTER_UNIFORM;
    }

    pub(crate) fn remove_pointer(&mut self, pointer: HirakuPointerId) {
        if self.entries.remove(&pointer).is_some() {
            if self.active == Some(pointer) {
                self.active = None;
            }
            self.recompute();
        }
    }

    pub(crate) fn apply_sample(&mut self, sample: HirakuPointerInput) {
        if !sample.uv.is_finite() {
            return;
        }
        let in_bounds =
            sample.uv.cmpge(Vec2::ZERO).all() && sample.uv.cmple(Vec2::ONE).all();
        let is_touch = matches!(sample.pointer, HirakuPointerId::Touch(_));
        match sample.phase {
            HirakuPointerPhase::Move => {
                if !in_bounds {
                    self.entries.remove(&sample.pointer);
                    if self.active == Some(sample.pointer) {
                        self.active = None;
                    }
                } else if is_touch {
                    if let Some(entry) = self.entries.get_mut(&sample.pointer) {
                        entry.uv = sample.uv;
                        self.active = Some(sample.pointer);
                    }
                } else {
                    self.entries
                        .entry(sample.pointer)
                        .and_modify(|entry| entry.uv = sample.uv)
                        .or_insert(ActivePointerEntry {
                            uv: sample.uv,
                            pressed: false,
                        });
                    self.active = Some(sample.pointer);
                }
            }
            HirakuPointerPhase::Reproject => {
                if !in_bounds {
                    self.entries.remove(&sample.pointer);
                    if self.active == Some(sample.pointer) {
                        self.active = None;
                    }
                } else if let Some(entry) = self.entries.get_mut(&sample.pointer) {
                    entry.uv = sample.uv;
                }
            }
            HirakuPointerPhase::Press => {
                if !in_bounds {
                    self.entries.remove(&sample.pointer);
                    if self.active == Some(sample.pointer) {
                        self.active = None;
                    }
                } else {
                    self.entries.insert(
                        sample.pointer,
                        ActivePointerEntry {
                            uv: sample.uv,
                            pressed: true,
                        },
                    );
                    self.active = Some(sample.pointer);
                }
            }
            HirakuPointerPhase::Release => {
                if is_touch || !in_bounds {
                    self.entries.remove(&sample.pointer);
                    if self.active == Some(sample.pointer) {
                        self.active = None;
                    }
                } else {
                    self.entries.insert(
                        sample.pointer,
                        ActivePointerEntry {
                            uv: sample.uv,
                            pressed: false,
                        },
                    );
                    self.active = Some(sample.pointer);
                }
            }
            HirakuPointerPhase::Cancel => {
                self.entries.remove(&sample.pointer);
                if self.active == Some(sample.pointer) {
                    self.active = None;
                }
            }
        }
        self.recompute();
    }

    pub(crate) fn apply_scroll(&mut self, scroll: HirakuScrollInput) {
        if !scroll.uv.is_finite()
            || !scroll.uv.cmpge(Vec2::ZERO).all()
            || !scroll.uv.cmple(Vec2::ONE).all()
        {
            return;
        }
        if matches!(scroll.pointer, HirakuPointerId::Pointer(_)) {
            self.entries
                .entry(scroll.pointer)
                .and_modify(|entry| entry.uv = scroll.uv)
                .or_insert(ActivePointerEntry {
                    uv: scroll.uv,
                    pressed: false,
                });
            self.active = Some(scroll.pointer);
            self.recompute();
        }
    }

    fn recompute(&mut self) {
        if !self.active.is_some_and(|id| self.entries.contains_key(&id)) {
            self.active = self
                .entries
                .iter()
                .min_by_key(|(id, entry)| {
                    let kind_and_id = match **id {
                        HirakuPointerId::Pointer(n) => (0u8, n),
                        HirakuPointerId::Touch(n) => (1u8, n),
                    };
                    (!entry.pressed, kind_and_id)
                })
                .map(|(id, _)| *id);
        }
        self.uniform = match self.active.and_then(|id| self.entries.get(&id)) {
            Some(entry) => Vec4::new(
                entry.uv.x,
                entry.uv.y,
                if entry.pressed { 1.0 } else { 0.0 },
                1.0,
            ),
            None => INACTIVE_POINTER_UNIFORM,
        };
    }
}

#[derive(Clone, Copy)]
pub(crate) struct VirtualPointerState {
    uv: Vec2,
    position: Vec2,
    entity: Entity,
}

/// Projects a presentation-space UV (`[0, 1] x [0, 1]`) through the active UI/canvas
/// camera transform into Bevy UI picking logical coordinates (`render_size / render_scale`).
pub(crate) fn ui_picking_position(
    uv: Vec2,
    canvas: &HirakuCanvas,
    camera_views: Option<&crate::render::camera::CameraState>,
) -> Vec2 {
    ui_picking_position_for_size(
        uv,
        canvas.logical_size().as_vec2(),
        canvas.picking_logical_size(),
        camera_views,
    )
}

fn ui_picking_position_for_size(
    uv: Vec2,
    logical_size: Vec2,
    picking_logical_size: Vec2,
    camera_views: Option<&crate::render::camera::CameraState>,
) -> Vec2 {
    let uv = uv.clamp(Vec2::ZERO, Vec2::ONE);
    let source_uv = camera_views.map_or(uv, |views| views.ui_source_uv(uv, logical_size));
    source_uv * picking_logical_size
}

fn cancel_touch_pick(
    pointer: HirakuPointerId,
    pointers: &HashMap<HirakuPointerId, VirtualPointerState>,
    target: &bevy::camera::NormalizedRenderTarget,
    output: &mut MessageWriter<PointerInput>,
) {
    if let Some(state) = pointers.get(&pointer) {
        output.write(PointerInput::new(
            pointer.picking_id(),
            Location {
                target: target.clone(),
                position: state.position,
            },
            PointerAction::Cancel,
        ));
    }
}

fn retire_touch_pointer(
    pointer: HirakuPointerId,
    pointers: &mut HashMap<HirakuPointerId, VirtualPointerState>,
    commands: &mut Commands,
) {
    if let Some(state) = pointers.remove(&pointer) {
        commands
            .entity(state.entity)
            .try_insert(RetiredTouchPointer(false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_host_input_wakes_the_bridge_then_returns_to_idle() {
        use bevy::{ecs::message::MessageCursor, window::RequestRedraw};
        for pointer in [HirakuPointerId::Pointer(0), HirakuPointerId::Touch(7)] {
            let mut app = App::new();
            app.init_resource::<bevy::picking::pointer::PointerMap>();
            app.insert_resource(HirakuCanvas::new(
                Handle::default(),
                UVec2::new(800, 600),
            ))
            .insert_resource(HirakuInputTarget(Handle::default()))
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<HirakuActionInput>()
            .add_message::<HirakuTextInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<RequestRedraw>()
            .add_systems(First, bridge_virtual_pointers)
            // Host picking happens after First; no animation or subsequent
            // physical input is available to drive another frame here.
            .add_systems(
                Update,
                move |mut sent: Local<bool>, mut output: MessageWriter<HirakuPointerInput>| {
                    if !*sent {
                        *sent = true;
                        output.write(HirakuPointerInput {
                            pointer,
                            uv: Vec2::splat(0.5),
                            phase: HirakuPointerPhase::Press,
                        });
                    }
                },
            )
            .add_systems(Last, request_input_redraw);
            let mut redraws = MessageCursor::<RequestRedraw>::default();
            let mut inputs = MessageCursor::<PointerInput>::default();
            app.update();
            assert_eq!(
                inputs
                    .read(app.world().resource::<Messages<PointerInput>>())
                    .count(),
                0
            );
            assert_eq!(
                redraws
                    .read(app.world().resource::<Messages<RequestRedraw>>())
                    .count(),
                1
            );
            app.update();
            assert!(
                inputs
                    .read(app.world().resource::<Messages<PointerInput>>())
                    .any(|event| matches!(
                        event.action,
                        PointerAction::Press(PointerButton::Primary)
                    ))
            );
            assert_eq!(
                redraws
                    .read(app.world().resource::<Messages<RequestRedraw>>())
                    .count(),
                1
            );
            app.update();
            assert_eq!(
                redraws
                    .read(app.world().resource::<Messages<RequestRedraw>>())
                    .count(),
                0
            );
        }
    }

    #[test]
    fn non_pointer_input_also_requests_a_follow_up_frame() {
        use bevy::{ecs::message::MessageCursor, window::RequestRedraw};
        let mut app = App::new();
        app.add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<HirakuActionInput>()
            .add_message::<HirakuTextInput>()
            .add_message::<RequestRedraw>()
            .add_systems(Last, request_input_redraw);
        let mut redraws = MessageCursor::<RequestRedraw>::default();
        app.world_mut()
            .write_message(HirakuActionInput(HirakuAction::NextDialogue));
        app.world_mut()
            .write_message(HirakuTextInput::Insert("Alice".into()));
        app.world_mut().write_message(HirakuScrollInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::splat(0.5),
            delta: Vec2::Y,
            unit: HirakuScrollUnit::Line,
        });
        app.update();
        assert_eq!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count(),
            1
        );
        app.update();
        assert_eq!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count(),
            0
        );
    }

    #[test]
    fn retiring_touch_allows_picking_to_clear_previous_widget_state() {
        use bevy::picking::{
            backend::HitData,
            hover::{HoverMap, PickingInteraction, PreviousHoverMap, update_interactions},
        };
        let mut app = App::new();
        app.init_resource::<bevy::picking::pointer::PointerMap>()
            .init_resource::<HoverMap>()
            .init_resource::<PreviousHoverMap>()
            .add_systems(Update, update_interactions)
            .add_systems(Last, cleanup_touch_pointers);
        let id = HirakuPointerId::Touch(3).picking_id();
        let pointer = app.world_mut().spawn((id, RetiredTouchPointer(false))).id();
        let widget = app.world_mut().spawn(PickingInteraction::None).id();
        let hits = [(widget, HitData::new(widget, 0.0, None, None))]
            .into_iter()
            .collect();
        app.world_mut()
            .resource_mut::<HoverMap>()
            .0
            .insert(id, hits);
        app.update();
        assert!(
            app.world().get_entity(pointer).is_ok(),
            "picking needs the retired pointer for cleanup"
        );
        assert_eq!(
            *app.world()
                .get::<PickingInteraction>(widget)
                .expect("widget"),
            PickingInteraction::Hovered
        );
        let hits = app
            .world_mut()
            .resource_mut::<HoverMap>()
            .0
            .remove(&id)
            .expect("hover hits");
        app.world_mut()
            .resource_mut::<PreviousHoverMap>()
            .0
            .insert(id, hits);
        app.update();
        assert_eq!(
            *app.world()
                .get::<PickingInteraction>(widget)
                .expect("widget"),
            PickingInteraction::None
        );
        assert!(app.world().get_entity(pointer).is_err());
    }

    #[test]
    fn touch_scroll_cancels_click_and_keeps_fingers_independent() {
        use bevy::picking::{backend::HitData, hover::HoverMap};
        let mut app = App::new();
        app.init_resource::<bevy::picking::pointer::PointerMap>();
        app.insert_resource(HirakuCanvas::new(
            Handle::default(),
            UVec2::new(800, 600),
        ))
        .insert_resource(HirakuInputTarget(Handle::default()))
        .init_resource::<HoverMap>()
        .add_message::<HirakuPointerInput>()
        .add_message::<HirakuScrollInput>()
        .add_message::<PointerInput>()
        .add_message::<PointerScroll>()
        .add_systems(Update, bridge_virtual_pointers)
        .add_systems(Last, cleanup_touch_pointers);
        let scrollable = app
            .world_mut()
            .spawn((
                Node {
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(),
            ))
            .id();
        let child = app.world_mut().spawn(ChildOf(scrollable)).id();
        let finger = HirakuPointerId::Touch(0);
        assert_ne!(
            finger.picking_id(),
            HirakuPointerId::Pointer(0).picking_id()
        );
        assert_ne!(
            finger.picking_id(),
            HirakuPointerId::Pointer(u64::MAX).picking_id()
        );
        assert_ne!(
            finger.picking_id(),
            HirakuPointerId::Touch(u64::MAX).picking_id()
        );
        app.world_mut()
            .resource_mut::<HoverMap>()
            .0
            .entry(finger.picking_id())
            .or_default()
            .insert(
                child,
                HitData {
                    camera: scrollable,
                    depth: 0.0,
                    position: None,
                    normal: None,
                    extra: None,
                },
            );
        for (pointer, phase, uv) in [
            (finger, HirakuPointerPhase::Press, Vec2::splat(0.5)),
            (
                HirakuPointerId::Touch(1),
                HirakuPointerPhase::Press,
                Vec2::splat(0.5),
            ),
            (finger, HirakuPointerPhase::Move, Vec2::new(0.5, 0.4)),
            (finger, HirakuPointerPhase::Move, Vec2::new(0.5, 0.3)),
            (finger, HirakuPointerPhase::Release, Vec2::new(0.5, 0.3)),
            (
                HirakuPointerId::Touch(1),
                HirakuPointerPhase::Release,
                Vec2::splat(0.5),
            ),
        ] {
            app.world_mut()
                .write_message(HirakuPointerInput { pointer, phase, uv });
        }
        app.update();
        let scrolls = app
            .world_mut()
            .resource_mut::<Messages<PointerScroll>>()
            .drain()
            .collect::<Vec<_>>();
        assert_eq!(scrolls.len(), 2);
        for event in scrolls {
            assert_eq!(event.entity, scrollable);
            assert_eq!(event.pointer.id, finger.picking_id());
            assert!((event.y + 60.0).abs() < 0.001);
            assert_eq!(event.unit, bevy::input::mouse::MouseScrollUnit::Pixel);
        }
        let events = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect::<Vec<_>>();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.pointer_id == finger.picking_id()
                    && matches!(event.action, PointerAction::Cancel))
                .count(),
            1
        );
        assert!(
            !events
                .iter()
                .any(|event| event.pointer_id == finger.picking_id()
                    && matches!(event.action, PointerAction::Release(_)))
        );
        assert!(events.iter().any(|event| event.pointer_id
            == HirakuPointerId::Touch(1).picking_id()
            && matches!(event.action, PointerAction::Release(_))));
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&PointerId>()
                .iter(app.world())
                .count(),
            0,
            "released virtual fingers are removed after event dispatch"
        );
    }

    #[test]
    fn scroll_sets_virtual_pointer_location_and_preserves_delta_units() {
        let mut app = App::new();
        app.init_resource::<bevy::picking::pointer::PointerMap>();
        app.insert_resource(HirakuCanvas::new(
            Handle::default(),
            UVec2::new(800, 600),
        ))
        .insert_resource(HirakuInputTarget(Handle::default()))
        .add_message::<HirakuPointerInput>()
        .add_message::<HirakuScrollInput>()
        .add_message::<PointerInput>()
        .add_message::<PointerScroll>()
        .add_systems(Update, bridge_virtual_pointers);
        for unit in [HirakuScrollUnit::Line, HirakuScrollUnit::Pixel] {
            app.world_mut().write_message(HirakuScrollInput {
                pointer: HirakuPointerId::Pointer(7),
                uv: Vec2::new(0.25, 0.75),
                delta: Vec2::new(1.0, -2.0),
                unit,
            });
            app.update();
            let events = app
                .world_mut()
                .resource_mut::<Messages<PointerInput>>()
                .drain()
                .collect::<Vec<_>>();
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].pointer_id, PointerId::Custom(Uuid::from_u128(8)));
            assert_eq!(events[0].location.position, Vec2::new(200.0, 450.0));
            assert!(matches!(events[0].action, PointerAction::Move { .. }));
            assert_eq!(events[1].pointer_id, events[0].pointer_id);
            let PointerAction::Scroll {
                x, y, unit: actual, ..
            } = events[1].action
            else {
                panic!("expected scroll")
            };
            assert_eq!((x, y), (1.0, -2.0));
            assert_eq!(
                actual,
                match unit {
                    HirakuScrollUnit::Line => bevy::input::mouse::MouseScrollUnit::Line,
                    HirakuScrollUnit::Pixel => bevy::input::mouse::MouseScrollUnit::Pixel,
                }
            );
        }
    }

    #[test]
    fn pointer_mapping_and_ui_picking_are_invariant_across_render_scales() {
        use bevy::{
            app::HierarchyPropagatePlugin,
            camera::{ComputedCameraValues, RenderTargetInfo},
            picking::backend::PointerHits,
            ui::{
                ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiSystems,
                picking_backend::{UiPickingSettings, ui_picking},
                update::propagate_ui_target_cameras,
            },
        };

        let logical = UVec2::new(1280, 720);
        for scale in [0.5_f32, 1.0, 2.0] {
            let mut app = App::new();
            app.add_plugins((
                HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(PostUpdate),
                HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(PostUpdate),
            ))
            .init_resource::<bevy::picking::pointer::PointerMap>()
            .init_resource::<bevy::ui::UiScale>()
            .init_resource::<bevy::ui::UiStack>()
            .init_resource::<bevy::ui::ui_surface::UiSurface>()
            .init_resource::<bevy::text::FontCx>()
            .init_resource::<bevy::text::RemSize>()
            .init_resource::<UiPickingSettings>()
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<PointerHits>()
            .configure_sets(
                PostUpdate,
                (
                    UiSystems::Prepare,
                    UiSystems::Propagate,
                    UiSystems::Content,
                    UiSystems::Layout,
                )
                    .chain(),
            )
            .configure_sets(
                PostUpdate,
                (
                    bevy::app::PropagateSet::<ComputedUiTargetCamera>::default(),
                    bevy::app::PropagateSet::<ComputedUiRenderTargetInfo>::default(),
                )
                    .in_set(UiSystems::Propagate),
            )
            .add_systems(First, bridge_virtual_pointers)
            .add_systems(PreUpdate, ui_picking)
            .add_systems(
                PostUpdate,
                (
                    propagate_ui_target_cameras.in_set(UiSystems::Prepare),
                    bevy::ui::ui_layout_system.in_set(UiSystems::Layout),
                ),
            );

            let image_handle = Handle::<Image>::default();
            let canvas = HirakuCanvas::with_render_scale(image_handle.clone(), logical, scale);
            let physical = canvas.render_size();
            let render_target = RenderTarget::Image(canvas.image_render_target());
            app.insert_resource(canvas)
                .insert_resource(HirakuInputTarget(image_handle));

            app.world_mut().spawn((
                Camera2d,
                IsDefaultUiCamera,
                render_target,
                Camera {
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: physical,
                            scale_factor: scale,
                        }),
                        ..default()
                    },
                    ..default()
                },
            ));

            // Full-viewport root with authored child rect: x in [100, 300], y in [50, 150].
            let root = app
                .world_mut()
                .spawn((
                    Node {
                        width: percent(100.0),
                        height: percent(100.0),
                        ..default()
                    },
                    Pickable::IGNORE,
                    InheritedVisibility::VISIBLE,
                ))
                .id();
            let button = app
                .world_mut()
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(100.0),
                        top: px(50.0),
                        width: px(200.0),
                        height: px(100.0),
                        ..default()
                    },
                    Pickable::default(),
                    InheritedVisibility::VISIBLE,
                    ChildOf(root),
                ))
                .id();
            {
                let mut stack = app.world_mut().resource_mut::<bevy::ui::UiStack>();
                stack.uinodes.extend([root, button]);
                stack.partition.push(0..2);
            }

            // Run layout & stack computation first.
            app.update();
            let computed = app.world().get::<ComputedNode>(button).unwrap();
            assert_eq!(
                computed.size(),
                Vec2::new(200.0 * scale, 100.0 * scale),
                "button physical size must scale cleanly at {scale}x"
            );
            assert!(
                (computed.inverse_scale_factor() - scale.recip()).abs() < 1e-6,
                "button inverse_scale_factor mismatch at {scale}x"
            );
            let global_tf = app.world().get::<UiGlobalTransform>(button).unwrap();
            assert!(
                (global_tf.translation - Vec2::new(200.0 * scale, 100.0 * scale)).length() < 1e-3,
                "button physical center must be (200*scale, 100*scale) at {scale}x, got {:?}",
                global_tf.translation
            );

            // Sample inside the button (logical (200, 100) -> UV (200/1280, 100/720)).
            let inside_uv = Vec2::new(200.0 / 1280.0, 100.0 / 720.0);
            app.world_mut().write_message(HirakuPointerInput {
                pointer: HirakuPointerId::Pointer(0),
                uv: inside_uv,
                phase: HirakuPointerPhase::Move,
            });
            app.update();
            let inputs: Vec<_> = app
                .world_mut()
                .resource_mut::<Messages<PointerInput>>()
                .drain()
                .collect();
            assert_eq!(inputs.len(), 1);
            assert!(
                (inputs[0].location.position - Vec2::new(200.0, 100.0)).length() < 1e-4,
                "virtual pointer position must stay in logical coords at {scale}x"
            );
            let ptr_entity = app
                .world_mut()
                .query_filtered::<Entity, With<PointerId>>()
                .single(app.world())
                .unwrap();
            app.world_mut()
                .entity_mut(ptr_entity)
                .insert(bevy::picking::pointer::PointerLocation::new(
                    inputs[0].location.clone(),
                ));
            app.update();
            let hits: Vec<_> = app
                .world_mut()
                .resource_mut::<Messages<PointerHits>>()
                .drain()
                .collect();
            assert!(
                hits.iter()
                    .any(|h| h.picks.iter().any(|(entity, _)| *entity == button)),
                "expected ui_picking to hit button at logical (200, 100) under {scale}x render scale"
            );

            // Sample just outside the button's left edge (logical (99, 100)) and right edge (logical (301, 100)).
            for (label, outside_logical) in [
                ("left", Vec2::new(99.0, 100.0)),
                ("right", Vec2::new(301.0, 100.0)),
                ("top", Vec2::new(200.0, 49.0)),
                ("bottom", Vec2::new(200.0, 151.0)),
            ] {
                let outside_uv = outside_logical / logical.as_vec2();
                app.world_mut().write_message(HirakuPointerInput {
                    pointer: HirakuPointerId::Pointer(0),
                    uv: outside_uv,
                    phase: HirakuPointerPhase::Move,
                });
                app.update();
                let inputs: Vec<_> = app
                    .world_mut()
                    .resource_mut::<Messages<PointerInput>>()
                    .drain()
                    .collect();
                app.world_mut()
                    .entity_mut(ptr_entity)
                    .insert(bevy::picking::pointer::PointerLocation::new(
                        inputs[0].location.clone(),
                    ));
                // Clear any PointerHits emitted during the previous update before PointerLocation moved.
                app.world_mut()
                    .resource_mut::<Messages<PointerHits>>()
                    .clear();
                app.update();
                let hits: Vec<_> = app
                    .world_mut()
                    .resource_mut::<Messages<PointerHits>>()
                    .drain()
                    .collect();
                assert!(
                    !hits
                        .iter()
                        .any(|h| h.picks.iter().any(|(entity, _)| *entity == button)),
                    "expected ui_picking to miss button {label} edge at logical {outside_logical:?} under {scale}x render scale"
                );
            }
        }
    }

    #[test]
    fn stationary_virtual_pointer_updates_target_scale_when_render_scale_changes() {
        let mut app = App::new();
        let image = Handle::<Image>::default();
        app.init_resource::<bevy::picking::pointer::PointerMap>()
            .insert_resource(HirakuCanvas::with_render_scale(
            image.clone(),
            UVec2::new(1280, 720),
            1.0,
        ))
        .insert_resource(HirakuInputTarget(image.clone()))
        .add_message::<HirakuPointerInput>()
        .add_message::<HirakuScrollInput>()
        .add_message::<PointerInput>()
        .add_message::<PointerScroll>()
        .add_systems(Update, bridge_virtual_pointers);

        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::splat(0.5),
            phase: HirakuPointerPhase::Move,
        });
        app.update();
        let first_loc = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .next()
            .unwrap()
            .location;
        let ptr_entity = app
            .world_mut()
            .query_filtered::<Entity, With<PointerId>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .entity_mut(ptr_entity)
            .insert(bevy::picking::pointer::PointerLocation::new(first_loc));

        // Change render_scale to 2.0 without sending any new pointer motion.
        *app.world_mut().resource_mut::<HirakuCanvas>() =
            HirakuCanvas::with_render_scale(image.clone(), UVec2::new(1280, 720), 2.0);
        app.update();

        let loc = app
            .world()
            .get::<bevy::picking::pointer::PointerLocation>(ptr_entity)
            .unwrap()
            .location()
            .unwrap();
        let bevy::camera::NormalizedRenderTarget::Image(rt) = &loc.target else {
            panic!("expected image render target");
        };
        assert_eq!(rt.handle, image);
        assert!((rt.scale_factor - 2.0).abs() < 1e-6);

        // R9: Switch aspect 1280x720 -> 1280x960 (4:3) with stationary pointer at UV (0.5, 0.5).
        // Cached PointerLocation must reproject to (640, 480) and the next sample at UV (0.5, 0.5)
        // must produce zero artificial delta!
        *app.world_mut().resource_mut::<HirakuCanvas>() =
            HirakuCanvas::with_render_scale(image.clone(), UVec2::new(1280, 960), 2.0);
        app.update();
        let loc_after_aspect = app
            .world()
            .get::<bevy::picking::pointer::PointerLocation>(ptr_entity)
            .unwrap()
            .location()
            .unwrap();
        assert!(
            loc_after_aspect.position.distance(Vec2::new(640.0, 480.0)) < 1e-3,
            "stationary pointer must reproject to new center (640, 480), got {:?}",
            loc_after_aspect.position
        );

        app.world_mut().resource_mut::<Messages<PointerInput>>().clear();
        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::splat(0.5),
            phase: HirakuPointerPhase::Move,
        });
        app.update();
        let next_input = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .next()
            .expect("pointer move input");
        assert!(
            matches!(next_input.action, PointerAction::Move { delta } if delta.length() < 1e-3),
            "rebasing after aspect change must prevent artificial delta, got {:?}",
            next_input.action
        );
    }

    #[test]
    fn virtual_pointer_waits_for_committed_ui_camera_geometry_and_wakes_next_frame() {
        use bevy::{
            camera::RenderTargetInfo,
            ecs::message::MessageCursor,
            window::RequestRedraw,
        };

        let mut app = App::new();
        app.init_resource::<bevy::picking::pointer::PointerMap>()
            .insert_resource(HirakuCanvas::new(Handle::default(), UVec2::new(1280, 720)))
            .insert_resource(HirakuInputTarget(Handle::default()))
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<HirakuActionInput>()
            .add_message::<HirakuTextInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<RequestRedraw>()
            .add_systems(First, bridge_virtual_pointers);

        let mut cam = Camera::default();
        cam.computed.target_info = Some(RenderTargetInfo {
            physical_size: UVec2::new(1280, 720),
            scale_factor: 1.0,
        });
        let initial_rt = app
            .world()
            .resource::<HirakuCanvas>()
            .image_render_target();
        let cam_entity = app
            .world_mut()
            .spawn((
                cam,
                IsDefaultUiCamera,
                RenderTarget::Image(initial_rt.clone()),
            ))
            .id();

        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::splat(0.5),
            phase: HirakuPointerPhase::Move,
        });
        app.update();
        let ptr_entity = app
            .world_mut()
            .query_filtered::<Entity, With<PointerId>>()
            .single(app.world())
            .expect("spawned virtual pointer");
        app.world_mut()
            .entity_mut(ptr_entity)
            .insert(bevy::picking::pointer::PointerLocation::new(Location {
                target: RenderTarget::Image(initial_rt).normalize(None).unwrap(),
                position: Vec2::new(640.0, 360.0),
            }));

        // Simulate `update_aspect` changing HirakuCanvas in `First` to 4:3 (1280x960 @ 1x)
        // BEFORE `PostUpdate` has updated `Camera::computed.target_info`!
        {
            let mut canvas = app.world_mut().resource_mut::<HirakuCanvas>();
            canvas.size = UVec2::new(1280, 960);
            canvas.render_size = UVec2::new(1280, 960);
        }
        let mut redraws = MessageCursor::<RequestRedraw>::default();
        let _ = redraws
            .read(app.world().resource::<Messages<RequestRedraw>>())
            .count();

        app.update();
        // On the uncommitted frame, pointer stays aligned with committed 1280x720 camera
        // geometry AND requests a redraw so the post-PostUpdate frame reprojects it.
        let loc_uncommitted = app
            .world()
            .get::<bevy::picking::pointer::PointerLocation>(ptr_entity)
            .unwrap()
            .location()
            .unwrap();
        assert!(
            loc_uncommitted.position.distance(Vec2::new(640.0, 360.0)) < 1e-3,
            "uncommitted frame must stay aligned with committed camera geometry, got {:?}",
            loc_uncommitted.position
        );
        assert!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count()
                > 0,
            "mismatched committed camera geometry must request a redraw"
        );

        // Now `PostUpdate` commits `Camera::computed.target_info` to 1280x960 @ 1.0x.
        app.world_mut()
            .get_mut::<Camera>(cam_entity)
            .unwrap()
            .computed
            .target_info = Some(RenderTargetInfo {
            physical_size: UVec2::new(1280, 960),
            scale_factor: 1.0,
        });
        app.update();
        let loc_committed = app
            .world()
            .get::<bevy::picking::pointer::PointerLocation>(ptr_entity)
            .unwrap()
            .location()
            .unwrap();
        assert!(
            loc_committed.position.distance(Vec2::new(640.0, 480.0)) < 1e-3,
            "once camera geometry commits, stationary pointer must reproject to (640, 480), got {:?}",
            loc_committed.position
        );
    }

    #[test]
    fn stationary_reprojection_rebases_gestures_without_triggering_swipe_or_scroll() {
        use crate::scene::widgets::{UiCallbackKind, UiCallbackRequest};
        use crate::script::ui::{UiContext, evaluate_ui_component_named_with_args};
        use crate::ui::{OverlayUiState, ScreenUiState};
        use bevy::picking::{backend::HitData, hover::HoverMap};

        // 1. Swipe guard: large UV jump via Reproject must NOT trigger an on_swipe callback,
        //    and subsequent physical movement must be measured only from the rebased position.
        {
            let spec = evaluate_ui_component_named_with_args(
                "memory://reproject_gesture.hks",
                "box {}.onSwipeLeft {}.onSwipeRight {}.onSwipeUp {}.onSwipeDown {}",
                UiContext::default(),
                &Default::default(),
                &Default::default(),
                &[crate::state::StoredValue::Map(Default::default())],
            )
            .expect("swipe gesture screen");
            let mut app = App::new();
            let image = Handle::<Image>::default();
            app.init_resource::<bevy::picking::pointer::PointerMap>()
                .init_resource::<ScreenUiState>()
                .init_resource::<OverlayUiState>()
                .insert_resource(HirakuCanvas::new(image.clone(), UVec2::new(1280, 720)))
                .insert_resource(HirakuInputTarget(image))
                .add_message::<HirakuPointerInput>()
                .add_message::<HirakuScrollInput>()
                .add_message::<PointerInput>()
                .add_message::<PointerScroll>()
                .add_message::<UiCallbackRequest>()
                .add_systems(Update, bridge_virtual_pointers);

            let root = app.world_mut().spawn_empty().id();
            {
                let mut cmds = app.world_mut().commands();
                multi_touch::mount(&mut cmds, root, &spec);
            }
            app.world_mut().flush();
            app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);

            let finger = HirakuPointerId::Touch(1);
            app.world_mut().write_message(HirakuPointerInput {
                pointer: finger,
                uv: Vec2::new(0.125, 0.5),
                phase: HirakuPointerPhase::Press,
            });
            app.update();

            // Simulate window/aspect reprojection shifting stationary contact by 640px horizontally.
            app.world_mut().write_message(HirakuPointerInput {
                pointer: finger,
                uv: Vec2::new(0.625, 0.5),
                phase: HirakuPointerPhase::Reproject,
            });
            app.update();
            app.world_mut().write_message(HirakuPointerInput {
                pointer: finger,
                uv: Vec2::new(0.625, 0.5),
                phase: HirakuPointerPhase::Release,
            });
            app.update();

            let callbacks: Vec<_> = app
                .world_mut()
                .resource_mut::<Messages<UiCallbackRequest>>()
                .drain()
                .filter(|r| r.kind == UiCallbackKind::Input)
                .collect();
            assert!(
                callbacks.is_empty(),
                "stationary Reproject must never trigger swipe callbacks, got {}",
                callbacks.len()
            );
        }

        // 2. Scroll guard: large UV jump via Reproject over a ScrollPosition node must NOT
        //    start dragging or emit PointerScroll, and must rebase origin/last cleanly.
        {
            let mut app = App::new();
            let image = Handle::<Image>::default();
            app.init_resource::<bevy::picking::pointer::PointerMap>()
                .init_resource::<HoverMap>()
                .insert_resource(HirakuCanvas::new(image.clone(), UVec2::new(1280, 720)))
                .insert_resource(HirakuInputTarget(image))
                .add_message::<HirakuPointerInput>()
                .add_message::<HirakuScrollInput>()
                .add_message::<PointerInput>()
                .add_message::<PointerScroll>()
                .add_systems(Update, bridge_virtual_pointers);

            let scroller = app
                .world_mut()
                .spawn((
                    Node {
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition::default(),
                ))
                .id();
            let finger = HirakuPointerId::Touch(2);
            app.world_mut()
                .resource_mut::<HoverMap>()
                .0
                .entry(finger.picking_id())
                .or_default()
                .insert(scroller, HitData::new(scroller, 0.0, None, None));

            app.world_mut().write_message(HirakuPointerInput {
                pointer: finger,
                uv: Vec2::new(0.5, 0.2),
                phase: HirakuPointerPhase::Press,
            });
            app.update();
            app.world_mut().resource_mut::<Messages<PointerInput>>().clear();
            app.world_mut().resource_mut::<Messages<PointerScroll>>().clear();

            // Reproject stationary finger across 432px vertically (way past 8px scroll threshold).
            app.world_mut().write_message(HirakuPointerInput {
                pointer: finger,
                uv: Vec2::new(0.5, 0.8),
                phase: HirakuPointerPhase::Reproject,
            });
            app.update();
            assert!(
                app.world().resource::<Messages<PointerScroll>>().is_empty(),
                "stationary Reproject must not emit PointerScroll"
            );
            assert!(
                app.world().resource::<Messages<PointerInput>>().is_empty(),
                "stationary Reproject must not emit Move or Cancel when not dragging"
            );

            // A tiny 2px physical move after reprojection must stay below the 8px scroll threshold
            // (proving gesture.origin was rebased to 0.8, not left at 0.2!).
            app.world_mut().write_message(HirakuPointerInput {
                pointer: finger,
                uv: Vec2::new(0.5, 0.8 + 2.0 / 720.0),
                phase: HirakuPointerPhase::Move,
            });
            app.update();
            assert!(
                app.world().resource::<Messages<PointerScroll>>().is_empty(),
                "2px physical move after Reproject must stay below scroll threshold"
            );

            // Real 20px physical drag from rebased origin triggers scroll with only the real delta.
            app.world_mut().write_message(HirakuPointerInput {
                pointer: finger,
                uv: Vec2::new(0.5, 0.8 + 20.0 / 720.0),
                phase: HirakuPointerPhase::Move,
            });
            app.update();
            let scrolls: Vec<_> = app
                .world_mut()
                .resource_mut::<Messages<PointerScroll>>()
                .drain()
                .collect();
            assert_eq!(scrolls.len(), 1);
            assert!(
                (scrolls[0].y - 18.0).abs() < 1e-3,
                "expected physical delta ~18px after rebased 2px step, got {}",
                scrolls[0].y
            );

            // Out-of-bounds Reproject cancels and retires the contact.
            app.world_mut().resource_mut::<Messages<PointerInput>>().clear();
            app.world_mut().write_message(HirakuPointerInput {
                pointer: finger,
                uv: Vec2::new(-0.05, 0.5),
                phase: HirakuPointerPhase::Reproject,
            });
            app.update();
            let inputs: Vec<_> = app
                .world_mut()
                .resource_mut::<Messages<PointerInput>>()
                .drain()
                .collect();
            assert!(
                inputs
                    .iter()
                    .any(|p| matches!(p.action, PointerAction::Cancel)),
                "out-of-bounds Reproject must cancel the touch pick"
            );
        }
    }

    #[test]
    fn aspect_switch_camera_replacement_defers_pointer_input_until_committed() {
        use bevy::{
            camera::{ComputedCameraValues, RenderTargetInfo, ScalingMode},
            ecs::message::MessageCursor,
            picking::backend::PointerHits,
            ui::{
                ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiGlobalTransform, UiSystems,
                picking_backend::{UiPickingSettings, ui_picking},
                update::propagate_ui_target_cameras,
            },
            window::RequestRedraw,
        };

        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<bevy::picking::pointer::PointerMap>()
            .init_resource::<bevy::ui::UiStack>()
            .init_resource::<bevy::ui::ui_surface::UiSurface>()
            .init_resource::<bevy::ui::UiScale>()
            .init_resource::<bevy::text::FontCx>()
            .init_resource::<bevy::text::RemSize>()
            .init_resource::<UiPickingSettings>()
            .init_resource::<crate::storage::UserSettings>()
            .init_resource::<crate::script::story::ScriptRuntimeState>()
            .init_resource::<crate::effect::stage_composition::CompositionGpu>()
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<HirakuActionInput>()
            .add_message::<HirakuTextInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<PointerHits>()
            .add_message::<RequestRedraw>()
            .add_plugins((
                bevy::app::HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(PostUpdate),
                bevy::app::HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(PostUpdate),
            ))
            .configure_sets(
                PostUpdate,
                (
                    UiSystems::Prepare,
                    UiSystems::Propagate,
                    UiSystems::Content,
                    UiSystems::Layout,
                )
                    .chain(),
            )
            .configure_sets(
                PostUpdate,
                (
                    bevy::app::PropagateSet::<ComputedUiTargetCamera>::default(),
                    bevy::app::PropagateSet::<ComputedUiRenderTargetInfo>::default(),
                )
                    .in_set(UiSystems::Propagate),
            )
            .add_systems(
                First,
                bridge_virtual_pointers.after(crate::display::DisplayAspectSync),
            )
            .add_systems(PreUpdate, ui_picking)
            .add_systems(
                PostUpdate,
                (
                    propagate_ui_target_cameras.in_set(UiSystems::Prepare),
                    bevy::ui::ui_layout_system.in_set(UiSystems::Layout),
                ),
            );
        crate::display::install(&mut app);

        let logical_16_9 = UVec2::new(1280, 720);
        let output_image = app.world_mut().resource_mut::<Assets<Image>>().add(
            crate::render::camera::new_canvas_target_image(logical_16_9.x, logical_16_9.y),
        );
        let canvas = HirakuCanvas::new(output_image.clone(), logical_16_9);
        let initial_rt = RenderTarget::Image(canvas.image_render_target());
        app.insert_resource(canvas)
            .insert_resource(crate::display::DesignCanvasSize(logical_16_9))
            .insert_resource(HirakuInputTarget(output_image));

        let world_cam = app
            .world_mut()
            .spawn((
                crate::render::camera::WorldCamera,
                IsDefaultUiCamera,
                initial_rt,
                Projection::Orthographic(OrthographicProjection {
                    scaling_mode: ScalingMode::Fixed {
                        width: logical_16_9.x as f32,
                        height: logical_16_9.y as f32,
                    },
                    ..OrthographicProjection::default_3d()
                }),
                Camera {
                    order: -1,
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: logical_16_9,
                            scale_factor: 1.0,
                        }),
                        ..default()
                    },
                    ..default()
                },
            ))
            .id();

        // Bottom-anchored button at bottom: 20px, height: 80px (y in [620, 700] for 16:9,
        // and y in [860, 940] for 4:3 -> UV y = 0.9375 in 4:3 vs 0.9167 in 16:9!).
        let root = app
            .world_mut()
            .spawn((
                Node {
                    width: percent(100.0),
                    height: percent(100.0),
                    ..default()
                },
                Pickable::IGNORE,
                InheritedVisibility::VISIBLE,
            ))
            .id();
        let button = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(100.0),
                    bottom: px(20.0),
                    width: px(200.0),
                    height: px(80.0),
                    ..default()
                },
                Pickable::default(),
                InheritedVisibility::VISIBLE,
                ChildOf(root),
            ))
            .id();
        {
            let mut stack = app.world_mut().resource_mut::<bevy::ui::UiStack>();
            stack.uinodes.extend([root, button]);
            stack.partition.push(0..2);
        }

        // Baseline 16:9 frame: commits layout & ComputedUiTargetCamera to `world_cam`.
        app.update();
        assert_eq!(
            app.world()
                .get::<ComputedUiTargetCamera>(button)
                .and_then(|c| c.get()),
            Some(world_cam)
        );

        let mut redraws = MessageCursor::<RequestRedraw>::default();
        let _ = redraws
            .read(app.world().resource::<Messages<RequestRedraw>>())
            .count();

        // --- Transition 1: 16:9 -> 4:3 (replaces IsDefaultUiCamera with new CompositeCamera) ---
        app.world_mut()
            .resource_mut::<crate::storage::UserSettings>()
            .four_three = true;
        // Send a click on the bottom button's 4:3 coordinates (logical (200, 900) -> UV (200/1280, 900/960))
        // on the EXACT frame `display::update_aspect` spawns the new CompositeCamera with `target_info: None`.
        let button_uv_4_3 = Vec2::new(200.0 / 1280.0, 900.0 / 960.0);
        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: button_uv_4_3,
            phase: HirakuPointerPhase::Press,
        });
        app.update();

        let composite_cam = app
            .world_mut()
            .query_filtered::<Entity, With<IsDefaultUiCamera>>()
            .single(app.world())
            .expect("replacement default UI camera");
        assert_ne!(composite_cam, world_cam);
        assert!(
            app.world().resource::<Messages<PointerInput>>().is_empty(),
            "pointer input arriving on camera-replacement frame before target_info commits must be deferred"
        );
        assert!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count()
                > 0,
            "camera replacement must request a redraw"
        );

        // Simulate Bevy's camera_system committing `composite_cam.computed.target_info` to 1280x960
        // and run PostUpdate so UI layout commits to `composite_cam` (1280x960).
        app.world_mut()
            .get_mut::<Camera>(composite_cam)
            .unwrap()
            .computed
            .target_info = Some(RenderTargetInfo {
            physical_size: UVec2::new(1280, 960),
            scale_factor: 1.0,
        });
        // Run frame: `bridge_virtual_pointers` drains the deferred Press with committed 4:3 coords!
        app.update();
        let replayed: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect();
        assert!(
            replayed
                .iter()
                .any(|p| matches!(p.action, PointerAction::Press(PointerButton::Primary))
                    && (p.location.position - Vec2::new(200.0, 900.0)).length() < 1e-3),
            "deferred Press must replay cleanly at committed 4:3 logical coords (200, 900), got {:?}",
            replayed
        );
        // Verify ui_picking hits the button at the replayed location on the committed 4:3 layout.
        let ptr_entity = app
            .world_mut()
            .query_filtered::<Entity, With<PointerId>>()
            .single(app.world())
            .unwrap();
        let press_loc = replayed
            .iter()
            .find(|p| matches!(p.action, PointerAction::Press(_)))
            .unwrap()
            .location
            .clone();
        app.world_mut()
            .entity_mut(ptr_entity)
            .insert(bevy::picking::pointer::PointerLocation::new(press_loc));
        app.world_mut().resource_mut::<Messages<PointerHits>>().clear();
        app.update();
        let hits: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .drain()
            .collect();
        assert!(
            hits.iter()
                .any(|h| h.picks.iter().any(|(e, _)| *e == button)),
            "replayed 4:3 click must hit button in committed 4:3 layout"
        );
        assert_eq!(
            app.world()
                .get::<ComputedUiTargetCamera>(button)
                .and_then(|c| c.get()),
            Some(composite_cam)
        );

        // --- Transition 2: 4:3 -> 16:9 (despawns CompositeCamera, restores world_cam whose
        //     target_info already matches 1280x720 while UI nodes still reference despawned composite_cam!) ---
        app.world_mut()
            .resource_mut::<crate::storage::UserSettings>()
            .four_three = false;
        let button_uv_16_9 = Vec2::new(200.0 / 1280.0, 660.0 / 720.0);
        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: button_uv_16_9,
            phase: HirakuPointerPhase::Press,
        });
        app.update();

        // On the switch frame, UI nodes still referenced the despawned composite_cam during `First`,
        // so the Press must have been deferred rather than dropped into a stale PreUpdate picking pass!
        assert!(
            app.world().resource::<Messages<PointerInput>>().is_empty(),
            "pointer input on 4:3 -> 16:9 switch frame must defer until UI target camera commits"
        );
        // By the end of that frame's PostUpdate, UI nodes committed back to `world_cam`.
        assert_eq!(
            app.world()
                .get::<ComputedUiTargetCamera>(button)
                .and_then(|c| c.get()),
            Some(world_cam)
        );

        // Next frame: deferred Press replays against committed 16:9 world_cam & layout!
        app.update();
        let replayed_16_9: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect();
        assert!(
            replayed_16_9
                .iter()
                .any(|p| matches!(p.action, PointerAction::Press(PointerButton::Primary))
                    && (p.location.position - Vec2::new(200.0, 660.0)).length() < 1e-3),
            "deferred 16:9 Press must replay cleanly at (200, 660), got {:?}",
            replayed_16_9
        );
        let press_loc_16_9 = replayed_16_9
            .iter()
            .find(|p| matches!(p.action, PointerAction::Press(_)))
            .unwrap()
            .location
            .clone();
        app.world_mut()
            .entity_mut(ptr_entity)
            .insert(bevy::picking::pointer::PointerLocation::new(press_loc_16_9));
        app.world_mut().resource_mut::<Messages<PointerHits>>().clear();
        app.update();
        let hits_16_9: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .drain()
            .collect();
        assert!(
            hits_16_9
                .iter()
                .any(|h| h.picks.iter().any(|(e, _)| *e == button)),
            "replayed 16:9 click must hit button in committed 16:9 layout"
        );
        let _ = app.world().get::<UiGlobalTransform>(button);
    }

    #[test]
    fn explicit_ui_target_camera_subtrees_do_not_defer_pointer_input_or_loop_redraws() {
        use bevy::{
            camera::{ComputedCameraValues, RenderTargetInfo, ScalingMode},
            ecs::message::MessageCursor,
            ui::{
                ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiSystems,
                picking_backend::{UiPickingSettings, ui_picking},
                update::propagate_ui_target_cameras,
            },
            window::RequestRedraw,
        };

        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<bevy::picking::pointer::PointerMap>()
            .init_resource::<bevy::ui::UiStack>()
            .init_resource::<bevy::ui::ui_surface::UiSurface>()
            .init_resource::<bevy::ui::UiScale>()
            .init_resource::<bevy::text::FontCx>()
            .init_resource::<bevy::text::RemSize>()
            .init_resource::<UiPickingSettings>()
            .init_resource::<crate::storage::UserSettings>()
            .init_resource::<crate::script::story::ScriptRuntimeState>()
            .init_resource::<crate::effect::stage_composition::CompositionGpu>()
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<HirakuActionInput>()
            .add_message::<HirakuTextInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<bevy::picking::backend::PointerHits>()
            .add_message::<RequestRedraw>()
            .add_plugins((
                bevy::app::HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(PostUpdate),
                bevy::app::HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(PostUpdate),
            ))
            .configure_sets(
                PostUpdate,
                (
                    UiSystems::Prepare,
                    UiSystems::Propagate,
                    UiSystems::Content,
                    UiSystems::Layout,
                )
                    .chain(),
            )
            .configure_sets(
                PostUpdate,
                (
                    bevy::app::PropagateSet::<ComputedUiTargetCamera>::default(),
                    bevy::app::PropagateSet::<ComputedUiRenderTargetInfo>::default(),
                )
                    .in_set(UiSystems::Propagate),
            )
            .add_systems(
                First,
                bridge_virtual_pointers.after(crate::display::DisplayAspectSync),
            )
            .add_systems(PreUpdate, ui_picking)
            .add_systems(
                PostUpdate,
                (
                    propagate_ui_target_cameras.in_set(UiSystems::Prepare),
                    bevy::ui::ui_layout_system.in_set(UiSystems::Layout),
                ),
            );
        crate::display::install(&mut app);

        let logical_16_9 = UVec2::new(1280, 720);
        let output_image = app.world_mut().resource_mut::<Assets<Image>>().add(
            crate::render::camera::new_canvas_target_image(logical_16_9.x, logical_16_9.y),
        );
        let editor_image = app.world_mut().resource_mut::<Assets<Image>>().add(
            crate::render::camera::new_canvas_target_image(1920, 1080),
        );
        let canvas = HirakuCanvas::new(output_image.clone(), logical_16_9);
        let initial_rt = RenderTarget::Image(canvas.image_render_target());
        app.insert_resource(canvas)
            .insert_resource(crate::display::DesignCanvasSize(logical_16_9))
            .insert_resource(HirakuInputTarget(output_image));

        let world_cam = app
            .world_mut()
            .spawn((
                crate::render::camera::WorldCamera,
                IsDefaultUiCamera,
                initial_rt,
                Projection::Orthographic(OrthographicProjection {
                    scaling_mode: ScalingMode::Fixed {
                        width: logical_16_9.x as f32,
                        height: logical_16_9.y as f32,
                    },
                    ..OrthographicProjection::default_3d()
                }),
                Camera {
                    order: -1,
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: logical_16_9,
                            scale_factor: 1.0,
                        }),
                        ..default()
                    },
                    ..default()
                },
            ))
            .id();

        // Separate host/editor UI camera (like `EditorCamera` in in-process WASM editor).
        let editor_cam = app
            .world_mut()
            .spawn((
                Camera2d,
                RenderTarget::Image(editor_image.into()),
                Camera {
                    order: 10,
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: UVec2::new(1920, 1080),
                            scale_factor: 1.0,
                        }),
                        ..default()
                    },
                    ..default()
                },
            ))
            .id();

        // Default-camera game UI subtree (no explicit `UiTargetCamera`).
        let game_root = app
            .world_mut()
            .spawn((
                Node {
                    width: percent(100.0),
                    height: percent(100.0),
                    ..default()
                },
                Pickable::IGNORE,
                InheritedVisibility::VISIBLE,
            ))
            .id();
        let game_button = app
            .world_mut()
            .spawn((
                Node {
                    width: px(200.0),
                    height: px(80.0),
                    ..default()
                },
                Pickable::default(),
                InheritedVisibility::VISIBLE,
                ChildOf(game_root),
            ))
            .id();

        // Explicitly targeted editor UI subtrees: `UiTargetCamera(editor_cam)` is placed ONLY
        // on the roots while nested `ChildOf` descendants carry NO `UiTargetCamera` component.
        let editor_root = app
            .world_mut()
            .spawn((
                Node {
                    width: percent(100.0),
                    height: percent(100.0),
                    ..default()
                },
                UiTargetCamera(editor_cam),
                InheritedVisibility::VISIBLE,
            ))
            .id();
        let editor_workbench = app
            .world_mut()
            .spawn((Node::default(), ChildOf(editor_root)))
            .id();
        let editor_toolbar = app
            .world_mut()
            .spawn((Node::default(), ChildOf(editor_workbench)))
            .id();
        let editor_leaf = app
            .world_mut()
            .spawn((Node::default(), ChildOf(editor_toolbar)))
            .id();

        let tooltip_root = app
            .world_mut()
            .spawn((Node::default(), UiTargetCamera(editor_cam)))
            .id();
        let tooltip_label = app
            .world_mut()
            .spawn((Node::default(), ChildOf(tooltip_root)))
            .id();

        // Initial PostUpdate propagates `world_cam` to `game_*` and `editor_cam` to `editor_*`/`tooltip_*`.
        app.update();
        assert_eq!(
            app.world()
                .get::<ComputedUiTargetCamera>(game_button)
                .and_then(|c| c.get()),
            Some(world_cam)
        );
        for descendant in [editor_workbench, editor_toolbar, editor_leaf, tooltip_label] {
            assert!(
                app.world().get::<UiTargetCamera>(descendant).is_none(),
                "descendants must not carry explicit UiTargetCamera"
            );
            assert_eq!(
                app.world()
                    .get::<ComputedUiTargetCamera>(descendant)
                    .and_then(|c| c.get()),
                Some(editor_cam),
                "descendants must inherit ComputedUiTargetCamera(editor_cam)"
            );
        }

        // 1. Steady state: pointer input dispatches immediately without deferral, and subsequent
        //    idle frames emit zero RequestRedraw messages.
        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::new(0.25, 0.5),
            phase: HirakuPointerPhase::Press,
        });
        app.update();
        let immediate: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect();
        assert!(
            immediate
                .iter()
                .any(|p| matches!(p.action, PointerAction::Press(PointerButton::Primary))),
            "pointer Press must NOT be deferred when explicit UiTargetCamera subtrees exist"
        );

        let mut redraws = MessageCursor::<RequestRedraw>::default();
        let _ = redraws
            .read(app.world().resource::<Messages<RequestRedraw>>())
            .count();
        app.update();
        assert_eq!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count(),
            0,
            "explicit UiTargetCamera descendants must not trigger an endless redraw loop"
        );

        // 2. Replace `IsDefaultUiCamera` (16:9 -> 4:3): input defers on the uncommitted switch
        //    frame, then replays immediately once the default UI camera subtree commits.
        app.world_mut()
            .resource_mut::<crate::storage::UserSettings>()
            .four_three = true;
        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::new(0.5, 0.75),
            phase: HirakuPointerPhase::Release,
        });
        app.update();
        assert!(
            app.world().resource::<Messages<PointerInput>>().is_empty(),
            "input on uncommitted camera-replacement frame must still defer for 1 frame"
        );

        let composite_cam = app
            .world_mut()
            .query_filtered::<Entity, With<IsDefaultUiCamera>>()
            .single(app.world())
            .expect("replacement composite camera");
        app.world_mut()
            .get_mut::<Camera>(composite_cam)
            .unwrap()
            .computed
            .target_info = Some(RenderTargetInfo {
            physical_size: UVec2::new(1280, 960),
            scale_factor: 1.0,
        });

        // Next frame: default-camera subtree committed to `composite_cam` while editor descendants
        // still target `editor_cam` -> deferred Release must replay immediately!
        app.update();
        assert_eq!(
            app.world()
                .get::<ComputedUiTargetCamera>(editor_leaf)
                .and_then(|c| c.get()),
            Some(editor_cam)
        );
        let replayed: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect();
        assert!(
            replayed
                .iter()
                .any(|p| matches!(p.action, PointerAction::Release(PointerButton::Primary))
                    && (p.location.position - Vec2::new(640.0, 720.0)).length() < 1e-3),
            "deferred Release must replay at 4:3 logical (640, 720) despite editor subtree, got {:?}",
            replayed
        );

        // Following idle frame must emit zero redraw requests.
        let _ = redraws
            .read(app.world().resource::<Messages<RequestRedraw>>())
            .count();
        app.update();
        assert_eq!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count(),
            0,
            "idle frame after camera replacement commit must not request redraws"
        );
    }

    #[test]
    fn pointer_deferral_window_is_bounded_and_flushes_safely_when_camera_cannot_commit() {
        use bevy::{
            camera::{ComputedCameraValues, RenderTargetInfo},
            ecs::message::MessageCursor,
            window::RequestRedraw,
        };

        let mut app = App::new();
        let image = Handle::<Image>::default();
        let canvas = HirakuCanvas::new(image.clone(), UVec2::new(1280, 720));
        let rt = RenderTarget::Image(canvas.image_render_target());
        app.init_resource::<bevy::picking::pointer::PointerMap>()
            .insert_resource(canvas)
            .insert_resource(HirakuInputTarget(image))
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<RequestRedraw>()
            .add_systems(First, bridge_virtual_pointers);

        let initial_cam = app
            .world_mut()
            .spawn((
                IsDefaultUiCamera,
                rt.clone(),
                Camera {
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: UVec2::new(1280, 720),
                            scale_factor: 1.0,
                        }),
                        ..default()
                    },
                    ..default()
                },
            ))
            .id();
        app.update();

        // Replace `IsDefaultUiCamera` with a camera whose `computed.target_info` never commits,
        // and pump more than `MAX_DEFERRED_INPUT_SAMPLES` events across the deferral window.
        app.world_mut().entity_mut(initial_cam).despawn();
        app.world_mut()
            .spawn((IsDefaultUiCamera, rt, Camera::default()));

        for i in 0..(MAX_DEFERRED_INPUT_SAMPLES + 32) {
            let u = (i as f32 + 1.0) / (MAX_DEFERRED_INPUT_SAMPLES as f32 + 64.0);
            app.world_mut().write_message(HirakuPointerInput {
                pointer: HirakuPointerId::Pointer(0),
                uv: Vec2::new(u, 0.5),
                phase: HirakuPointerPhase::Move,
            });
        }
        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::new(0.5, 0.5),
            phase: HirakuPointerPhase::Press,
        });
        for i in 0..(MAX_DEFERRED_INPUT_SAMPLES + 16) {
            app.world_mut().write_message(HirakuScrollInput {
                pointer: HirakuPointerId::Pointer(0),
                uv: Vec2::new(0.5, 0.5),
                delta: Vec2::new(0.0, i as f32 + 1.0),
                unit: HirakuScrollUnit::Pixel,
            });
        }

        for frame in 0..MAX_DEFERRED_PRESENTATION_FRAMES {
            app.update();
            assert!(
                app.world().resource::<Messages<PointerInput>>().is_empty(),
                "frame {frame} within bounded deferral window should defer"
            );
        }

        // Next update hits the fail-safe bound: queued pointer and scroll events flush
        // (each capped at MAX_DEFERRED_INPUT_SAMPLES) against the canvas fallback geometry.
        app.update();
        let flushed: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect();
        let press_count = flushed
            .iter()
            .filter(|p| matches!(p.action, PointerAction::Press(PointerButton::Primary)))
            .count();
        let scroll_count = flushed
            .iter()
            .filter(|p| matches!(p.action, PointerAction::Scroll { .. }))
            .count();
        assert_eq!(
            press_count, 1,
            "most recent Press must survive bounded queue cap"
        );
        assert_eq!(
            scroll_count, MAX_DEFERRED_INPUT_SAMPLES,
            "deferred scrolls must be capped at MAX_DEFERRED_INPUT_SAMPLES"
        );
        // Overflowing Move samples coalesce per pointer instead of evicting lifecycle events:
        // the latest hover position survives and far fewer than the raw count replay.
        let expected_last_u = (MAX_DEFERRED_INPUT_SAMPLES as f32 + 32.0)
            / (MAX_DEFERRED_INPUT_SAMPLES as f32 + 64.0);
        let press_index = flushed
            .iter()
            .position(|p| matches!(p.action, PointerAction::Press(PointerButton::Primary)))
            .expect("deferred Press flushed");
        // Scroll replay emits its own location Moves after pointer samples; count only the
        // pointer Moves replayed before the Press.
        let moves: Vec<_> = flushed[..press_index]
            .iter()
            .filter(|p| matches!(p.action, PointerAction::Move { .. }))
            .collect();
        assert!(
            moves.len() <= MAX_DEFERRED_INPUT_SAMPLES,
            "deferred moves must stay bounded, got {}",
            moves.len()
        );
        assert!(
            moves
                .iter()
                .any(|p| (p.location.position.x - expected_last_u * 1280.0).abs() < 1e-2),
            "latest deferred Move position must survive coalescing"
        );
        assert!(
            flushed
                .iter()
                .any(|p| matches!(p.action, PointerAction::Press(PointerButton::Primary))
                    && (p.location.position - Vec2::new(640.0, 360.0)).length() < 1e-3),
            "most recent Press must flush cleanly at (640, 360)"
        );

        // Subsequent idle frames must NOT keep requesting redraws forever, and new input
        // must dispatch immediately on the frame it arrives.
        let mut redraws = MessageCursor::<RequestRedraw>::default();
        let _ = redraws
            .read(app.world().resource::<Messages<RequestRedraw>>())
            .count();
        app.update();
        assert_eq!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count(),
            0,
            "fail-safe must stop requesting endless deferral redraws"
        );

        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::new(0.5, 0.5),
            phase: HirakuPointerPhase::Release,
        });
        app.update();
        let post_failsafe: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect();
        assert!(
            post_failsafe
                .iter()
                .any(|p| matches!(p.action, PointerAction::Release(PointerButton::Primary))),
            "subsequent pointer input after fail-safe must dispatch immediately"
        );
    }

    #[test]
    fn replacing_default_ui_camera_every_frame_cannot_defer_input_past_deadline() {
        use bevy::{
            camera::{ComputedCameraValues, RenderTargetInfo},
            ecs::message::MessageCursor,
            window::RequestRedraw,
        };

        let mut app = App::new();
        let image = Handle::<Image>::default();
        let canvas = HirakuCanvas::new(image.clone(), UVec2::new(1280, 720));
        let rt = RenderTarget::Image(canvas.image_render_target());
        app.init_resource::<bevy::picking::pointer::PointerMap>()
            .insert_resource(canvas)
            .insert_resource(HirakuInputTarget(image))
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<RequestRedraw>()
            .add_systems(First, bridge_virtual_pointers);
        let committed_camera = || Camera {
            computed: ComputedCameraValues {
                target_info: Some(RenderTargetInfo {
                    physical_size: UVec2::new(1280, 720),
                    scale_factor: 1.0,
                }),
                ..default()
            },
            ..default()
        };
        let mut cam = app
            .world_mut()
            .spawn((IsDefaultUiCamera, rt.clone(), committed_camera()))
            .id();
        app.update();
        let mut replace_camera = |app: &mut App| {
            app.world_mut().entity_mut(cam).despawn();
            cam = app
                .world_mut()
                .spawn((IsDefaultUiCamera, rt.clone(), committed_camera()))
                .id();
        };
        let drain = |app: &mut App| -> Vec<PointerInput> {
            app.world_mut()
                .resource_mut::<Messages<PointerInput>>()
                .drain()
                .collect()
        };

        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::new(0.5, 0.5),
            phase: HirakuPointerPhase::Press,
        });
        let mut dispatched_at = None;
        for frame in 0..=MAX_DEFERRED_PRESENTATION_FRAMES as usize {
            replace_camera(&mut app);
            app.update();
            if drain(&mut app)
                .iter()
                .any(|p| matches!(p.action, PointerAction::Press(PointerButton::Primary)))
            {
                dispatched_at = Some(frame);
                break;
            }
        }
        assert_eq!(
            dispatched_at,
            Some(MAX_DEFERRED_PRESENTATION_FRAMES as usize),
            "camera identity churn must not reset the deferral deadline"
        );

        // Camera keeps being replaced every frame: no further deferral redraw requests, and
        // new input dispatches on the frame it arrives.
        let mut redraws = MessageCursor::<RequestRedraw>::default();
        let _ = redraws
            .read(app.world().resource::<Messages<RequestRedraw>>())
            .count();
        for _ in 0..3 {
            replace_camera(&mut app);
            app.update();
        }
        assert_eq!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count(),
            0,
            "repeated camera replacement must stop requesting deferral redraws after the deadline"
        );
        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::new(0.5, 0.5),
            phase: HirakuPointerPhase::Release,
        });
        replace_camera(&mut app);
        app.update();
        assert!(
            drain(&mut app)
                .iter()
                .any(|p| matches!(p.action, PointerAction::Release(PointerButton::Primary))),
            "input after the deadline must dispatch immediately despite continued camera churn"
        );
    }

    #[test]
    fn touch_flick_emits_fling_momentum_and_stationary_pause_discards_stale_velocity() {
        use bevy::picking::{backend::HitData, hover::HoverMap};
        use std::time::Duration;

        let mut app = App::new();
        app.init_resource::<bevy::picking::pointer::PointerMap>()
            .init_resource::<HoverMap>()
            .init_resource::<Time<Real>>()
            .insert_resource(HirakuCanvas::new(Handle::default(), UVec2::new(800, 600)))
            .insert_resource(HirakuInputTarget(Handle::default()))
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<ScrollMotionEvent>()
            .add_systems(Update, bridge_virtual_pointers)
            .add_systems(Last, cleanup_touch_pointers);

        let scrollable = app
            .world_mut()
            .spawn((
                Node {
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(),
            ))
            .id();
        let finger = HirakuPointerId::Touch(10);
        app.world_mut()
            .resource_mut::<HoverMap>()
            .0
            .entry(finger.picking_id())
            .or_default()
            .insert(scrollable, HitData::new(scrollable, 0.0, None, None));

        // 1. Fast upward flick -> positive ScrollPosition.y velocity on release.
        app.world_mut().write_message(HirakuPointerInput {
            pointer: finger,
            uv: Vec2::new(0.5, 0.6),
            phase: HirakuPointerPhase::Press,
        });
        app.update();
        let press_events: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .drain()
            .collect();
        assert_eq!(
            press_events,
            vec![ScrollMotionEvent::Cancel { entity: scrollable }],
            "press on scrollable must emit press-to-catch Cancel"
        );

        for y in [0.55_f32, 0.50, 0.45] {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(16));
            app.world_mut().write_message(HirakuPointerInput {
                pointer: finger,
                uv: Vec2::new(0.5, y),
                phase: HirakuPointerPhase::Move,
            });
            app.update();
        }
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(16));
        app.world_mut().write_message(HirakuPointerInput {
            pointer: finger,
            uv: Vec2::new(0.5, 0.45),
            phase: HirakuPointerPhase::Release,
        });
        app.update();
        let fling_events: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .drain()
            .collect();
        assert_eq!(fling_events.len(), 1);
        let ScrollMotionEvent::Fling { entity, velocity } = fling_events[0] else {
            panic!("expected Fling event, got {:?}", fling_events[0]);
        };
        assert_eq!(entity, scrollable);
        assert_eq!(velocity.x, 0.0, "vertical scrollable must mask out X velocity");
        assert!(
            velocity.y > 1000.0,
            "fast upward flick must emit strong positive Y scroll velocity, got {}",
            velocity.y
        );

        // 2. Drag followed by > 100ms stationary pause before release -> stale velocity discarded!
        let finger2 = HirakuPointerId::Touch(11);
        app.world_mut()
            .resource_mut::<HoverMap>()
            .0
            .entry(finger2.picking_id())
            .or_default()
            .insert(scrollable, HitData::new(scrollable, 0.0, None, None));
        app.world_mut().write_message(HirakuPointerInput {
            pointer: finger2,
            uv: Vec2::new(0.5, 0.6),
            phase: HirakuPointerPhase::Press,
        });
        app.update();
        app.world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .clear();

        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(16));
        app.world_mut().write_message(HirakuPointerInput {
            pointer: finger2,
            uv: Vec2::new(0.5, 0.5),
            phase: HirakuPointerPhase::Move,
        });
        app.update();

        // Pause stationary for 120ms before lifting.
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(120));
        app.world_mut().write_message(HirakuPointerInput {
            pointer: finger2,
            uv: Vec2::new(0.5, 0.5),
            phase: HirakuPointerPhase::Release,
        });
        app.update();
        let stale_events: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .drain()
            .collect();
        assert!(
            stale_events.is_empty(),
            "stationary pause before release must discard stale velocity, got {stale_events:?}"
        );

        // 3. Pressing, holding briefly (< 90ms), then flicking >= 8px in 1 frame must measure
        //    against the drag frame dt (~16ms), not the pre-drag hold duration (~70ms).
        let finger3 = HirakuPointerId::Touch(12);
        app.world_mut()
            .resource_mut::<HoverMap>()
            .0
            .entry(finger3.picking_id())
            .or_default()
            .insert(scrollable, HitData::new(scrollable, 0.0, None, None));
        app.world_mut().write_message(HirakuPointerInput {
            pointer: finger3,
            uv: Vec2::new(0.5, 0.6),
            phase: HirakuPointerPhase::Press,
        });
        app.update();
        app.world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .clear();
        // Hold still for 70ms (under the 90ms stale threshold).
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(70));
        app.update();
        // Single 16ms flick frame moving 30px up (1875 px/s at 16ms, vs ~349 px/s if divided by 86ms).
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(16));
        app.world_mut().write_message(HirakuPointerInput {
            pointer: finger3,
            uv: Vec2::new(0.5, 0.55),
            phase: HirakuPointerPhase::Move,
        });
        app.update();
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(16));
        app.world_mut().write_message(HirakuPointerInput {
            pointer: finger3,
            uv: Vec2::new(0.5, 0.55),
            phase: HirakuPointerPhase::Release,
        });
        app.update();
        let brief_hold_flings: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .drain()
            .collect();
        assert_eq!(brief_hold_flings.len(), 1);
        let ScrollMotionEvent::Fling { velocity, .. } = brief_hold_flings[0] else {
            panic!("expected Fling after brief hold + 1-frame flick");
        };
        assert!(
            velocity.y > 1500.0,
            "first drag frame after brief pre-drag hold must use frame_dt, got velocity.y = {}",
            velocity.y
        );
    }

    #[test]
    fn mouse_drag_scroll_requires_opt_in_and_preserves_clicks_below_threshold() {
        use bevy::picking::{backend::HitData, hover::HoverMap};
        use std::time::Duration;

        let mut app = App::new();
        app.init_resource::<bevy::picking::pointer::PointerMap>()
            .init_resource::<HoverMap>()
            .init_resource::<Time<Real>>()
            .insert_resource(HirakuCanvas::new(Handle::default(), UVec2::new(800, 600)))
            .insert_resource(HirakuInputTarget(Handle::default()))
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<ScrollMotionEvent>()
            .add_systems(Update, bridge_virtual_pointers)
            .add_systems(Last, cleanup_touch_pointers);

        let default_scroll = app
            .world_mut()
            .spawn((
                Node {
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                crate::ui::ScreenUiScrollable {
                    speed: 48.0,
                    axis: crate::ui::Axis::Vertical,
                    drag_scroll: false,
                },
                ScrollPosition::default(),
            ))
            .id();
        let default_child = app.world_mut().spawn(ChildOf(default_scroll)).id();

        let drag_scroll = app
            .world_mut()
            .spawn((
                Node {
                    overflow: Overflow::scroll(),
                    ..default()
                },
                crate::ui::ScreenUiScrollable {
                    speed: 48.0,
                    axis: crate::ui::Axis::Both,
                    drag_scroll: true,
                },
                ScrollPosition::default(),
            ))
            .id();
        let drag_button = app.world_mut().spawn(ChildOf(drag_scroll)).id();

        let mouse = HirakuPointerId::Pointer(0);

        // 1. Default `drag_scroll == false`: mouse drag does NOT scroll or cancel clicks!
        app.world_mut()
            .resource_mut::<HoverMap>()
            .0
            .entry(mouse.picking_id())
            .or_default()
            .insert(default_child, HitData::new(default_scroll, 0.0, None, None));
        for (phase, uv) in [
            (HirakuPointerPhase::Press, Vec2::new(0.5, 0.5)),
            (HirakuPointerPhase::Move, Vec2::new(0.5, 0.35)),
            (HirakuPointerPhase::Release, Vec2::new(0.5, 0.35)),
        ] {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(16));
            app.world_mut().write_message(HirakuPointerInput {
                pointer: mouse,
                uv,
                phase,
            });
            app.update();
        }
        assert!(
            app.world().resource::<Messages<PointerScroll>>().is_empty(),
            "default drag_scroll == false must NOT emit mouse drag PointerScroll"
        );
        let default_inputs: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect();
        assert!(
            !default_inputs
                .iter()
                .any(|e| matches!(e.action, PointerAction::Cancel)),
            "default drag_scroll == false must NOT cancel mouse clicks"
        );
        assert!(
            default_inputs
                .iter()
                .any(|e| matches!(e.action, PointerAction::Release(PointerButton::Primary))),
            "default drag_scroll == false must preserve mouse Release"
        );
        app.world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .clear();

        // 2. `drag_scroll == true` with short click (< 8px): button click fires normally!
        app.world_mut()
            .resource_mut::<HoverMap>()
            .0
            .get_mut(&mouse.picking_id())
            .unwrap()
            .clear();
        app.world_mut()
            .resource_mut::<HoverMap>()
            .0
            .entry(mouse.picking_id())
            .or_default()
            .insert(drag_button, HitData::new(drag_scroll, 0.0, None, None));
        for (phase, uv) in [
            (HirakuPointerPhase::Press, Vec2::new(0.5, 0.5)),
            (HirakuPointerPhase::Move, Vec2::new(0.5, 0.5 + 4.0 / 600.0)),
            (HirakuPointerPhase::Release, Vec2::new(0.5, 0.5 + 4.0 / 600.0)),
        ] {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(16));
            app.world_mut().write_message(HirakuPointerInput {
                pointer: mouse,
                uv,
                phase,
            });
            app.update();
        }
        assert!(
            app.world().resource::<Messages<PointerScroll>>().is_empty(),
            "click below 8px threshold must not start drag scrolling"
        );
        let click_inputs: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect();
        assert!(
            !click_inputs
                .iter()
                .any(|e| matches!(e.action, PointerAction::Cancel)),
            "short click inside dragScroll(true) must NOT emit Cancel"
        );
        assert!(
            click_inputs
                .iter()
                .any(|e| matches!(e.action, PointerAction::Release(PointerButton::Primary))),
            "short click inside dragScroll(true) must deliver Release for onClick"
        );
        app.world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .clear();

        // 3. `drag_scroll == true` with drag >= 8px: cancels click, scrolls 2D 1:1, flings on release, keeps mouse pointer alive!
        app.world_mut().write_message(HirakuPointerInput {
            pointer: mouse,
            uv: Vec2::new(0.5, 0.5),
            phase: HirakuPointerPhase::Press,
        });
        app.update();
        app.world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .clear();
        app.world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .clear();

        let mut scrolls = Vec::new();
        let mut drag_inputs = Vec::new();
        for uv in [Vec2::new(0.45, 0.45), Vec2::new(0.40, 0.40)] {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(16));
            app.world_mut().write_message(HirakuPointerInput {
                pointer: mouse,
                uv,
                phase: HirakuPointerPhase::Move,
            });
            app.update();
            scrolls.extend(
                app.world_mut()
                    .resource_mut::<Messages<PointerScroll>>()
                    .drain(),
            );
            drag_inputs.extend(
                app.world_mut()
                    .resource_mut::<Messages<PointerInput>>()
                    .drain(),
            );
        }
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(16));
        app.world_mut().write_message(HirakuPointerInput {
            pointer: mouse,
            uv: Vec2::new(0.40, 0.40),
            phase: HirakuPointerPhase::Release,
        });
        app.update();
        drag_inputs.extend(
            app.world_mut()
                .resource_mut::<Messages<PointerInput>>()
                .drain(),
        );

        assert_eq!(scrolls.len(), 2);
        assert_eq!(scrolls[0].entity, drag_scroll);
        assert!((scrolls[0].x + 40.0).abs() < 1e-3 && (scrolls[0].y + 30.0).abs() < 1e-3);
        assert!((scrolls[1].x + 40.0).abs() < 1e-3 && (scrolls[1].y + 30.0).abs() < 1e-3);

        assert_eq!(
            drag_inputs
                .iter()
                .filter(|e| matches!(e.action, PointerAction::Cancel))
                .count(),
            1,
            "drag >= 8px must emit exactly one Cancel before dragging"
        );
        assert!(
            !drag_inputs
                .iter()
                .any(|e| matches!(e.action, PointerAction::Release(_))),
            "drag >= 8px must NOT emit Release after Cancel"
        );
        assert!(
            drag_inputs.iter().any(|e| matches!(
                e.action,
                PointerAction::Move { delta } if delta == Vec2::ZERO
            ) && (e.location.position - Vec2::new(320.0, 240.0)).length() < 1e-3),
            "mouse dragScroll release must resync PointerLocation via Move at release coordinates, got {drag_inputs:?}"
        );

        let flings: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ScrollMotionEvent>>()
            .drain()
            .collect();
        assert_eq!(flings.len(), 1);
        assert!(
            matches!(flings[0], ScrollMotionEvent::Fling { entity, velocity } if entity == drag_scroll && velocity.x > 1000.0 && velocity.y > 1000.0),
            "mouse dragScroll release must emit 2D Fling momentum, got {flings:?}"
        );

        // Mouse virtual pointer entity must stay alive (not retired like touch).
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&PointerId>()
                .iter(app.world())
                .count(),
            1,
            "desktop mouse virtual pointer must remain alive after dragScroll release"
        );
    }

    #[test]
    fn slider_inside_drag_scroll_and_touch_scroll_is_not_hijacked() {
        use bevy::picking::{backend::HitData, hover::HoverMap};
        use std::time::Duration;

        let mut app = App::new();
        app.init_resource::<bevy::picking::pointer::PointerMap>()
            .init_resource::<HoverMap>()
            .init_resource::<Time<Real>>()
            .insert_resource(HirakuCanvas::new(Handle::default(), UVec2::new(800, 600)))
            .insert_resource(HirakuInputTarget(Handle::default()))
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<PointerInput>()
            .add_message::<PointerScroll>()
            .add_message::<ScrollMotionEvent>()
            .add_systems(Update, bridge_virtual_pointers)
            .add_systems(Last, cleanup_touch_pointers);

        let scroll = app
            .world_mut()
            .spawn((
                Node {
                    overflow: Overflow::scroll(),
                    ..default()
                },
                crate::ui::ScreenUiScrollable {
                    speed: 48.0,
                    axis: crate::ui::Axis::Both,
                    drag_scroll: true,
                },
                ScrollPosition::default(),
            ))
            .id();
        let slider = app.world_mut().spawn(ChildOf(scroll)).id();
        let slider_control = crate::scene::widgets::InputControl::test_slider(slider, true);
        app.world_mut().entity_mut(slider).insert(slider_control);
        let thumb = app.world_mut().spawn(ChildOf(slider)).id();

        for pointer in [HirakuPointerId::Pointer(0), HirakuPointerId::Touch(20)] {
            app.world_mut()
                .resource_mut::<HoverMap>()
                .0
                .entry(pointer.picking_id())
                .or_default()
                .insert(thumb, HitData::new(scroll, 0.0, None, None));

            let mut pointer_events = Vec::new();
            let mut scroll_events = Vec::new();
            for (phase, uv) in [
                (HirakuPointerPhase::Press, Vec2::new(0.4, 0.5)),
                (HirakuPointerPhase::Move, Vec2::new(0.5, 0.5)),
                (HirakuPointerPhase::Move, Vec2::new(0.6, 0.45)),
                (HirakuPointerPhase::Release, Vec2::new(0.6, 0.45)),
            ] {
                app.world_mut()
                    .resource_mut::<Time<Real>>()
                    .advance_by(Duration::from_millis(16));
                app.world_mut().write_message(HirakuPointerInput {
                    pointer,
                    uv,
                    phase,
                });
                app.update();
                pointer_events.extend(
                    app.world_mut()
                        .resource_mut::<Messages<PointerInput>>()
                        .drain(),
                );
                scroll_events.extend(
                    app.world_mut()
                        .resource_mut::<Messages<PointerScroll>>()
                        .drain(),
                );
            }
            assert!(
                scroll_events.is_empty(),
                "dragging an enabled slider inside scroll must NOT emit PointerScroll for {pointer:?}"
            );
            assert!(
                pointer_events
                    .iter()
                    .any(|e| matches!(e.action, PointerAction::Release(PointerButton::Primary))),
                "dragging an enabled slider must deliver Release (not hijack-cancel) for {pointer:?}"
            );
            // Touch emits a post-Release Cancel to clear hover; verify NO Cancel occurred before Release.
            let release_idx = pointer_events
                .iter()
                .position(|e| matches!(e.action, PointerAction::Release(PointerButton::Primary)))
                .unwrap();
            assert!(
                !pointer_events[..release_idx]
                    .iter()
                    .any(|e| matches!(e.action, PointerAction::Cancel)),
                "drag-scroll must NOT cancel an active slider drag before Release for {pointer:?}"
            );
        }
    }
}

/// Maximum consecutive frames `bridge_virtual_pointers` may defer incoming host
/// pointer/scroll samples while waiting for a default UI camera replacement or
/// UI target-camera propagation to commit.
const MAX_DEFERRED_PRESENTATION_FRAMES: u8 = 8;

/// Hard upper bound on queued pointer/scroll events retained across a transient
/// camera-commit deferral window.
const MAX_DEFERRED_INPUT_SAMPLES: usize = 512;

#[derive(Default)]
pub(crate) struct PointerPresentationState {
    last_presentation: Option<(UVec2, UVec2, u32, Option<(UVec2, u32)>)>,
    last_ui_camera: Option<Entity>,
    awaiting_camera_commit: Option<Entity>,
    /// Consecutive frames host input has been deferred. Deliberately NOT reset when the
    /// default UI camera identity changes, so replacing it every frame cannot defer forever;
    /// only a frame that dispatches without needing a commit (or a full state reset) clears it.
    deferred_frames: u8,
    mismatch_redraw_frames: u8,
    deferred_pointers: Vec<HirakuPointerInput>,
    deferred_scrolls: std::collections::VecDeque<HirakuScrollInput>,
    /// Pointers whose deferred lifecycle samples had to be discarded because the queue
    /// overflowed with nothing left to coalesce. They are cancelled before replay.
    overflow_cancel: DeferredOverflow,
}

#[derive(Default)]
struct DeferredOverflow {
    pointers: Vec<HirakuPointerId>,
    /// Too many distinct pointers to track individually: cancel every active pointer.
    all: bool,
}

impl DeferredOverflow {
    fn mark(&mut self, pointer: HirakuPointerId) {
        if self.all || self.pointers.contains(&pointer) {
            return;
        }
        if self.pointers.len() >= MAX_DEFERRED_INPUT_SAMPLES {
            self.all = true;
            self.pointers.clear();
        } else {
            self.pointers.push(pointer);
        }
    }

    fn affects(&self, pointer: HirakuPointerId) -> bool {
        self.all || self.pointers.contains(&pointer)
    }

    fn is_empty(&self) -> bool {
        !self.all && self.pointers.is_empty()
    }
}

impl PointerPresentationState {
    /// Drops samples whose effect is fully superseded by a later sample of the same pointer:
    /// a `Move` immediately followed (for that pointer) by another `Move`, or a `Reproject`
    /// followed by another `Reproject`. Press/Release/Cancel and their relative order are
    /// never touched, and the latest position of every pointer between lifecycle events is kept.
    fn coalesce_superseded(queue: &mut Vec<HirakuPointerInput>) {
        let mut next_phase: HashMap<HirakuPointerId, HirakuPointerPhase> = HashMap::new();
        let mut keep = vec![true; queue.len()];
        for (index, sample) in queue.iter().enumerate().rev() {
            let superseded = matches!(
                (sample.phase, next_phase.get(&sample.pointer)),
                (HirakuPointerPhase::Move, Some(HirakuPointerPhase::Move))
                    | (HirakuPointerPhase::Reproject, Some(HirakuPointerPhase::Reproject))
            );
            if superseded {
                keep[index] = false;
            } else {
                next_phase.insert(sample.pointer, sample.phase);
            }
        }
        let mut keep = keep.into_iter();
        queue.retain(|_| keep.next().unwrap_or(true));
    }

    /// Bounded insertion: when full, coalesce superseded motion first; if the queue still
    /// consists solely of lifecycle events (faithful replay impossible), discard it and mark
    /// every pointer it referenced for an explicit cancel before the remaining input replays.
    fn queue_pointer(&mut self, sample: HirakuPointerInput) {
        if self.deferred_pointers.len() >= MAX_DEFERRED_INPUT_SAMPLES {
            Self::coalesce_superseded(&mut self.deferred_pointers);
        }
        if self.deferred_pointers.len() >= MAX_DEFERRED_INPUT_SAMPLES {
            for discarded in self.deferred_pointers.drain(..) {
                self.overflow_cancel.mark(discarded.pointer);
            }
        }
        self.deferred_pointers.push(sample);
    }

    fn queue_deferred(
        &mut self,
        pointers: impl IntoIterator<Item = HirakuPointerInput>,
        scrolls: impl IntoIterator<Item = HirakuScrollInput>,
    ) {
        for sample in pointers {
            self.queue_pointer(sample);
        }
        for scroll in scrolls {
            if self.deferred_scrolls.len() >= MAX_DEFERRED_INPUT_SAMPLES {
                self.deferred_scrolls.pop_front();
            }
            self.deferred_scrolls.push_back(scroll);
        }
    }
}

fn inherits_default_ui_camera(
    entity: Entity,
    parents: &Query<&ChildOf>,
    explicit_ui_targets: &Query<(), With<UiTargetCamera>>,
) -> bool {
    !explicit_ui_targets.contains(entity)
        && !parents
            .iter_ancestors(entity)
            .any(|ancestor| explicit_ui_targets.contains(ancestor))
}

fn find_hovered_scrollable(
    hover: Option<&bevy::picking::hover::HoverMap>,
    id: PointerId,
    parents: &Query<&ChildOf>,
    scroll_nodes: &Query<(&Node, Option<&crate::ui::ScreenUiScrollable>), With<ScrollPosition>>,
    input_controls: &Query<&crate::scene::widgets::InputControl>,
    require_drag_scroll: bool,
    allow_over_slider: bool,
) -> Option<(Entity, bevy::picking::backend::HitData)> {
    let hits = hover.and_then(|hover| hover.0.get(&id))?;
    let mut hits = hits.iter().collect::<Vec<_>>();
    hits.sort_by(|a, b| a.1.depth.total_cmp(&b.1.depth));
    for (entity, hit) in hits {
        let mut entity = *entity;
        loop {
            if !allow_over_slider
                && input_controls.get(entity).is_ok_and(|control| {
                    control.spec.enabled
                        && matches!(control.spec.kind, crate::ui::InputKind::Slider { .. })
                })
            {
                return None;
            }
            if scroll_nodes.get(entity).is_ok_and(|(node, scrollable)| {
                (node.overflow.x == OverflowAxis::Scroll
                    || node.overflow.y == OverflowAxis::Scroll)
                    && (!require_drag_scroll || scrollable.is_some_and(|s| s.drag_scroll))
            }) {
                return Some((entity, hit.clone()));
            }
            let Ok(parent) = parents.get(entity) else {
                break;
            };
            entity = parent.parent();
        }
    }
    None
}

pub(crate) fn bridge_virtual_pointers(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    (canvas, target, camera_views, mut pointer_state, real_time): (
        Option<Res<HirakuCanvas>>,
        Option<Res<HirakuInputTarget>>,
        Option<Res<crate::render::camera::CameraState>>,
        Option<ResMut<CanvasPointerState>>,
        Option<Res<Time<Real>>>,
    ),
    mut input: MessageReader<HirakuPointerInput>,
    mut scrolls: MessageReader<HirakuScrollInput>,
    mut output: MessageWriter<PointerInput>,
    mut pointers: Local<HashMap<HirakuPointerId, VirtualPointerState>>,
    mut presentation: Local<PointerPresentationState>,
    (retired, mut pointer_locations, ui_cameras, ui_nodes, explicit_ui_targets): (
        Query<(Entity, &PointerId), With<RetiredTouchPointer>>,
        Query<&mut bevy::picking::pointer::PointerLocation, Without<RetiredTouchPointer>>,
        Query<(Entity, &Camera, &RenderTarget), With<IsDefaultUiCamera>>,
        Query<(Entity, &bevy::ui::ComputedUiTargetCamera), (With<Node>, Without<UiTargetCamera>)>,
        Query<(), With<UiTargetCamera>>,
    ),
    hover: Option<Res<bevy::picking::hover::HoverMap>>,
    parents: Query<&ChildOf>,
    (scroll_nodes, input_controls): (
        Query<(&Node, Option<&crate::ui::ScreenUiScrollable>), With<ScrollPosition>>,
        Query<&crate::scene::widgets::InputControl>,
    ),
    mut gestures: Local<HashMap<HirakuPointerId, TouchScrollGesture>>,
    (mut drag_scrolls, mut scroll_motion): (
        MessageWriter<PointerScroll>,
        Option<ResMut<Messages<ScrollMotionEvent>>>,
    ),
    touch: (Option<Res<touch_hold::TouchHold>>, multi_touch::MultiTouch),
) {
    let (holds, mut multi_touch) = touch;
    let now_secs = real_time.as_deref().map(|t| t.elapsed_secs_f64());
    let frame_dt = real_time.as_deref().map_or(0.0, |t| t.delta_secs());
    let (Some(canvas), Some(target)) = (canvas, target) else {
        multi_touch.reset(|finger| {
            let pointer = HirakuPointerId::Touch(finger);
            retire_touch_pointer(pointer, &mut pointers, &mut commands);
            gestures.remove(&pointer);
        });
        for (_, state) in pointers.drain() {
            commands.entity(state.entity).try_insert(RetiredTouchPointer(false));
        }
        *presentation = PointerPresentationState::default();
        if let Some(state) = pointer_state.as_deref_mut() {
            state.clear();
        }
        gestures.clear();
        input.clear();
        scrolls.clear();
        return;
    };
    let ui_camera_count = ui_cameras.iter().count();
    if ui_camera_count > 1 || (ui_camera_count == 0 && presentation.last_ui_camera.is_some()) {
        // Transient gap or duplicate `IsDefaultUiCamera` while replacing the default UI camera:
        // queue host input until the replacement camera and UI layout commit, bounded by
        // `MAX_DEFERRED_PRESENTATION_FRAMES` so an unresolved camera state cannot wedge input.
        if presentation.deferred_frames < MAX_DEFERRED_PRESENTATION_FRAMES {
            presentation.deferred_frames += 1;
            redraw.request();
            presentation.queue_deferred(input.read().copied(), scrolls.read().copied());
            return;
        }
        if ui_camera_count == 0 {
            presentation.last_ui_camera = None;
        }
        presentation.awaiting_camera_commit = None;
    }
    let committed_camera = if ui_camera_count == 1 {
        ui_cameras.single().ok()
    } else {
        ui_cameras.iter().next()
    };
    let committed_camera_geometry = committed_camera.and_then(|(_, cam, _)| {
        let phys = cam.physical_viewport_size()?;
        let scale = cam.target_scaling_factor()?;
        (phys.x > 0 && phys.y > 0 && scale.is_finite() && scale > 0.0)
            .then_some((phys, scale))
    });
    // `display::update_aspect` mutates `HirakuCanvas` and can replace the `IsDefaultUiCamera`
    // entity in `First`, whereas Bevy's `camera_system`, `propagate_ui_target_cameras`, and
    // `ui_layout_system` commit `Camera::computed`, `ComputedUiTargetCamera`, and `ComputedNode`
    // in `PostUpdate`.
    // - Across an `IsDefaultUiCamera` replacement (or when a newly spawned camera lacks committed
    //   `target_info`, or default-targeted UI nodes still reference a previous camera), defer
    //   incoming host pointer/scroll events so they replay cleanly once UI layout commits.
    // - Subtrees rooted at an explicit `UiTargetCamera` (e.g. in-process editor UI) never
    //   target `IsDefaultUiCamera` and are excluded by walking `ChildOf` ancestors.
    // - For same-camera resizes/scale updates, keep picking aligned with committed camera
    //   geometry on this frame and wake the next frame so stationary pointers reproject.
    let committed_matches_canvas = committed_camera_geometry.is_none_or(|(phys, scale)| {
        phys == canvas.render_size() && (scale - canvas.render_scale()).abs() <= 1e-6
    });
    if ui_camera_count == 1
        && let Some((cam_entity, _, _)) = committed_camera
    {
        let camera_replaced = presentation
            .last_ui_camera
            .is_some_and(|prev| prev != cam_entity);
        presentation.last_ui_camera = Some(cam_entity);
        let ui_nodes_stale = ui_nodes.iter().any(|(entity, target_cam)| {
            target_cam.get().is_some_and(|e| e != cam_entity)
                && inherits_default_ui_camera(entity, &parents, &explicit_ui_targets)
        });
        let needs_commit = camera_replaced || committed_camera_geometry.is_none() || ui_nodes_stale;
        if needs_commit && presentation.deferred_frames < MAX_DEFERRED_PRESENTATION_FRAMES {
            presentation.awaiting_camera_commit = Some(cam_entity);
        }
        if presentation.awaiting_camera_commit.is_some() {
            let ready = !camera_replaced
                && committed_camera_geometry.is_some()
                && committed_matches_canvas
                && !ui_nodes_stale;
            if ready {
                presentation.awaiting_camera_commit = None;
                presentation.deferred_frames = 0;
            } else if presentation.deferred_frames < MAX_DEFERRED_PRESENTATION_FRAMES {
                presentation.deferred_frames += 1;
                redraw.request();
                presentation.queue_deferred(input.read().copied(), scrolls.read().copied());
                return;
            } else {
                presentation.awaiting_camera_commit = None;
            }
        } else if !needs_commit {
            presentation.deferred_frames = 0;
        }
    } else if ui_camera_count == 0 {
        presentation.deferred_frames = 0;
    }
    if !committed_matches_canvas {
        if presentation.mismatch_redraw_frames < MAX_DEFERRED_PRESENTATION_FRAMES {
            presentation.mismatch_redraw_frames += 1;
            redraw.request();
        }
    } else {
        presentation.mismatch_redraw_frames = 0;
    }
    let active_picking_logical_size = committed_camera_geometry
        .map(|(phys, scale)| phys.as_vec2() / scale)
        .unwrap_or_else(|| canvas.picking_logical_size());
    let Some(target) = committed_camera
        .and_then(|(_, _, rt)| rt.normalize(None))
        .or_else(|| {
            RenderTarget::Image(bevy::camera::ImageRenderTarget {
                handle: target.0.clone(),
                scale_factor: canvas.render_scale(),
            })
            .normalize(None)
        })
    else {
        presentation.deferred_pointers.clear();
        presentation.deferred_scrolls.clear();
        return;
    };
    let presentation_key = (
        canvas.logical_size(),
        canvas.render_size(),
        canvas.render_scale().to_bits(),
        committed_camera_geometry.map(|(phys, scale)| (phys, scale.to_bits())),
    );
    let presentation_changed = presentation
        .last_presentation
        .is_some_and(|prev| prev != presentation_key);
    presentation.last_presentation = Some(presentation_key);

    // Keep stationary virtual pointers synchronized when render_scale, aspect,
    // committed camera/layout geometry, or UI/canvas camera views change: reproject
    // from retained presentation UV and rebase cached positions so the next input
    // sample produces no artificial delta.
    for (pointer_id, state) in pointers.iter_mut() {
        let reprojected = ui_picking_position_for_size(
            state.uv,
            canvas.logical_size().as_vec2(),
            active_picking_logical_size,
            camera_views.as_deref(),
        );
        let position_changed = (reprojected - state.position).length_squared() > 1e-6;
        let mut target_changed = false;
        if let Ok(mut loc) = pointer_locations.get_mut(state.entity) {
            if let Some(current) = loc.location.as_mut() {
                if current.target != target {
                    current.target = target.clone();
                    target_changed = true;
                }
                if position_changed || target_changed {
                    current.position = reprojected;
                }
            }
        }
        if position_changed || target_changed || presentation_changed {
            state.position = reprojected;
            let cancel_gesture = gestures
                .get(pointer_id)
                .is_some_and(|gesture| {
                    presentation_changed
                        && (gesture.dragging
                            || gesture.stroke.as_ref().is_some_and(|s| s.captured))
                });
            if cancel_gesture {
                output.write(PointerInput::new(
                    pointer_id.picking_id(),
                    Location {
                        target: target.clone(),
                        position: reprojected,
                    },
                    PointerAction::Cancel,
                ));
                gestures.remove(pointer_id);
            } else if let Some(gesture) = gestures.get_mut(pointer_id) {
                gesture.origin = reprojected;
                gesture.last = reprojected;
                gesture.velocity.reset(now_secs);
            }
        }
    }
    multi_touch.synchronize(|finger| {
        let pointer = HirakuPointerId::Touch(finger);
        cancel_touch_pick(pointer, &pointers, &target, &mut output);
        retire_touch_pointer(pointer, &mut pointers, &mut commands);
        gestures.remove(&pointer);
    });
    // Deferred-queue overflow discarded lifecycle samples: explicitly cancel every affected
    // pointer that is still active so no contact stays stranded in multi-touch recognition,
    // picking press/capture, or a touch scroll gesture. Remaining samples replay afterwards.
    let overflow = std::mem::take(&mut presentation.overflow_cancel);
    if !overflow.is_empty() {
        let mut affected: Vec<HirakuPointerId> = multi_touch
            .active_ids()
            .iter()
            .map(|&finger| HirakuPointerId::Touch(finger))
            .chain(pointers.keys().copied())
            .filter(|&pointer| overflow.affects(pointer))
            .collect();
        affected.sort_by_key(|pointer| match *pointer {
            HirakuPointerId::Pointer(id) => (0, id),
            HirakuPointerId::Touch(id) => (1, id),
        });
        affected.dedup();
        for pointer in affected {
            if let HirakuPointerId::Touch(finger) = pointer {
                if multi_touch.active_ids().contains(&finger) {
                    let uv = pointers.get(&pointer).map_or(Vec2::ZERO, |state| state.uv);
                    let _ = multi_touch.sample(
                        &HirakuPointerInput {
                            pointer,
                            uv,
                            phase: HirakuPointerPhase::Cancel,
                        },
                        &mut commands,
                    );
                }
                cancel_touch_pick(pointer, &pointers, &target, &mut output);
                retire_touch_pointer(pointer, &mut pointers, &mut commands);
            } else {
                cancel_touch_pick(pointer, &pointers, &target, &mut output);
            }
            if let Some(state) = pointer_state.as_deref_mut() {
                state.remove_pointer(pointer);
            }
            gestures.remove(&pointer);
        }
    }
    let pointer_samples: Vec<HirakuPointerInput> = presentation
        .deferred_pointers
        .drain(..)
        .chain(input.read().copied())
        .collect();
    let scroll_samples: Vec<HirakuScrollInput> = presentation
        .deferred_scrolls
        .drain(..)
        .chain(scrolls.read().copied())
        .collect();
    for sample in pointer_samples {
        if !sample.uv.is_finite() {
            continue;
        }
        if let Some(state) = pointer_state.as_deref_mut() {
            state.apply_sample(sample);
        }
        redraw.request();
        let decision = multi_touch.sample(&sample, &mut commands);
        if sample.phase == HirakuPointerPhase::Press && multi_touch.active_ids().len() > 1 {
            for gesture in gestures.values_mut() {
                if let Some(stroke) = gesture.stroke.as_mut() {
                    stroke.cancel();
                }
            }
        }
        if decision.capture_started {
            for &finger in multi_touch.active_ids() {
                let pointer = HirakuPointerId::Touch(finger);
                cancel_touch_pick(pointer, &pointers, &target, &mut output);
                gestures.remove(&pointer);
            }
        }
        if decision.consume {
            if matches!(sample.phase, HirakuPointerPhase::Release | HirakuPointerPhase::Cancel) {
                retire_touch_pointer(sample.pointer, &mut pointers, &mut commands);
            }
            continue;
        }
        let in_bounds =
            sample.uv.cmpge(Vec2::ZERO).all() && sample.uv.cmple(Vec2::ONE).all();
        if matches!(sample.pointer, HirakuPointerId::Touch(_)) {
            if sample.phase != HirakuPointerPhase::Press && !pointers.contains_key(&sample.pointer) {
                continue;
            }
            // Keep tracking the physical sequence, but leaving the canvas cancels
            // picking rather than dragging or clicking a clamped edge widget.
            if !in_bounds {
                cancel_touch_pick(sample.pointer, &pointers, &target, &mut output);
                retire_touch_pointer(sample.pointer, &mut pointers, &mut commands);
                gestures.remove(&sample.pointer);
                continue;
            }
        } else if sample.phase == HirakuPointerPhase::Cancel && !in_bounds {
            // Host signalled that a non-touch pointer left the canvas (e.g. `PointerOut`
            // with out-of-bounds UV). Cancel at its last known position without moving to (0, 0).
            cancel_touch_pick(sample.pointer, &pointers, &target, &mut output);
            gestures.remove(&sample.pointer);
            continue;
        }
        let uv = sample.uv.clamp(Vec2::ZERO, Vec2::ONE);
        let position = ui_picking_position_for_size(
            uv,
            canvas.logical_size().as_vec2(),
            active_picking_logical_size,
            camera_views.as_deref(),
        );
        let location = Location {
            target: target.clone(),
            position,
        };
        let id = sample.pointer.picking_id();
        if sample.phase == HirakuPointerPhase::Reproject {
            // Presentation geometry shifted underneath a stationary contact: update stored
            // UV/location and rebase gesture anchors without accumulating swipe or scroll motion.
            let Some(pointer_state) = pointers.get_mut(&sample.pointer) else {
                continue;
            };
            pointer_state.uv = uv;
            pointer_state.position = position;
            if let Ok(mut loc) = pointer_locations.get_mut(pointer_state.entity)
                && let Some(current) = loc.location.as_mut()
            {
                current.target = target.clone();
                current.position = position;
            }
            if let Some(gesture) = gestures.get_mut(&sample.pointer) {
                if gesture.dragging || gesture.stroke.as_ref().is_some_and(|s| s.captured) {
                    output.write(PointerInput::new(id, location, PointerAction::Cancel));
                    gestures.remove(&sample.pointer);
                } else {
                    gesture.origin = position;
                    gesture.last = position;
                    gesture.velocity.reset(now_secs);
                }
            }
            continue;
        }
        if holds
            .as_ref()
            .is_some_and(|holds| holds.consumed(sample.pointer))
        {
            output.write(PointerInput::new(id, location, PointerAction::Cancel));
            if matches!(
                sample.phase,
                HirakuPointerPhase::Release | HirakuPointerPhase::Cancel
            ) {
                gestures.remove(&sample.pointer);
                retire_touch_pointer(sample.pointer, &mut pointers, &mut commands);
            }
            continue;
        }
        let is_touch = matches!(sample.pointer, HirakuPointerId::Touch(_));
        if sample.phase == HirakuPointerPhase::Press {
            // Press-to-catch: any new touch or mouse press over a scrollable immediately
            // cancels active momentum / smooth scroll motion.
            if let Some((scroll_entity, _)) = find_hovered_scrollable(
                hover.as_deref(),
                id,
                &parents,
                &scroll_nodes,
                &input_controls,
                false,
                true,
            ) && let Some(events) = scroll_motion.as_deref_mut()
            {
                events.write(ScrollMotionEvent::Cancel {
                    entity: scroll_entity,
                });
            }
            let has_hover_hits = hover
                .as_deref()
                .and_then(|h| h.0.get(&id))
                .is_some_and(|hits| !hits.is_empty());
            let initial_target = if has_hover_hits {
                find_hovered_scrollable(
                    hover.as_deref(),
                    id,
                    &parents,
                    &scroll_nodes,
                    &input_controls,
                    !is_touch,
                    false,
                )
            } else {
                None
            };
            // Touch always tracks a gesture (for both scroll and multi-touch swipe strokes).
            // Desktop mouse tracks a gesture only when hovering a `.dragScroll(true)` container
            // (or when hover hasn't populated yet, resolved lazily on first move).
            if is_touch || initial_target.is_some() || !has_hover_hits {
                let mut velocity = DragVelocityTracker::default();
                velocity.reset(now_secs);
                gestures.insert(
                    sample.pointer,
                    TouchScrollGesture {
                        origin: position,
                        last: position,
                        target: initial_target,
                        target_resolved: has_hover_hits,
                        dragging: false,
                        stroke: is_touch.then(|| multi_touch.begin_stroke()),
                        velocity,
                    },
                );
            } else {
                gestures.remove(&sample.pointer);
            }
        } else if let Some(gesture) = gestures.get_mut(&sample.pointer) {
            let stroke_captured = gesture.stroke.as_ref().is_some_and(|s| s.captured);
            if !gesture.target_resolved && !gesture.dragging && !stroke_captured {
                if let Some(hits) = hover.as_deref().and_then(|h| h.0.get(&id))
                    && !hits.is_empty()
                {
                    gesture.target = find_hovered_scrollable(
                        hover.as_deref(),
                        id,
                        &parents,
                        &scroll_nodes,
                        &input_controls,
                        !is_touch,
                        false,
                    );
                    gesture.target_resolved = true;
                }
            }
            if is_touch && gesture.target.is_none()
                && let Some(stroke) = gesture.stroke.as_mut()
            {
                let was_captured = stroke.captured;
                stroke.update(position - gesture.last, canvas.logical_size().y);
                if !was_captured && stroke.captured {
                    output.write(PointerInput::new(
                        id,
                        location.clone(),
                        PointerAction::Cancel,
                    ));
                }
                if stroke.captured {
                    gesture.last = position;
                    if matches!(
                        sample.phase,
                        HirakuPointerPhase::Release | HirakuPointerPhase::Cancel
                    ) {
                        if sample.phase == HirakuPointerPhase::Release {
                            multi_touch.end_stroke(stroke, &mut commands);
                        }
                        gestures.remove(&sample.pointer);
                        retire_touch_pointer(sample.pointer, &mut pointers, &mut commands);
                    }
                    continue;
                }
            }
            if sample.phase == HirakuPointerPhase::Move {
                if let Some((entity, hit)) = &gesture.target {
                    let offset = position - gesture.origin;
                    let distance = scroll_nodes.get(*entity).map_or(0.0, |(node, _)| {
                        Vec2::new(
                            if node.overflow.x == OverflowAxis::Scroll {
                                offset.x
                            } else {
                                0.0
                            },
                            if node.overflow.y == OverflowAxis::Scroll {
                                offset.y
                            } else {
                                0.0
                            },
                        )
                        .length()
                    });
                    if !gesture.dragging && distance >= DRAG_SCROLL_THRESHOLD_PX {
                        gesture.dragging = true;
                        // Reset velocity history on drag start so a brief pre-drag hold
                        // does not stretch the first drag frame's dt.
                        gesture.velocity.reset(None);
                        // Cancel the pending press before it can become a click.
                        output.write(PointerInput::new(
                            id,
                            location.clone(),
                            PointerAction::Cancel,
                        ));
                    }
                    if gesture.dragging {
                        let delta = position - gesture.last;
                        if let Some(now) = now_secs {
                            gesture.velocity.record_move(delta, now, frame_dt);
                        }
                        drag_scrolls.write(PointerScroll {
                            entity: *entity,
                            pointer: Pointer::new(id, location.clone()),
                            unit: bevy::input::mouse::MouseScrollUnit::Pixel,
                            x: delta.x,
                            y: delta.y,
                            hit: hit.clone(),
                            phase: bevy::input::touch::TouchPhase::Moved,
                        });
                        gesture.last = position;
                        if !is_touch
                            && let Some(ps) = pointers.get_mut(&sample.pointer)
                        {
                            ps.uv = uv;
                            ps.position = position;
                        }
                        continue;
                    }
                }
                gesture.last = position;
            }
            if matches!(
                sample.phase,
                HirakuPointerPhase::Release | HirakuPointerPhase::Cancel
            ) {
                let mut gesture = gestures.remove(&sample.pointer).expect("gesture exists");
                if gesture.dragging {
                    if sample.phase == HirakuPointerPhase::Release
                        && let (Some((entity, _)), Some(now), Some(events)) = (
                            gesture.target.as_ref(),
                            now_secs,
                            scroll_motion.as_deref_mut(),
                        )
                    {
                        let pointer_vel = gesture.velocity.finish_release(now);
                        if let Ok((node, _)) = scroll_nodes.get(*entity) {
                            // Dragging pointer up (negative delta.y) increases ScrollPosition.y.
                            let scroll_vel = Vec2::new(
                                if node.overflow.x == OverflowAxis::Scroll {
                                    -pointer_vel.x
                                } else {
                                    0.0
                                },
                                if node.overflow.y == OverflowAxis::Scroll {
                                    -pointer_vel.y
                                } else {
                                    0.0
                                },
                            );
                            if scroll_vel.is_finite()
                                && scroll_vel.length() >= SCROLL_FLING_MIN_SPEED
                            {
                                events.write(ScrollMotionEvent::Fling {
                                    entity: *entity,
                                    velocity: scroll_vel,
                                });
                            }
                        }
                    }
                    if is_touch {
                        retire_touch_pointer(sample.pointer, &mut pointers, &mut commands);
                    } else {
                        if let Some(ps) = pointers.get_mut(&sample.pointer) {
                            ps.uv = uv;
                            ps.position = position;
                        }
                        // Resync Bevy picking's PointerLocation & HoverMap to the release
                        // coordinates so an immediate click without moving hits the new target.
                        output.write(PointerInput::new(
                            id,
                            location.clone(),
                            PointerAction::Move { delta: Vec2::ZERO },
                        ));
                    }
                    continue;
                }
            }
        }
        let is_new = !pointers.contains_key(&sample.pointer);
        let last = pointers
            .entry(sample.pointer)
            .or_insert_with(|| {
                let entity = retired
                    .iter()
                    .find(|(_, pointer)| **pointer == id)
                    .map(|(entity, _)| entity);
                let entity = if let Some(entity) = entity {
                    commands.entity(entity).try_remove::<RetiredTouchPointer>();
                    entity
                } else {
                    commands.spawn(id).id()
                };
                VirtualPointerState {
                    uv,
                    position,
                    entity,
                }
            })
            .position;
        if sample.phase != HirakuPointerPhase::Move && (is_new || last != position) {
            output.write(PointerInput::new(
                id,
                location.clone(),
                PointerAction::Move {
                    delta: position - last,
                },
            ));
        }
        let pointer_state = pointers
            .get_mut(&sample.pointer)
            .expect("virtual pointer was inserted");
        pointer_state.uv = uv;
        pointer_state.position = position;
        let action = match sample.phase {
            HirakuPointerPhase::Move => PointerAction::Move {
                delta: position - last,
            },
            HirakuPointerPhase::Press => PointerAction::Press(PointerButton::Primary),
            HirakuPointerPhase::Release => PointerAction::Release(PointerButton::Primary),
            HirakuPointerPhase::Cancel => PointerAction::Cancel,
            HirakuPointerPhase::Reproject => unreachable!("Reproject handled before PointerAction"),
        };
        output.write(PointerInput::new(id, location.clone(), action));
        if matches!(sample.pointer, HirakuPointerId::Touch(_))
            && matches!(
                sample.phase,
                HirakuPointerPhase::Release | HirakuPointerPhase::Cancel
            )
        {
            if sample.phase == HirakuPointerPhase::Release {
                output.write(PointerInput::new(id, location, PointerAction::Cancel));
            }
            retire_touch_pointer(sample.pointer, &mut pointers, &mut commands);
        }
    }
    for scroll in scroll_samples {
        if !scroll.uv.is_finite() || !scroll.delta.is_finite() {
            continue;
        }
        if let Some(state) = pointer_state.as_deref_mut() {
            state.apply_scroll(scroll);
        }
        redraw.request();
        let uv = scroll.uv.clamp(Vec2::ZERO, Vec2::ONE);
        let position = ui_picking_position_for_size(
            uv,
            canvas.logical_size().as_vec2(),
            active_picking_logical_size,
            camera_views.as_deref(),
        );
        let location = Location {
            target: target.clone(),
            position,
        };
        let id = scroll.pointer.picking_id();
        let state = pointers.entry(scroll.pointer).or_insert_with(|| {
            VirtualPointerState {
                uv,
                position,
                entity: commands.spawn(id).id(),
            }
        });
        let previous = state.position;
        state.uv = uv;
        state.position = position;
        // A scroll can be the first sample, or follow layout movement with no
        // physical pointer motion. Set its location before picking the target.
        output.write(PointerInput::new(
            id,
            location.clone(),
            PointerAction::Move {
                delta: position - previous,
            },
        ));
        output.write(PointerInput::new(
            id,
            location,
            PointerAction::Scroll {
                unit: match scroll.unit {
                    HirakuScrollUnit::Line => bevy::input::mouse::MouseScrollUnit::Line,
                    HirakuScrollUnit::Pixel => bevy::input::mouse::MouseScrollUnit::Pixel,
                },
                x: scroll.delta.x,
                y: scroll.delta.y,
                phase: bevy::input::touch::TouchPhase::Moved,
            },
        ));
    }
}
