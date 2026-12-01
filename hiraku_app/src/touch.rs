use super::{CanvasPresentation, PresentationCamera};
use bevy::{input::touch::TouchPhase, prelude::*, window::{AppLifecycle, PrimaryWindow, WindowEvent}};
use hiraku_engine::{HirakuCanvas, input::{HirakuPointerId, HirakuPointerInput, HirakuPointerPhase}};
use std::collections::HashMap;

// Picking can coalesce hit tests within a frame and its physical Touch IDs are not
// window-scoped. Read the original ordered stream for the window presenting this canvas.
#[derive(Default)]
pub(super) struct CanvasTouches {
    window: Option<Entity>,
    down: HashMap<u64, Vec2>,
}

impl CanvasTouches {
    fn cancel(&mut self, emit: &mut impl FnMut(HirakuPointerInput)) {
        for (id, uv) in self.down.drain() {
            emit(HirakuPointerInput { pointer: HirakuPointerId::Touch(id), uv, phase: HirakuPointerPhase::Cancel });
        }
    }

    fn set_window(&mut self, window: Option<Entity>, emit: &mut impl FnMut(HirakuPointerInput)) {
        if self.window != window {
            self.cancel(emit);
            self.window = window;
        }
    }

    fn event(&mut self, event: &WindowEvent, project: impl FnOnce(Vec2) -> Option<Vec2>, emit: &mut impl FnMut(HirakuPointerInput)) {
        let touch = match event {
            WindowEvent::TouchInput(touch) if Some(touch.window) == self.window => touch,
            WindowEvent::WindowFocused(event) if !event.focused && Some(event.window) == self.window => return self.cancel(emit),
            WindowEvent::WindowDestroyed(event) if Some(event.window) == self.window => return self.cancel(emit),
            WindowEvent::AppLifecycle(AppLifecycle::WillSuspend | AppLifecycle::Suspended) => return self.cancel(emit),
            _ => return,
        };
        let projected = project(touch.position).filter(|uv| uv.is_finite());
        let (uv, phase) = match touch.phase {
            TouchPhase::Started => {
                let Some(uv) = projected else { return };
                if !uv.cmpge(Vec2::ZERO).all() || !uv.cmple(Vec2::ONE).all() || self.down.contains_key(&touch.id) { return; }
                self.down.insert(touch.id, uv);
                (uv, HirakuPointerPhase::Press)
            }
            TouchPhase::Moved => {
                let (Some(last), Some(uv)) = (self.down.get_mut(&touch.id), projected) else { return };
                *last = uv;
                (uv, HirakuPointerPhase::Move)
            }
            TouchPhase::Ended | TouchPhase::Canceled => {
                let Some(last) = self.down.remove(&touch.id) else { return };
                (projected.unwrap_or(last), if touch.phase == TouchPhase::Ended { HirakuPointerPhase::Release } else { HirakuPointerPhase::Cancel })
            }
        };
        emit(HirakuPointerInput { pointer: HirakuPointerId::Touch(touch.id), uv, phase });
    }
}

pub(super) fn forward(
    mut events: MessageReader<WindowEvent>,
    window: Query<Entity, With<PrimaryWindow>>,
    cameras: Query<(&Camera, &GlobalTransform), With<PresentationCamera>>,
    surfaces: Query<&GlobalTransform, With<CanvasPresentation>>,
    canvas: Option<Res<HirakuCanvas>>,
    mut state: Local<CanvasTouches>,
    mut output: MessageWriter<HirakuPointerInput>,
) {
    let mut emit = |sample| { output.write(sample); };
    let geometry = canvas.as_ref().and_then(|canvas| Some((cameras.single().ok()?, surfaces.single().ok()?, canvas.size.as_vec2())));
    state.set_window(geometry.and_then(|_| window.single().ok()), &mut emit);
    for event in events.read() {
        state.event(event, |point| {
            let ((camera, transform), surface, size) = geometry?;
            let world = camera.viewport_to_world_2d(transform, point).ok()?;
            let local = surface.affine().inverse().transform_point3(world.extend(0.0));
            Some(Vec2::new(local.x / size.x + 0.5, 0.5 - local.y / size.y))
        }, &mut emit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{input::touch::TouchInput, window::WindowFocused};

    #[test]
    fn only_presenting_window_owns_contacts_and_focus_loss_releases_capture() {
        let mut world = World::new();
        let first = world.spawn_empty().id();
        let second = world.spawn_empty().id();
        let mut state = CanvasTouches::default();
        let mut samples = Vec::new();
        let mut emit = |s: HirakuPointerInput| samples.push((s.pointer, s.phase));
        let event = |window, phase| WindowEvent::TouchInput(TouchInput { window, id: u64::MAX, position: Vec2::splat(0.5), phase, force: None });
        state.set_window(Some(first), &mut emit);
        state.event(&event(first, TouchPhase::Started), Some, &mut emit);
        state.event(&event(second, TouchPhase::Ended), Some, &mut emit);
        state.event(&WindowEvent::WindowFocused(WindowFocused { window: first, focused: false }), Some, &mut emit);
        state.event(&event(first, TouchPhase::Ended), Some, &mut emit);
        state.set_window(Some(second), &mut emit);
        state.event(&event(second, TouchPhase::Started), Some, &mut emit);
        state.event(&event(first, TouchPhase::Canceled), Some, &mut emit);
        state.event(&event(second, TouchPhase::Ended), Some, &mut emit);
        let id = HirakuPointerId::Touch(u64::MAX);
        use HirakuPointerPhase::*;
        assert_eq!(samples, [(id, Press), (id, Cancel), (id, Press), (id, Release)]);
    }
}
