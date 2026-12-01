//! SDL-mapped face positions (via gilrs), not platform-specific HID button numbers.
use bevy::{ecs::{message::MessageCursor, system::SystemParam}, input::{ButtonState, gamepad::GamepadButtonStateChangedEvent}, platform::time::Instant, prelude::*};
use hiraku_engine::{RuntimeRedrawDeadline, input::{FocusCommand, HirakuAction, HirakuActionInput, HirakuGamepadNavigation, HirakuTextInput, shortcut::{Modifiers, ShortcutKey, ShortcutRouter}}};
use std::time::Duration;

/// One logical confirm may be held by multiple devices. Only its first down
/// and last up go to focus; unplugging or losing window focus releases it.
#[derive(Default)]
pub(super) struct ConfirmOwners { keyboard: bool, pads: Vec<(Entity, GamepadButton)> }
impl ConfirmOwners {
    fn held(&self) -> bool { self.keyboard || !self.pads.is_empty() }
    fn edge(&self, before: bool, out: &mut MessageWriter<HirakuActionInput>) {
        if before != self.held() {
            out.write(HirakuActionInput(HirakuAction::Focus(if before { FocusCommand::Release } else { FocusCommand::Confirm })));
        }
    }
    pub(super) fn keyboard(&mut self, down: bool, out: &mut MessageWriter<HirakuActionInput>) {
        let before = self.held(); self.keyboard = down; self.edge(before, out);
    }
    fn pad(&mut self, source: (Entity, GamepadButton), down: bool, out: &mut MessageWriter<HirakuActionInput>) {
        let before = self.held();
        if down { if !self.pads.contains(&source) { self.pads.push(source); } }
        else { self.pads.retain(|&held| held != source); }
        self.edge(before, out);
    }
}

fn face_buttons(nintendo_confirm_east: bool, vendor: Option<u16>, name: &str) -> (GamepadButton, GamepadButton) {
    // Web gamepads can have no VID even when their standardized name identifies the layout.
    let nintendo = nintendo_confirm_east && (vendor == Some(0x057e) || name.contains("Switch Pro")
        || name.contains("Joy-Con") || name.contains("Vendor: 057e"));
    if nintendo { (GamepadButton::East, GamepadButton::South) }
    else { (GamepadButton::South, GamepadButton::East) }
}

const DIRECTIONS: [(GamepadButton, FocusCommand); 4] = [
    (GamepadButton::DPadLeft, FocusCommand::Left), (GamepadButton::DPadRight, FocusCommand::Right),
    (GamepadButton::DPadUp, FocusCommand::Up), (GamepadButton::DPadDown, FocusCommand::Down),
];
struct Directions { pad: Entity, stick: u8, buttons: u8, cardinal: u8, repeat: Option<Instant> }

// UI uses one move direction from a 2D digital composite. Opposing directions
// cancel; on diagonals the vertical axis wins Unity's equal-magnitude tie.
fn cardinal(bits: u8) -> u8 {
    match bits & 12 {
        y @ (4 | 8) => y,
        _ => match bits & 3 { x @ (1 | 2) => x, _ => 0 },
    }
}
impl Directions {
    fn held(&self) -> u8 { self.stick | self.buttons }
    fn changed(&mut self, previous: u8, now: Instant) {
        if self.held() == 0 { self.repeat = None; }
        else if previous == 0 { self.repeat = Some(now + Duration::from_millis(500)); }
    }
}
fn direction(command: FocusCommand, editing: bool, commands: &mut Commands, out: &mut MessageWriter<HirakuActionInput>) {
    if !editing { out.write(HirakuActionInput(HirakuAction::Focus(command))); }
    else if matches!(command, FocusCommand::Left | FocusCommand::Right) {
        commands.write_message(if command == FocusCommand::Left { HirakuTextInput::Left } else { HirakuTextInput::Right });
    }
}

#[derive(SystemParam)]
pub(super) struct ControllerInput<'w, 's> {
    navigation: Option<Res<'w, HirakuGamepadNavigation>>,
    events: Option<Res<'w, Messages<GamepadButtonStateChangedEvent>>>,
    cursor: Local<'s, MessageCursor<GamepadButtonStateChangedEvent>>,
    pads: Query<'w, 's, (Entity, &'static Gamepad, Option<&'static Name>)>,
    directions: Local<'s, Vec<Directions>>,
    router: ShortcutRouter<'w, 's>,
    commands: Commands<'w, 's>,
    deadline: Option<ResMut<'w, RuntimeRedrawDeadline>>,
}
impl ControllerInput<'_, '_> {
    pub(super) fn skip_trigger(&self) -> (bool, bool) {
        if !self.navigation.as_ref().is_some_and(|nav| nav.right_trigger_skips) { return (false, false); }
        self.pads.iter().fold((false, false), |(held, down), (_, pad, _)|
            (held || pad.pressed(GamepadButton::RightTrigger2), down || pad.just_pressed(GamepadButton::RightTrigger2)))
    }
    pub(super) fn route(&mut self, focused: bool, editing: bool, mods: Modifiers, owners: &mut ConfirmOwners, out: &mut MessageWriter<HirakuActionInput>) {
        let before = owners.held();
        owners.pads.retain(|&(id, _)| focused && !editing && self.pads.contains(id));
        owners.edge(before, out);
        let Some(events) = &self.events else { return };
        let navigation = self.navigation.as_deref();
        let now = Instant::now();
        self.directions.retain(|state| self.pads.contains(state.pad));
        // gilrs polls hardware during the frame. Keep a focused, controller-enabled
        // project responsive even at a static title screen with no animation wakes.
        if focused && !self.pads.is_empty() && (navigation.is_some() || self.router.has_gamepad_bindings())
            && let Some(deadline) = &mut self.deadline {
            deadline.request_at(now + Duration::from_millis(50));
        }
        if navigation.is_some() {
            for (id, _, _) in &self.pads {
                if !self.directions.iter().any(|s| s.pad == id) {
                    self.directions.push(Directions { pad: id, stick: 0, buttons: 0, cardinal: 0, repeat: None });
                }
            }
        }
        for e in self.cursor.read(events) {
            let Ok((_, pad, name)) = self.pads.get(e.entity) else { continue };
            let press = e.state == ButtonState::Pressed;
            let claimed = press && focused && !editing && self.router.dispatch(ShortcutKey::Gamepad(e.button), mods, &mut self.commands);
            let Some(mapping) = navigation else { continue };
            let (confirm, back) = face_buttons(mapping.nintendo_confirm_east, pad.vendor_id(), name.map_or("", Name::as_str));
            let submits = e.button == confirm || mapping.left_trigger_confirms && e.button == GamepadButton::LeftTrigger2
                || matches!(e.button, GamepadButton::South | GamepadButton::East | GamepadButton::North | GamepadButton::West) && self.router.confirm_on_faces();
            // The modal which claimed the down event may be gone on release.
            if !press { owners.pad((e.entity, e.button), false, out); }
            if let Some(index) = DIRECTIONS.iter().position(|&(button, _)| button == e.button) {
                let Some(s) = self.directions.iter_mut().find(|s| s.pad == e.entity) else { continue };
                let bit = 1 << index;
                let previous = s.held();
                if press && focused && !claimed { s.buttons |= bit; } else { s.buttons &= !bit; }
                if !mapping.cardinal_navigation {
                    s.changed(previous, now);
                    if s.held() & !previous & bit != 0 { direction(DIRECTIONS[index].1, editing, &mut self.commands, out); }
                }
            } else if press && focused && !claimed {
                if submits {
                    if editing { self.commands.write_message(HirakuTextInput::Submit); }
                    else { owners.pad((e.entity, e.button), true, out); }
                } else if e.button == back {
                    if editing { self.commands.write_message(HirakuTextInput::Cancel); }
                    else if self.router.restore_on_cancel() { out.write(HirakuActionInput(HirakuAction::RestoreInterface)); }
                    else if !self.router.dispatch(ShortcutKey::GamepadCancel, mods, &mut self.commands) {
                        out.write(HirakuActionInput(HirakuAction::Back));
                    }
                }
            }
        }
        let Some(mapping) = navigation else { return };
        for s in &mut *self.directions {
            let Ok((_, pad, _)) = self.pads.get(s.pad) else { continue };
            let v = pad.left_stick();
            let threshold = mapping.stick_threshold;
            let previous = s.held();
            s.stick = u8::from(v.x <= -threshold) | u8::from(v.x >= threshold) << 1
                | u8::from(v.y >= threshold) << 2 | u8::from(v.y <= -threshold) << 3;
            if !focused { s.buttons = 0; s.cardinal = 0; s.repeat = None; continue; }
            let (held, mut active) = if mapping.cardinal_navigation {
                let value = cardinal(s.held());
                let changed = s.cardinal != value;
                if changed {
                    s.cardinal = value;
                    s.repeat = (value != 0).then(|| now + Duration::from_millis(500));
                }
                (value, if changed { value } else { 0 })
            } else {
                s.changed(previous, now);
                (s.held(), s.held() & !previous)
            };
            if s.repeat.is_some_and(|due| now >= due) {
                active |= held; s.repeat = Some(now + Duration::from_millis(mapping.repeat_interval_ms.into()));
            }
            for (i, &(_, command)) in DIRECTIONS.iter().enumerate() {
                if active & (1 << i) != 0 { direction(command, editing, &mut self.commands, out); }
            }
            if let (Some(time), Some(deadline)) = (s.repeat, &mut self.deadline) { deadline.request_at(time); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cardinal_move_chooses_one_direction_and_cancels_opposites() {
        assert_eq!(cardinal(0b0101), 0b0100);
        assert_eq!(cardinal(0b1101), 0b0001);
        assert_eq!(cardinal(0b0011), 0);
        assert_eq!(cardinal(0b1111), 0);
    }

    #[test]
    fn physical_confirm_is_selected_per_pad_only_when_enabled() {
        use GamepadButton::{East, South};
        assert_eq!(face_buttons(false, Some(0x057e), ""), (South, East));
        assert_eq!(face_buttons(true, Some(0x057e), ""), (East, South));
        assert_eq!(face_buttons(true, None, "Nintendo Switch Pro Controller"), (East, South));
        assert_eq!(face_buttons(true, Some(0x054c), "DualSense"), (South, East));
        assert_eq!(face_buttons(true, None, ""), (South, East));
    }
}
