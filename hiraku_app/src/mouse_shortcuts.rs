//! Optional authored shortcuts on the presentation canvas. A secondary drag
//! resolves against the same receiver at press and release, never a new modal.
use super::{CanvasPresentation, canvas_uv};
use bevy::{ecs::system::SystemParam, picking::{backend::HitData, pointer::PointerId}, prelude::*};
use hiraku_engine::{HirakuCanvas, input::{HirakuAction, HirakuActionInput, shortcut::{Modifiers, ShortcutKey, ShortcutRouter}, stroke::{CardinalStroke, Direction}}};

const RIGHT: [ShortcutKey; 5] = [ShortcutKey::MouseRight, ShortcutKey::MouseDragUp, ShortcutKey::MouseDragDown, ShortcutKey::MouseDragLeft, ShortcutKey::MouseDragRight];

#[derive(Default, Component)]
pub(super) struct Captures { right: Option<Press>, middle: Option<Press> }

struct Press {
    owners: [Option<Entity>; 5],
    last: Vec2,
    path: CardinalStroke,
    modifiers: Modifiers,
}

impl Press {
    fn moved(&mut self, position: Vec2, canvas_height: u32) {
        self.path.update(position - self.last, CardinalStroke::threshold(canvas_height));
        self.last = position;
    }
}

#[derive(SystemParam)]
pub(super) struct Mouse<'w, 's> {
    canvas: Option<Res<'w, HirakuCanvas>>,
    surfaces: Query<'w, 's, (&'static GlobalTransform, &'static mut Captures), With<CanvasPresentation>>,
    modifiers: Res<'w, ButtonInput<KeyCode>>,
    router: ShortcutRouter<'w, 's>,
}

fn position(hit: &HitData, transform: &GlobalTransform, canvas: &HirakuCanvas) -> Option<Vec2> {
    let size = canvas.logical_size().as_vec2();
    canvas_uv(hit, transform, size).map(|uv| uv * size)
}

pub(super) fn press(event: On<PointerPress>, mut mouse: Mouse) {
    if event.pointer.id != PointerId::Mouse { return; }
    let Some(canvas) = &mouse.canvas else { return };
    let Ok((transform, mut captures)) = mouse.surfaces.get_mut(event.event_target()) else { return };
    let Some(last) = position(&event.hit, transform, canvas) else { return };
    let modifiers = Modifiers::from_keys(&mouse.modifiers);
    let owners = match event.button {
        PointerButton::Secondary => RIGHT.map(|key| mouse.router.target(key, modifiers)),
        PointerButton::Middle => [mouse.router.target(ShortcutKey::MouseMiddle, modifiers), None, None, None, None],
        _ => return,
    };
    let press = Some(Press { owners, last, modifiers, path: Default::default() });
    if event.button == PointerButton::Secondary { captures.right = press; } else { captures.middle = press; }
}

pub(super) fn motion(event: On<PointerMove>, mut mouse: Mouse) {
    if event.pointer.id != PointerId::Mouse { return; }
    let Some(canvas) = &mouse.canvas else { return };
    let Ok((transform, mut captures)) = mouse.surfaces.get_mut(event.event_target()) else { return };
    if captures.right.is_none() && captures.middle.is_none() { return; }
    let Some(position) = position(&event.hit, transform, canvas) else { return };
    if let Some(press) = &mut captures.right { press.moved(position, canvas.logical_size().y); }
    if let Some(press) = &mut captures.middle { press.moved(position, canvas.logical_size().y); }
}

pub(super) fn release(event: On<PointerRelease>, mut mouse: Mouse, mut commands: Commands) {
    if event.pointer.id != PointerId::Mouse { return; }
    let Some(canvas) = &mouse.canvas else { return };
    let Ok((transform, mut captures)) = mouse.surfaces.get_mut(event.event_target()) else { return };
    let press = match event.button {
        PointerButton::Secondary => captures.right.take(),
        PointerButton::Middle => captures.middle.take(),
        _ => None,
    };
    let Some(mut press) = press else { return };
    let Some(position) = position(&event.hit, transform, canvas) else { return };
    press.moved(position, canvas.logical_size().y);
    let (index, key) = if !press.path.moved() {
        (0, if event.button == PointerButton::Middle { ShortcutKey::MouseMiddle } else { ShortcutKey::MouseRight })
    } else if event.button == PointerButton::Secondary && let Some(direction) = press.path.direction() {
        let index = match direction { Direction::Up => 1, Direction::Down => 2, Direction::Left => 3, Direction::Right => 4 };
        (index, RIGHT[index])
    } else { return };
    if let Some(owner) = press.owners[index] {
        if mouse.router.target(key, press.modifiers) == Some(owner) {
            mouse.router.dispatch(key, press.modifiers, &mut commands);
        }
    } else if key == ShortcutKey::MouseRight && mouse.router.target(key, press.modifiers).is_none() {
        // Hidden story controls intentionally have no callback targets. A second
        // right-click restores them without behaving as an advance or modal Back.
        commands.write_message(HirakuActionInput(HirakuAction::RestoreInterface));
    }
}

pub(super) fn leave(event: On<PointerOut>, mut surfaces: Query<&mut Captures>) {
    if event.pointer.id == PointerId::Mouse && let Ok(mut state) = surfaces.get_mut(event.event_target()) {
        *state = Captures::default();
    }
}

pub(super) fn cancel(event: On<PointerCancel>, mut surfaces: Query<&mut Captures>) {
    if event.pointer.id == PointerId::Mouse && let Ok(mut state) = surfaces.get_mut(event.event_target()) {
        *state = Captures::default();
    }
}

#[derive(SystemParam)]
pub(super) struct WheelShortcuts<'w, 's> {
    keys: Option<Res<'w, ButtonInput<KeyCode>>>,
    pixels_per_line: Option<Res<'w, bevy::input::mouse::MouseScrollPixelsPerLine>>,
    /// Fractions from a high-resolution scroll device belong to this receiver only.
    remainder: Local<'s, Option<(Entity, f32)>>,
    router: ShortcutRouter<'w, 's>,
}

impl WheelShortcuts<'_, '_> {
    pub(super) fn handle(&mut self, event: &PointerScroll, commands: &mut Commands) -> bool {
        if !event.y.is_finite() || event.y == 0. || event.y.abs() < event.x.abs() { return false; }
        let key = if event.y > 0. { ShortcutKey::WheelUp } else { ShortcutKey::WheelDown };
        let mods = self.keys.as_deref().map(Modifiers::from_keys).unwrap_or_default();
        let Some(owner) = self.router.target(key, mods) else {
            *self.remainder = None;
            return false;
        };
        let lines = if event.unit == bevy::input::mouse::MouseScrollUnit::Pixel {
            event.y / self.pixels_per_line.as_deref().copied().unwrap_or_default()
        } else { event.y };
        let previous = self.remainder.filter(|(root, delta)| *root == owner && delta.signum() == lines.signum());
        let total = previous.map_or(lines, |(_, value)| value + lines);
        if total.abs() >= 1. { self.router.dispatch(key, mods, commands); }
        *self.remainder = Some((owner, total.fract()));
        true
    }
}
