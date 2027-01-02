use super::{CanvasPresentation, PresentationCamera};
use bevy::{input::touch::TouchPhase, prelude::*, window::{AppLifecycle, PrimaryWindow, WindowEvent}};
use hiraku_engine::{HirakuCanvas, input::{HirakuPointerId, HirakuPointerInput, HirakuPointerPhase}};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
struct ActiveTouch {
    window_pos: Vec2,
    uv: Vec2,
}

// Picking can coalesce hit tests within a frame and its physical Touch IDs are not
// window-scoped. Read the original ordered stream for the window presenting this canvas.
#[derive(Default)]
pub(super) struct CanvasTouches {
    window: Option<Entity>,
    down: BTreeMap<u64, ActiveTouch>,
    last_projection: Option<[Vec2; 4]>,
}

impl CanvasTouches {
    fn sample_projection(mut project: impl FnMut(Vec2) -> Option<Vec2>) -> Option<[Vec2; 4]> {
        let p0 = project(Vec2::ZERO).filter(|uv| uv.is_finite())?;
        let px = project(Vec2::new(1024.0, 0.0)).filter(|uv| uv.is_finite())?;
        let py = project(Vec2::new(0.0, 1024.0)).filter(|uv| uv.is_finite())?;
        let pxy = project(Vec2::splat(1024.0)).filter(|uv| uv.is_finite())?;
        Some([p0, px, py, pxy])
    }

    fn cancel(&mut self, emit: &mut impl FnMut(HirakuPointerInput)) {
        for (id, contact) in std::mem::take(&mut self.down) {
            emit(HirakuPointerInput {
                pointer: HirakuPointerId::Touch(id),
                uv: contact.uv,
                phase: HirakuPointerPhase::Cancel,
            });
        }
    }

    fn set_window(&mut self, window: Option<Entity>, emit: &mut impl FnMut(HirakuPointerInput)) {
        if self.window != window {
            self.cancel(emit);
            self.window = window;
            self.last_projection = None;
        }
    }

    /// Detects presentation-geometry changes at the start of a frame (*before* processing
    /// incoming physical `TouchInput` events) and reconciles all existing active contacts
    /// using their previously recorded `window_pos` against the new presentation mapping.
    fn sync_geometry(
        &mut self,
        mut project: impl FnMut(Vec2) -> Option<Vec2>,
        emit: &mut impl FnMut(HirakuPointerInput),
    ) {
        let current = Self::sample_projection(&mut project);
        let geometry_changed = match (self.last_projection, current) {
            (Some(prev), Some(curr)) => prev
                .iter()
                .zip(curr.iter())
                .any(|(a, b)| (*a - *b).length_squared() > 1e-13),
            (Some(_), None) => true,
            _ => false,
        };
        self.last_projection = current;
        if geometry_changed {
            self.reconcile_contacts(project, emit);
        }
    }

    fn reconcile_contacts(
        &mut self,
        mut project: impl FnMut(Vec2) -> Option<Vec2>,
        emit: &mut impl FnMut(HirakuPointerInput),
    ) {
        if self.down.is_empty() {
            return;
        }
        let mut to_cancel: Vec<(u64, Vec2)> = Vec::new();
        for (&id, contact) in self.down.iter_mut() {
            let Some(new_uv) = project(contact.window_pos).filter(|uv| uv.is_finite()) else {
                to_cancel.push((id, contact.uv));
                continue;
            };
            if !new_uv.cmpge(Vec2::ZERO).all() || !new_uv.cmple(Vec2::ONE).all() {
                to_cancel.push((id, new_uv));
                continue;
            }
            if (new_uv - contact.uv).length_squared() <= 1e-10 {
                continue;
            }
            contact.uv = new_uv;
            emit(HirakuPointerInput {
                pointer: HirakuPointerId::Touch(id),
                uv: new_uv,
                phase: HirakuPointerPhase::Reproject,
            });
        }
        for (id, uv) in to_cancel {
            self.down.remove(&id);
            emit(HirakuPointerInput {
                pointer: HirakuPointerId::Touch(id),
                uv,
                phase: HirakuPointerPhase::Cancel,
            });
        }
    }

    fn event(
        &mut self,
        event: &WindowEvent,
        mut project: impl FnMut(Vec2) -> Option<Vec2>,
        emit: &mut impl FnMut(HirakuPointerInput),
    ) -> Option<u64> {
        if self.window.is_some() && self.last_projection.is_none() {
            self.last_projection = Self::sample_projection(&mut project);
        }
        let touch = match event {
            WindowEvent::TouchInput(touch) if Some(touch.window) == self.window => touch,
            WindowEvent::WindowFocused(event) if !event.focused && Some(event.window) == self.window => {
                self.cancel(emit);
                return None;
            }
            WindowEvent::WindowDestroyed(event) if Some(event.window) == self.window => {
                self.cancel(emit);
                return None;
            }
            WindowEvent::AppLifecycle(AppLifecycle::WillSuspend | AppLifecycle::Suspended) => {
                self.cancel(emit);
                return None;
            }
            _ => return None,
        };
        let projected = project(touch.position).filter(|uv| uv.is_finite());
        let (uv, phase) = match touch.phase {
            TouchPhase::Started => {
                let Some(uv) = projected else { return None };
                if !uv.cmpge(Vec2::ZERO).all()
                    || !uv.cmple(Vec2::ONE).all()
                    || self.down.contains_key(&touch.id)
                {
                    return None;
                }
                self.down.insert(
                    touch.id,
                    ActiveTouch {
                        window_pos: touch.position,
                        uv,
                    },
                );
                (uv, HirakuPointerPhase::Press)
            }
            TouchPhase::Moved => {
                let (Some(contact), Some(uv)) = (self.down.get_mut(&touch.id), projected) else {
                    return None;
                };
                contact.window_pos = touch.position;
                contact.uv = uv;
                (uv, HirakuPointerPhase::Move)
            }
            TouchPhase::Ended | TouchPhase::Canceled => {
                let Some(last) = self.down.remove(&touch.id) else {
                    return None;
                };
                (
                    projected.unwrap_or(last.uv),
                    if touch.phase == TouchPhase::Ended {
                        HirakuPointerPhase::Release
                    } else {
                        HirakuPointerPhase::Cancel
                    },
                )
            }
        };
        emit(HirakuPointerInput {
            pointer: HirakuPointerId::Touch(touch.id),
            uv,
            phase,
        });
        Some(touch.id)
    }

    fn process_frame<'a>(
        &mut self,
        window: Option<Entity>,
        events: impl IntoIterator<Item = &'a WindowEvent>,
        mut project: impl FnMut(Vec2) -> Option<Vec2>,
        emit: &mut impl FnMut(HirakuPointerInput),
    ) {
        self.set_window(window, emit);
        if self.window.is_some() {
            self.sync_geometry(&mut project, emit);
        }
        for event in events {
            self.event(event, &mut project, emit);
        }
    }
}

pub(super) fn forward(
    mut events: MessageReader<WindowEvent>,
    window: Query<Entity, With<PrimaryWindow>>,
    cameras: Query<(&Camera, &GlobalTransform), With<PresentationCamera>>,
    surfaces: Query<(&GlobalTransform, &Sprite), With<CanvasPresentation>>,
    canvas: Option<Res<HirakuCanvas>>,
    mut state: Local<CanvasTouches>,
    mut output: MessageWriter<HirakuPointerInput>,
) {
    let mut emit = |sample| {
        output.write(sample);
    };
    // Use the committed presentation sprite size (matching `PresentationCamera`'s committed
    // projection from the previous PostUpdate) rather than racing ahead with an uncommitted
    // `HirakuCanvas` logical size mutated earlier in `First`.
    let geometry = canvas.as_ref().and_then(|canvas| {
        let camera = cameras.single().ok()?;
        let (surface, sprite) = surfaces.single().ok()?;
        let size = sprite
            .custom_size
            .filter(|s| s.x.is_finite() && s.y.is_finite() && s.x > 0.0 && s.y > 0.0)
            .unwrap_or_else(|| canvas.logical_size().as_vec2());
        Some((camera, surface, size))
    });
    let project = |point: Vec2| -> Option<Vec2> {
        let ((camera, transform), surface, size) = geometry?;
        let world = camera.viewport_to_world_2d(transform, point).ok()?;
        let local = surface.affine().inverse().transform_point3(world.extend(0.0));
        Some(Vec2::new(local.x / size.x + 0.5, 0.5 - local.y / size.y))
    };
    let active_window = geometry.and_then(|_| window.single().ok());
    state.process_frame(active_window, events.read(), project, &mut emit);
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

    #[test]
    fn stationary_touches_reproject_and_cancel_when_presentation_rect_changes() {
        let mut world = World::new();
        let win = world.spawn_empty().id();
        let mut state = CanvasTouches::default();
        let mut samples = Vec::new();

        // 16:9 canvas fills the 1280x720 window: x in [0, 1280], y in [0, 720].
        let project_16_9 = |pt: Vec2| Some(Vec2::new(pt.x / 1280.0, pt.y / 720.0));
        // Centered 4:3 canvas inside 1280x720 window: x in [160, 1120] (width 960), y in [0, 720].
        let project_4_3 = |pt: Vec2| Some(Vec2::new((pt.x - 160.0) / 960.0, pt.y / 720.0));

        let initial_events = [
            // Finger 1 rests at x=160 (u=0.125 in 16:9 -> u=0.0 in 4:3).
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 1,
                position: Vec2::new(160.0, 360.0),
                phase: TouchPhase::Started,
                force: None,
            }),
            // Finger 2 rests at x=80 (u=0.0625 in 16:9 -> outside left edge in 4:3 -> must Cancel).
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 2,
                position: Vec2::new(80.0, 360.0),
                phase: TouchPhase::Started,
                force: None,
            }),
        ];
        state.process_frame(Some(win), &initial_events, project_16_9, &mut |s| {
            samples.push((s.pointer, s.phase, s.uv))
        });
        samples.clear();

        // No incoming touch events, but presentation switches to centered 4:3.
        state.process_frame(Some(win), &[], project_4_3, &mut |s| {
            samples.push((s.pointer, s.phase, s.uv))
        });
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].0, HirakuPointerId::Touch(1));
        assert_eq!(samples[0].1, HirakuPointerPhase::Reproject);
        assert!(samples[0].2.distance(Vec2::new(0.0, 0.5)) < 1e-6);
        assert_eq!(samples[1].0, HirakuPointerId::Touch(2));
        assert_eq!(samples[1].1, HirakuPointerPhase::Cancel);
        assert!(samples[1].2.x < 0.0);

        // Subsequent idle tick with unchanged 4:3 geometry emits nothing.
        samples.clear();
        state.process_frame(Some(win), &[], project_4_3, &mut |s| {
            samples.push((s.pointer, s.phase, s.uv))
        });
        assert!(samples.is_empty());
    }

    #[test]
    fn same_frame_presentation_rect_change_reprojects_before_touch_moved_and_cancels_out_of_bounds() {
        let mut world = World::new();
        let win = world.spawn_empty().id();
        let mut state = CanvasTouches::default();
        let mut samples = Vec::new();

        let project_16_9 = |pt: Vec2| Some(Vec2::new(pt.x / 1280.0, pt.y / 720.0));
        let project_4_3 = |pt: Vec2| Some(Vec2::new((pt.x - 160.0) / 960.0, pt.y / 720.0));

        // Frame 0 (16:9):
        // - Finger 1 at (320, 360) -> u = 0.25 (will receive 0px duplicate Moved on geometry-change frame)
        // - Finger 2 at (400, 360) -> u = 0.3125 (will receive small +3px Moved on geometry-change frame)
        // - Finger 3 at (80, 360)  -> u = 0.0625 (falls outside 4:3 rect [160, 1120] on geometry-change frame)
        let started = [
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 1,
                position: Vec2::new(320.0, 360.0),
                phase: TouchPhase::Started,
                force: None,
            }),
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 2,
                position: Vec2::new(400.0, 360.0),
                phase: TouchPhase::Started,
                force: None,
            }),
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 3,
                position: Vec2::new(80.0, 360.0),
                phase: TouchPhase::Started,
                force: None,
            }),
        ];
        state.process_frame(Some(win), &started, project_16_9, &mut |s| {
            samples.push((s.pointer, s.phase, s.uv))
        });
        assert_eq!(samples.len(), 3);
        samples.clear();

        // Frame 1: Presentation switches to centered 4:3 IN THE SAME FRAME as physical TouchPhase::Moved!
        let same_frame_moves = [
            // Duplicate 0px OS move at (320, 360)
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 1,
                position: Vec2::new(320.0, 360.0),
                phase: TouchPhase::Moved,
                force: None,
            }),
            // Small +3px physical finger nudge from (400, 360) -> (403, 360)
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 2,
                position: Vec2::new(403.0, 360.0),
                phase: TouchPhase::Moved,
                force: None,
            }),
            // Contact 3's previous position (80, 360) fell outside the new 4:3 rect, so it must
            // be cancelled first and its same-frame Moved must be ignored until a fresh Started!
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 3,
                position: Vec2::new(200.0, 360.0),
                phase: TouchPhase::Moved,
                force: None,
            }),
        ];
        state.process_frame(Some(win), &same_frame_moves, project_4_3, &mut |s| {
            samples.push((s.pointer, s.phase, s.uv))
        });

        // Expected causal order:
        // 1. Reproject(Touch(1)) to (160/960, 0.5)
        // 2. Reproject(Touch(2)) to (240/960, 0.5)
        // 3. Cancel(Touch(3)) at (-80/960, 0.5)
        // 4. Move(Touch(1)) at (160/960, 0.5) — 0 delta relative to Reproject!
        // 5. Move(Touch(2)) at (243/960, 0.5) — only +3/960 genuine physical delta!
        // (Touch(3)'s Moved is ignored because Touch(3) was already cancelled!)
        assert_eq!(samples.len(), 5, "unexpected sample sequence: {samples:?}");
        assert_eq!(samples[0].0, HirakuPointerId::Touch(1));
        assert_eq!(samples[0].1, HirakuPointerPhase::Reproject);
        assert!(samples[0].2.distance(Vec2::new(160.0 / 960.0, 0.5)) < 1e-6);

        assert_eq!(samples[1].0, HirakuPointerId::Touch(2));
        assert_eq!(samples[1].1, HirakuPointerPhase::Reproject);
        assert!(samples[1].2.distance(Vec2::new(240.0 / 960.0, 0.5)) < 1e-6);

        assert_eq!(samples[2].0, HirakuPointerId::Touch(3));
        assert_eq!(samples[2].1, HirakuPointerPhase::Cancel);
        assert!(samples[2].2.x < 0.0);

        assert_eq!(samples[3].0, HirakuPointerId::Touch(1));
        assert_eq!(samples[3].1, HirakuPointerPhase::Move);
        assert!(samples[3].2.distance(Vec2::new(160.0 / 960.0, 0.5)) < 1e-6);

        assert_eq!(samples[4].0, HirakuPointerId::Touch(2));
        assert_eq!(samples[4].1, HirakuPointerPhase::Move);
        assert!(samples[4].2.distance(Vec2::new(243.0 / 960.0, 0.5)) < 1e-6);

        // Trailing Ended for cancelled Touch(3) is ignored, while a fresh Started inside 4:3 works.
        samples.clear();
        let followup = [
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 3,
                position: Vec2::new(200.0, 360.0),
                phase: TouchPhase::Ended,
                force: None,
            }),
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 3,
                position: Vec2::new(200.0, 360.0),
                phase: TouchPhase::Started,
                force: None,
            }),
        ];
        state.process_frame(Some(win), &followup, project_4_3, &mut |s| {
            samples.push((s.pointer, s.phase, s.uv))
        });
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].0, HirakuPointerId::Touch(3));
        assert_eq!(samples[0].1, HirakuPointerPhase::Press);
    }

    #[test]
    fn same_frame_presentation_rect_change_reprojects_or_cancels_before_touch_ended() {
        let mut world = World::new();
        let win = world.spawn_empty().id();
        let mut state = CanvasTouches::default();
        let mut samples = Vec::new();

        let project_16_9 = |pt: Vec2| Some(Vec2::new(pt.x / 1280.0, pt.y / 720.0));
        let project_4_3 = |pt: Vec2| Some(Vec2::new((pt.x - 160.0) / 960.0, pt.y / 720.0));

        let started = [
            // Finger 1 inside both 16:9 and 4:3 rects at (320, 360)
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 1,
                position: Vec2::new(320.0, 360.0),
                phase: TouchPhase::Started,
                force: None,
            }),
            // Finger 2 inside 16:9 at (80, 360), but outside centered 4:3 rect [160, 1120]
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 2,
                position: Vec2::new(80.0, 360.0),
                phase: TouchPhase::Started,
                force: None,
            }),
        ];
        state.process_frame(Some(win), &started, project_16_9, &mut |s| {
            samples.push((s.pointer, s.phase, s.uv))
        });
        samples.clear();

        // Both fingers lift (`TouchPhase::Ended`) in the SAME frame that geometry switches to 4:3.
        let ended = [
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 1,
                position: Vec2::new(320.0, 360.0),
                phase: TouchPhase::Ended,
                force: None,
            }),
            WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 2,
                position: Vec2::new(80.0, 360.0),
                phase: TouchPhase::Ended,
                force: None,
            }),
        ];
        state.process_frame(Some(win), &ended, project_4_3, &mut |s| {
            samples.push((s.pointer, s.phase, s.uv))
        });

        // Finger 1 must receive Reproject(160/960, 0.5) BEFORE Release(160/960, 0.5),
        // and Finger 2 must receive Cancel (never Release!).
        assert_eq!(samples.len(), 3, "unexpected sample sequence: {samples:?}");
        assert_eq!(samples[0].0, HirakuPointerId::Touch(1));
        assert_eq!(samples[0].1, HirakuPointerPhase::Reproject);
        assert!(samples[0].2.distance(Vec2::new(160.0 / 960.0, 0.5)) < 1e-6);

        assert_eq!(samples[1].0, HirakuPointerId::Touch(2));
        assert_eq!(samples[1].1, HirakuPointerPhase::Cancel);
        assert!(samples[1].2.x < 0.0);

        assert_eq!(samples[2].0, HirakuPointerId::Touch(1));
        assert_eq!(samples[2].1, HirakuPointerPhase::Release);
        assert!(samples[2].2.distance(Vec2::new(160.0 / 960.0, 0.5)) < 1e-6);
    }

    #[test]
    fn unchanged_geometry_does_not_spuriously_cancel_contact_dragged_outside_canvas() {
        let mut world = World::new();
        let win = world.spawn_empty().id();
        let mut state = CanvasTouches::default();
        let mut samples = Vec::new();
        let project_4_3 = |pt: Vec2| Some(Vec2::new((pt.x - 160.0) / 960.0, pt.y / 720.0));

        // Finger starts inside 4:3 rect, then physically drags into left pillarbox (u < 0).
        state.process_frame(
            Some(win),
            &[WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 1,
                position: Vec2::new(200.0, 360.0),
                phase: TouchPhase::Started,
                force: None,
            })],
            project_4_3,
            &mut |s| samples.push((s.pointer, s.phase)),
        );
        state.process_frame(
            Some(win),
            &[WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 1,
                position: Vec2::new(100.0, 360.0),
                phase: TouchPhase::Moved,
                force: None,
            })],
            project_4_3,
            &mut |s| samples.push((s.pointer, s.phase)),
        );
        samples.clear();

        // Next frame with UNCHANGED geometry must not emit Cancel while finger is still held.
        state.process_frame(Some(win), &[], project_4_3, &mut |s| {
            samples.push((s.pointer, s.phase))
        });
        assert!(samples.is_empty());

        // Physical Ended still delivers Release so multi-touch contact tracking finishes cleanly.
        state.process_frame(
            Some(win),
            &[WindowEvent::TouchInput(TouchInput {
                window: win,
                id: 1,
                position: Vec2::new(100.0, 360.0),
                phase: TouchPhase::Ended,
                force: None,
            })],
            project_4_3,
            &mut |s| samples.push((s.pointer, s.phase)),
        );
        assert_eq!(
            samples,
            [(HirakuPointerId::Touch(1), HirakuPointerPhase::Release)]
        );
    }
}
