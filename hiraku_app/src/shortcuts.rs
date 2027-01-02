use bevy::{input::ButtonState, prelude::*, window::{PrimaryWindow, RequestRedraw, WindowEvent}};
use hiraku_engine::input::{HirakuPointerId, HirakuPointerInput, HirakuPointerPhase, shortcut::{ClickModifiers, Modifiers, ShortcutKey, ShortcutRouter}};
use std::collections::{HashMap, VecDeque};

/// WindowEvent preserves the ordering of modifier edges, ordinary keys and mouse releases.
/// ButtonInput alone has already collapsed all of those into a final frame state.
#[derive(Default, Resource)]
pub(super) struct CanvasMouse {
    releases: VecDeque<Modifiers>,
    samples: VecDeque<(HirakuPointerInput, Modifiers)>,
    /// Tracks active primary mouse presses started on the canvas so a release
    /// outside the canvas (e.g. over letterbox bars) or focus loss cleanly cancels them.
    pressed_mouse: HashMap<HirakuPointerId, Vec2>,
}

impl CanvasMouse {
    pub(super) fn write(&mut self, sample: HirakuPointerInput) {
        if matches!(sample.pointer, HirakuPointerId::Pointer(_)) {
            match sample.phase {
                HirakuPointerPhase::Press => {
                    self.pressed_mouse.insert(sample.pointer, sample.uv);
                }
                HirakuPointerPhase::Move => {
                    if let Some(uv) = self.pressed_mouse.get_mut(&sample.pointer) {
                        *uv = sample.uv;
                    }
                }
                HirakuPointerPhase::Release | HirakuPointerPhase::Cancel => {
                    self.pressed_mouse.remove(&sample.pointer);
                }
                HirakuPointerPhase::Reproject => {}
            }
        }
        let mods = if sample.phase == HirakuPointerPhase::Release {
            self.releases.pop_front().unwrap_or_default()
        } else { Modifiers::default() };
        self.samples.push_back((sample, mods));
    }
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool { self.samples.is_empty() }
}

pub(super) fn collect(
    primary: Query<(Entity, &Window), With<PrimaryWindow>>,
    mut events: MessageReader<WindowEvent>,
    mut held: Local<ButtonInput<KeyCode>>,
    mut mouse: ResMut<CanvasMouse>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    router: ShortcutRouter,
    mut commands: Commands,
) {
    mouse.releases.clear();
    let Ok((window, state)) = primary.single() else { held.reset_all(); events.clear(); return };
    for event in events.read() {
        match event {
            WindowEvent::KeyboardFocusLost(_) => held.reset_all(),
            WindowEvent::WindowFocused(e) if e.window == window && !e.focused => held.reset_all(),
            WindowEvent::KeyboardInput(e) if e.window == window => {
                if matches!(e.key_code, KeyCode::ShiftLeft | KeyCode::ShiftRight | KeyCode::ControlLeft | KeyCode::ControlRight
                    | KeyCode::AltLeft | KeyCode::AltRight | KeyCode::SuperLeft | KeyCode::SuperRight) {
                    if e.state == ButtonState::Pressed { held.press(e.key_code); } else { held.release(e.key_code); }
                }
                if state.focused && !e.repeat && e.state == ButtonState::Pressed
                    && router.dispatch(ShortcutKey::Keyboard(e.key_code), Modifiers::from_keys(&held), &mut commands) {
                    // A mounted handler owns this press; the host's ordinary confirm/choice path must not also use it.
                    keys.clear_just_pressed(e.key_code);
                }
            }
            WindowEvent::MouseButtonInput(e) if e.window == window && e.button == MouseButton::Left && e.state == ButtonState::Released => {
                mouse.releases.push_back(Modifiers::from_keys(&held));
            }
            _ => {}
        }
    }
    held.clear();
}

/// Physical picking runs a frame ahead of virtual canvas picking. A click must see the
/// modifiers from its own release, even if Shift has since changed. Bevy clicks have no
/// event payload slot: split the uncommon batch with differently modified mouse releases
/// at the second release, preserving the order of all intervening pointer samples.
pub(super) fn flush(mut mouse: ResMut<CanvasMouse>, mut clicked: ResMut<ClickModifiers>, mut out: MessageWriter<HirakuPointerInput>) {
    *clicked = ClickModifiers::default();
    let mut submitted = None;
    while let Some(&(sample, mods)) = mouse.samples.front() {
        if sample.phase == HirakuPointerPhase::Release {
            if submitted.is_some_and(|earlier| earlier != mods) { break; }
            submitted = Some(mods);
            clicked.for_release(sample.pointer, mods);
        }
        mouse.samples.pop_front();
        out.write(sample);
    }
}

pub(super) fn reconcile_outside_release(
    buttons: Option<Res<ButtonInput<MouseButton>>>,
    primary: Query<&Window, With<PrimaryWindow>>,
    mut mouse: ResMut<CanvasMouse>,
) {
    if mouse.pressed_mouse.is_empty() {
        return;
    }
    let window_unfocused = primary.single().is_ok_and(|window| !window.focused);
    let left_up = buttons.is_some_and(|b| !b.pressed(MouseButton::Left));
    if !window_unfocused && !left_up {
        return;
    }
    let stranded: Vec<HirakuPointerId> = mouse.pressed_mouse.drain().map(|(id, _)| id).collect();
    for pointer in stranded {
        mouse.samples.push_back((
            HirakuPointerInput {
                pointer,
                uv: Vec2::splat(-1.0),
                phase: HirakuPointerPhase::Cancel,
            },
            Modifiers::default(),
        ));
    }
}

pub(super) fn wake(mouse: Res<CanvasMouse>, mut redraw: MessageWriter<RequestRedraw>) {
    if !mouse.samples.is_empty() { redraw.write(RequestRedraw); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::{keyboard::{Key, KeyboardInput}, mouse::MouseButtonInput};
    use hiraku_engine::input::HirakuPointerId;

    #[test]
    fn releasing_shift_before_the_frame_ends_does_not_change_the_prior_click() {
        let mut app = App::new();
        app.add_message::<WindowEvent>().init_resource::<CanvasMouse>()
            .init_resource::<ButtonInput<KeyCode>>().add_systems(Update, collect);
        let window = app.world_mut().spawn((Window::default(), PrimaryWindow)).id();
        for state in [ButtonState::Pressed, ButtonState::Released] {
            app.world_mut().write_message(WindowEvent::KeyboardInput(KeyboardInput {
                key_code: KeyCode::ShiftLeft, logical_key: Key::Shift, state, window, repeat: false, text: None,
            }));
            app.world_mut().write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
                window, button: MouseButton::Left, state: ButtonState::Released,
            }));
        }
        app.update();
        let sample = HirakuPointerInput { pointer: HirakuPointerId::Pointer(0), uv: Vec2::ZERO, phase: HirakuPointerPhase::Release };
        let mut mouse = app.world_mut().resource_mut::<CanvasMouse>();
        mouse.write(sample);
        mouse.write(sample);
        let mut shift = ButtonInput::<KeyCode>::default();
        shift.press(KeyCode::ShiftLeft);
        assert_eq!(mouse.samples[0].1, Modifiers::from_keys(&shift));
        assert_eq!(mouse.samples[1].1, Modifiers::default());
    }

    #[test]
    fn releasing_left_mouse_outside_canvas_emits_cancel_and_wakes() {
        let mut app = App::new();
        app.init_resource::<CanvasMouse>()
            .init_resource::<ButtonInput<MouseButton>>()
            .add_message::<RequestRedraw>()
            .add_systems(Last, (reconcile_outside_release, wake).chain());

        // Simulate LMB pressed on canvas and still held while dragging outside.
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.world_mut().resource_mut::<CanvasMouse>().write(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(0),
            uv: Vec2::new(0.5, 0.5),
            phase: HirakuPointerPhase::Press,
        });
        app.world_mut().resource_mut::<CanvasMouse>().samples.clear();
        app.update();
        assert!(
            app.world().resource::<CanvasMouse>().samples.is_empty(),
            "held LMB must stay active while pressed"
        );

        // Release LMB outside canvas (no `forward_canvas_release` observer fires).
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.world_mut()
            .resource_mut::<Messages<RequestRedraw>>()
            .clear();
        app.update();

        let mouse = app.world().resource::<CanvasMouse>();
        assert_eq!(mouse.samples.len(), 1);
        assert_eq!(mouse.samples[0].0.pointer, HirakuPointerId::Pointer(0));
        assert_eq!(mouse.samples[0].0.phase, HirakuPointerPhase::Cancel);
        assert_eq!(mouse.samples[0].0.uv, Vec2::splat(-1.0));
        assert!(mouse.pressed_mouse.is_empty());
        assert!(
            !app.world().resource::<Messages<RequestRedraw>>().is_empty(),
            "outside-canvas cancel must wake next frame to flush"
        );
    }
}
