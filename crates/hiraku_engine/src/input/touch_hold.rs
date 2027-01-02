use crate::input::{HirakuAction, HirakuActionInput, HirakuCanvas, HirakuInputTarget, HirakuPointerId, HirakuPointerInput, HirakuPointerPhase, HirakuTextFocus, Location, PointerAction, PointerInput, RenderTarget};
#[cfg(test)]
use crate::input::{HirakuScrollInput};
use bevy::prelude::*;
use crate::script::animation::Easing;
use std::collections::HashSet;

const DELAY: f64 = 0.2;
const FILL: f64 = 0.5;
const MOTION_SLOP: f32 = 0.008;
const IMAGE_SIZE: usize = 96;
const CLOSE_CURVE: Easing = Easing::CubicBezier(0.25, 0.1, 0.25, 1.0);
const BREATH_CURVE: Easing = Easing::CubicBezier(0.42, 0.0, 0.58, 1.0);
const GLOW_CURVE: Easing = Easing::CubicBezier(0.22, 0.0, 0.36, 1.0);
const GLOW_FADE: f64 = 0.25;

struct Hold {
    pointer: HirakuPointerId,
    uv: Vec2,
    started: f64,
    active: bool,
}

impl Hold {
    fn progress(&self, now: f64) -> Option<f32> {
        let elapsed = now - self.started;
        (elapsed >= DELAY).then(|| CLOSE_CURVE.sample(((elapsed - DELAY) / FILL) as f32))
    }
}

#[derive(Resource, Default)]
pub(crate) struct TouchHold {
    hold: Option<Hold>,
    pressed: HashSet<HirakuPointerId>,
    swallowed: HashSet<HirakuPointerId>,
    visual: Option<(Vec2, f32, bool)>,
    last_geometry: Option<(UVec2, UVec2, u32)>,
}

impl TouchHold {
    pub(super) fn consumed(&self, pointer: HirakuPointerId) -> bool {
        self.swallowed.contains(&pointer)
    }
    pub(crate) fn reset_playback(&mut self) {
        self.hold = None;
        self.visual = None;
        // Keep an already swallowed pointer suppressed until its real release.
    }


    fn cancel(&mut self, actions: &mut MessageWriter<HirakuActionInput>) {
        if self.hold.take().is_some_and(|hold| hold.active) {
            actions.write(HirakuActionInput(HirakuAction::FastForwardHeld(false)));
        }
        self.visual = None;
    }
}

pub(crate) fn update(
    mut state: ResMut<TouchHold>,
    time: Res<Time<Real>>,
    (canvas, target, camera_views): (
        Option<Res<HirakuCanvas>>,
        Option<Res<HirakuInputTarget>>,
        Option<Res<crate::render::camera::CameraState>>,
    ),
    mut input: MessageReader<HirakuPointerInput>,
    mut actions: MessageWriter<HirakuActionInput>,
    mut picking: MessageWriter<PointerInput>,
    hover: Option<Res<bevy::picking::hover::HoverMap>>,
    parents: Query<&ChildOf>,
    controls: Query<(
        &Node,
        Has<bevy::ui_widgets::Button>,
        Has<crate::scene::widgets::InputControl>,
    )>,
    screens: Res<crate::ui::ScreenUiState>,
    choice: Res<crate::scene::SceneChoiceState>,
    movies: Res<crate::scene::PendingMovieWaits>,
    dependencies: Res<crate::dependencies::ScriptDependencies>,
    policy: (
        Res<HirakuTextFocus>,
        Option<Res<crate::state::SceneSharedState>>,
        Res<crate::script::story::ScriptRuntimeState>,
    ),
    mut redraw: crate::redraw::Redraw,
) {
    let (focus, scene, runtime) = policy;
    let now = time.elapsed_secs_f64();
    let forbidden = scene.as_ref().is_some_and(|scene| {
        !scene.0.input_mode.enabled || !scene.0.input_mode.permissions.fast_forward
    });
    let blocked = forbidden || screens.has_modal()
        || screens.interface_hidden
        || choice.waiting.is_some()
        || (movies.is_waiting(&runtime) && scene.as_ref().is_none_or(|s| !s.0.input_mode.permissions.skip_movie))
        || dependencies.loading
        || focus.0.is_some();
    let pressed = state.pressed.clone();
    state.swallowed.retain(|pointer| pressed.contains(pointer));
    // Cancel any active or pending hold when canvas presentation geometry changes
    // (aspect switch, logical resize, or render_scale change) so TouchHold never
    // retains stale presentation UVs or renders its indicator at an obsolete position.
    let current_geometry = canvas.as_deref().map(|c| {
        (
            c.logical_size(),
            c.render_size(),
            c.render_scale().to_bits(),
        )
    });
    if state.last_geometry.is_some() && state.last_geometry != current_geometry {
        if state.hold.is_some() || state.visual.is_some() {
            state.cancel(&mut actions);
            redraw.request();
        }
    }
    state.last_geometry = current_geometry;
    for sample in input.read() {
        if !matches!(sample.pointer, HirakuPointerId::Touch(_)) {
            continue;
        }
        match sample.phase {
            HirakuPointerPhase::Press => {
                state.pressed.insert(sample.pointer);
                state.cancel(&mut actions);
                if state.pressed.len() == 1
                    && !blocked
                    && sample.uv.is_finite()
                    && sample.uv.cmpge(Vec2::ZERO).all()
                    && sample.uv.cmple(Vec2::ONE).all()
                {
                    state.hold = Some(Hold {
                        pointer: sample.pointer,
                        uv: sample.uv,
                        started: now,
                        active: false,
                    });
                }
            }
            HirakuPointerPhase::Move => {
                if state.hold.as_ref().is_some_and(|hold| {
                    hold.pointer == sample.pointer
                        && (!sample.uv.is_finite() || sample.uv.distance(hold.uv) > MOTION_SLOP)
                }) {
                    state.cancel(&mut actions);
                }
            }
            HirakuPointerPhase::Reproject => {
                // Presentation geometry shifted underneath a stationary contact; cancel any
                // pending/active hold for this finger so TouchHold never renders at a stale UV.
                if state
                    .hold
                    .as_ref()
                    .is_some_and(|hold| hold.pointer == sample.pointer)
                {
                    state.cancel(&mut actions);
                    redraw.request();
                }
            }
            HirakuPointerPhase::Release | HirakuPointerPhase::Cancel => {
                state.pressed.remove(&sample.pointer);
                if state
                    .hold
                    .as_ref()
                    .is_some_and(|hold| hold.pointer == sample.pointer)
                {
                    state.cancel(&mut actions);
                }
            }
        }
    }
    if blocked {
        // A captured input surface cannot start a hold or release an existing finger.
        if forbidden || !state.hold.as_ref().is_some_and(|hold| hold.active) {
            state.cancel(&mut actions);
        }
        state.visual = None;
        return;
    }
    let Some(hold) = state.hold.as_ref() else {
        return;
    };
    let blocks_hold = |entity| {
        controls.get(entity).is_ok_and(|(node, button, input)| {
            button
                || input
                || node.overflow.x == OverflowAxis::Scroll
                || node.overflow.y == OverflowAxis::Scroll
        })
    };
    let control_hit = !hold.active && now > hold.started
        && hover
            .as_ref()
            .and_then(|hover| hover.0.get(&hold.pointer.picking_id()))
            .is_some_and(|hits| {
                hits.keys().any(|entity| {
                    blocks_hold(*entity) || parents.iter_ancestors(*entity).any(blocks_hold)
                })
            });
    if control_hit {
        state.cancel(&mut actions);
        redraw.request();
        return;
    }
    let (Some(canvas), Some(target)) = (canvas, target) else {
        state.cancel(&mut actions);
        return;
    };
    let progress = hold.progress(now);
    if now - hold.started >= DELAY + FILL && !hold.active {
        let pointer = hold.pointer;
        let uv = hold.uv;
        let Some(target) = RenderTarget::Image(bevy::camera::ImageRenderTarget {
            handle: target.0.clone(),
            scale_factor: canvas.render_scale(),
        })
        .normalize(None) else {
            return;
        };
        picking.write(PointerInput::new(
            pointer.picking_id(),
            Location {
                target,
                position: crate::input::ui_picking_position(uv, &canvas, camera_views.as_deref()),
            },
            PointerAction::Cancel,
        ));
        state.swallowed.insert(pointer);
        state.hold.as_mut().expect("hold exists").active = true;
        actions.write(HirakuActionInput(HirakuAction::FastForwardHeld(true)));
    }
    let hold = state.hold.as_ref().expect("hold exists");
    state.visual = progress.map(|progress| (hold.uv, progress, hold.active));
    redraw.request();
}

#[derive(Resource, Default)]
pub(crate) struct HoldVisual {
    entity: Option<Entity>,
    image: Option<Handle<Image>>,
    painted: Option<(f32, bool, f32)>,
}

pub(crate) fn clear_world(world: &mut World) {
    if let Some(mut hold) = world.get_resource_mut::<TouchHold>() {
        *hold = TouchHold::default();
    }
    let visual_entity = world
        .get_resource_mut::<HoldVisual>()
        .and_then(|mut visual| {
            let entity = visual.entity.take();
            *visual = HoldVisual::default();
            entity
        });
    if let Some(entity) = visual_entity
        && let Ok(entity_mut) = world.get_entity_mut(entity)
    {
        entity_mut.despawn();
    }
}

fn paint(progress: f32, active: bool, glow: f32) -> Vec<u8> {
    let mut pixels = vec![0; IMAGE_SIZE * IMAGE_SIZE * 4];
    for y in 0..IMAGE_SIZE {
        for x in 0..IMAGE_SIZE {
            let p =
                Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - Vec2::splat(IMAGE_SIZE as f32 / 2.0);
            let radius = p.length();
            let angle = p.x.atan2(-p.y).rem_euclid(std::f32::consts::TAU);
            let ring = (2.5 - (radius - 38.0).abs()).clamp(0.0, 1.0);
            let distance = (radius - 38.0).abs();
            let halo = if active {
                0.24 * glow
                    * (-0.5 * (distance / 3.6).powi(2)).exp()
                    * ((8.0 - distance) / 2.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let icon = active
                && [-14.0, 1.0].into_iter().any(|left| {
                    let local = p.x - left;
                    (0.0..=13.0).contains(&local) && p.y.abs() <= (13.0 - local) * 0.8
                });
            let alpha = if icon {
                1.0
            } else {
                ring * if angle <= progress * std::f32::consts::TAU {
                    1.0
                } else {
                    0.2
                }
            };
            let alpha = 1.0 - (1.0 - alpha) * (1.0 - halo);
            let offset = (y * IMAGE_SIZE + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[255, 255, 255, (alpha * 255.0) as u8]);
        }
    }
    pixels
}

fn pulse_scale(elapsed: f64) -> f32 {
    let phase = elapsed.rem_euclid(1.8) / 0.9;
    let progress = if phase <= 1.0 { phase } else { 2.0 - phase };
    1.0 - 0.12 * BREATH_CURVE.sample(progress as f32)
}

fn glow_strength(elapsed: f64) -> f32 {
    GLOW_CURVE.sample((elapsed / GLOW_FADE) as f32)
}

pub(crate) fn render(
    mut commands: Commands,
    state: Res<TouchHold>,
    time: Res<Time<Real>>,
    canvas: Option<Res<HirakuCanvas>>,
    camera_views: Option<Res<crate::render::camera::CameraState>>,
    cameras: Query<Entity, With<IsDefaultUiCamera>>,
    mut visual: ResMut<HoldVisual>,
    mut images: ResMut<Assets<Image>>,
    mut nodes: Query<(&mut Node, &mut Visibility, &mut UiTransform, &mut UiTargetCamera)>,
    mut redraw: crate::redraw::Redraw,
) {
    let (Some(canvas), Ok(camera)) = (canvas, cameras.single()) else {
        return;
    };
    let Some((uv, progress, active)) = state.visual else {
        if let Some(entity) = visual.entity
            && let Ok((_, mut visibility, _, _)) = nodes.get_mut(entity)
        {
            if *visibility != Visibility::Hidden {
                *visibility = Visibility::Hidden;
                redraw.request();
            }
        }
        return;
    };
    let elapsed = state.hold.as_ref().map_or(0.0, |hold| {
        (time.elapsed_secs_f64() - hold.started - DELAY - FILL).max(0.0)
    });
    let scale = if active {
        redraw.request();
        pulse_scale(elapsed)
    } else {
        1.0
    };
    let size = (canvas.picking_logical_size().y * 0.085).clamp(48.0, 128.0);
    let transform = UiTransform {
        scale: Vec2::splat(scale),
        ..default()
    };
    let glow = if active { glow_strength(elapsed) } else { 0.0 };
    if visual.painted != Some((progress, active, glow)) {
        let pixels = paint(progress, active, glow);
        if let Some(mut image) = visual
            .image
            .as_ref()
            .and_then(|handle| images.get_mut(handle))
        {
            image.data = Some(pixels);
        } else {
            visual.image = Some(images.add(Image::new(
                bevy::render::render_resource::Extent3d {
                    width: IMAGE_SIZE as u32,
                    height: IMAGE_SIZE as u32,
                    depth_or_array_layers: 1,
                },
                bevy::render::render_resource::TextureDimension::D2,
                pixels,
                bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
                bevy::asset::RenderAssetUsages::default(),
            )));
        }
        visual.painted = Some((progress, active, glow));
        redraw.request();
    }
    let pos = crate::input::ui_picking_position(uv, &canvas, camera_views.as_deref());
    let node = Node {
        position_type: PositionType::Absolute,
        width: Val::Px(size),
        height: Val::Px(size),
        left: Val::Px(pos.x - size / 2.0),
        top: Val::Px(pos.y - size / 2.0),
        ..default()
    };
    if let Some(entity) = visual.entity
        && let Ok((mut current, mut visibility, mut current_transform, mut target)) = nodes.get_mut(entity)
    {
        current.set_if_neq(node);
        if target.0 != camera { target.0 = camera; }
        current_transform.set_if_neq(transform);
        visibility.set_if_neq(Visibility::Visible);
    } else {
        visual.entity = Some(
            commands
                .spawn((
                    node,
                    transform,
                    ImageNode::new(visual.image.clone().expect("indicator image is allocated")),
                    UiTargetCamera(camera),
                    GlobalZIndex(i32::MAX - 1),
                    Pickable::IGNORE,
                    Visibility::Visible,
                ))
                .id(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<TouchHold>()
            .init_resource::<crate::ui::ScreenUiState>()
            .init_resource::<crate::scene::SceneChoiceState>()
            .init_resource::<crate::scene::PendingMovieWaits>()
            .init_resource::<crate::script::story::ScriptRuntimeState>()
            .init_resource::<crate::dependencies::ScriptDependencies>()
            .init_resource::<HirakuTextFocus>()
            .insert_resource(HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1920, 1080),
            ))
            .insert_resource(HirakuInputTarget(Handle::default()))
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuActionInput>()
            .add_message::<PointerInput>()
            .add_systems(Update, update);
        app
    }

    #[test]
    fn touch_systems_wait_for_deferred_scene_initialization() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<TouchHold>()
            .init_resource::<HoldVisual>()
            .init_resource::<Assets<Image>>()
            .init_resource::<crate::scene::PendingMovieWaits>()
            .init_resource::<crate::script::story::ScriptRuntimeState>()
            .init_resource::<crate::dependencies::ScriptDependencies>()
            .init_resource::<HirakuTextFocus>()
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuActionInput>()
            .add_message::<PointerInput>()
            .add_systems(First, update.run_if(crate::runtime_initialized))
            .add_systems(Update, render.run_if(crate::runtime_initialized));

        for _ in 0..3 {
            app.update();
        }
        assert!(!app.world().contains_resource::<crate::ui::ScreenUiState>());
        assert!(!app.world().contains_resource::<crate::scene::SceneChoiceState>());

        app.add_systems(
            Update,
            (|mut commands: Commands| {
                commands.init_resource::<crate::ui::ScreenUiState>();
                commands.init_resource::<crate::scene::SceneChoiceState>();
                commands.init_resource::<crate::scene::FrontendState>();
            })
            .run_if(not(resource_exists::<crate::scene::FrontendState>)),
        );
        app.update();
        app.insert_resource(HirakuCanvas::new(
            Handle::default(),
            UVec2::new(1920, 1080),
        ))
        .insert_resource(HirakuInputTarget(Handle::default()));
        sample(
            &mut app,
            HirakuPointerId::Touch(1),
            HirakuPointerPhase::Press,
            Vec2::splat(0.5),
        );
        advance(&mut app, 701);
        assert!(
            app.world()
                .resource::<TouchHold>()
                .hold
                .as_ref()
                .is_some_and(|hold| hold.active)
        );
    }

    fn sample(app: &mut App, pointer: HirakuPointerId, phase: HirakuPointerPhase, uv: Vec2) {
        app.world_mut()
            .write_message(HirakuPointerInput { pointer, uv, phase });
        app.update();
    }

    fn advance(app: &mut App, millis: u64) {
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(millis));
        app.update();
    }

    #[test]
    fn interrupt_fast_forward_does_not_disarm_pending_or_active_long_press() {
        let mut app = app();
        app.init_resource::<crate::scene::DialogueState>()
            .init_resource::<crate::state::SceneSharedState>()
            .init_resource::<crate::scene::playback::FastForward>()
            .add_message::<HirakuScrollInput>()
            .add_message::<crate::input::HirakuTextInput>()
            .add_systems(PostUpdate, crate::scene::playback::update_fast_forward);
        // Starting from latched fast-forward, pressing a finger cancels latched
        // skip (via InterruptFastForward / touch_press) without killing the hold.
        app.world_mut().write_message(HirakuActionInput(HirakuAction::ToggleFastForward));
        app.update();
        assert!(app.world().resource::<crate::scene::playback::FastForward>().is_interruptible());

        let finger = HirakuPointerId::Touch(1);
        sample(&mut app, finger, HirakuPointerPhase::Press, Vec2::splat(0.5));
        app.world_mut().write_message(HirakuActionInput(HirakuAction::InterruptFastForward));
        advance(&mut app, 100);
        assert!(!app.world().resource::<crate::scene::playback::FastForward>().is_interruptible());
        assert!(app.world().resource::<TouchHold>().hold.is_some());

        advance(&mut app, 701);
        assert!(app.world().resource::<crate::scene::playback::FastForward>().active);
        assert!(!app.world().resource::<crate::scene::playback::FastForward>().is_interruptible());

        // Subsequent InterruptFastForward does not stop an active hold.
        app.world_mut().write_message(HirakuActionInput(HirakuAction::InterruptFastForward));
        advance(&mut app, 50);
        assert!(app.world().resource::<crate::scene::playback::FastForward>().active);

        // Releasing the finger stops hold fast-forward.
        sample(&mut app, finger, HirakuPointerPhase::Release, Vec2::splat(0.5));
        assert!(!app.world().resource::<crate::scene::playback::FastForward>().active);
    }

    #[test]
    fn mouse_movement_multitouch_and_modals_do_not_activate() {
        let mut app = app();
        sample(
            &mut app,
            HirakuPointerId::Pointer(0),
            HirakuPointerPhase::Press,
            Vec2::splat(0.5),
        );
        advance(&mut app, 500);
        assert!(app.world().resource::<TouchHold>().hold.is_none());
        let pointer = HirakuPointerId::Touch(1);
        sample(
            &mut app,
            pointer,
            HirakuPointerPhase::Press,
            Vec2::splat(0.5),
        );
        sample(
            &mut app,
            pointer,
            HirakuPointerPhase::Move,
            Vec2::splat(0.6),
        );
        advance(&mut app, 500);
        assert!(app.world().resource::<TouchHold>().hold.is_none());
        sample(
            &mut app,
            pointer,
            HirakuPointerPhase::Release,
            Vec2::splat(0.6),
        );
        sample(
            &mut app,
            pointer,
            HirakuPointerPhase::Press,
            Vec2::splat(0.5),
        );
        sample(
            &mut app,
            HirakuPointerId::Touch(2),
            HirakuPointerPhase::Press,
            Vec2::splat(0.5),
        );
        advance(&mut app, 500);
        assert!(app.world().resource::<TouchHold>().hold.is_none());
        sample(
            &mut app,
            pointer,
            HirakuPointerPhase::Release,
            Vec2::splat(0.5),
        );
        sample(
            &mut app,
            HirakuPointerId::Touch(2),
            HirakuPointerPhase::Release,
            Vec2::splat(0.5),
        );
        app.world_mut()
            .resource_mut::<crate::ui::ScreenUiState>()
            .active_root = Some(app.world_mut().spawn_empty().id());
        sample(
            &mut app,
            pointer,
            HirakuPointerPhase::Press,
            Vec2::splat(0.5),
        );
        advance(&mut app, 500);
        assert!(app.world().resource::<TouchHold>().hold.is_none());
    }
    #[test]
    fn bloom_fades_in_without_a_rectangular_background() {
        let base = paint(1.0, true, 0.0);
        let partial = paint(1.0, true, glow_strength(GLOW_FADE / 2.0));
        let full = paint(1.0, true, 1.0);
        let halo = (48 * IMAGE_SIZE + 91) * 4 + 3;
        assert_eq!(base[halo], 0);
        assert!(partial[halo] > 0 && partial[halo] < full[halo]);
        for corner in [
            0,
            IMAGE_SIZE - 1,
            (IMAGE_SIZE - 1) * IMAGE_SIZE,
            IMAGE_SIZE * IMAGE_SIZE - 1,
        ] {
            assert_eq!(full[corner * 4 + 3], 0);
        }
        assert_eq!(full[(48 * IMAGE_SIZE + 48) * 4 + 3], 0);
        assert_eq!(paint(1.0, false, 1.0)[halo], 0);
    }

    #[test]
    fn ordinary_canvas_nodes_allow_hold_but_buttons_and_scrollers_do_not() {
        use bevy::picking::{backend::HitData, hover::HoverMap};
        for kind in 0..3 {
            let mut app = app();
            app.init_resource::<HoverMap>();
            let entity = match kind {
                0 => app.world_mut().spawn(Node::default()).id(),
                1 => app
                    .world_mut()
                    .spawn((Node::default(), bevy::ui_widgets::Button))
                    .id(),
                _ => app
                    .world_mut()
                    .spawn(Node {
                        overflow: Overflow::scroll_y(),
                        ..default()
                    })
                    .id(),
            };
            let pointer = HirakuPointerId::Touch(1);
            sample(
                &mut app,
                pointer,
                HirakuPointerPhase::Press,
                Vec2::splat(0.5),
            );
            app.world_mut()
                .resource_mut::<HoverMap>()
                .0
                .entry(pointer.picking_id())
                .or_default()
                .insert(entity, HitData::new(entity, 0.0, None, None));
            advance(&mut app, 701);
            assert_eq!(
                app.world().resource::<TouchHold>().consumed(pointer),
                kind == 0
            );
        }
    }

    #[test]
    fn canvas_geometry_change_cancels_active_and_pending_touch_hold() {
        let mut app = app();
        let pointer = HirakuPointerId::Touch(9);
        sample(&mut app, pointer, HirakuPointerPhase::Press, Vec2::new(0.125, 0.5));
        advance(&mut app, 750);
        assert!(app.world().resource::<TouchHold>().consumed(pointer));
        assert!(app.world().resource::<TouchHold>().visual.is_some());

        // Switching presentation geometry (e.g. 16:9 -> 4:3) cancels the hold cleanly
        // and emits FastForwardHeld(false) rather than keeping a stale UV.
        app.world_mut()
            .resource_mut::<Messages<HirakuActionInput>>()
            .clear();
        app.world_mut().resource_mut::<HirakuCanvas>().size = UVec2::new(1920, 1440);
        app.world_mut().resource_mut::<HirakuCanvas>().render_size = UVec2::new(1920, 1440);
        app.update();

        assert!(app.world().resource::<TouchHold>().hold.is_none());
        assert!(app.world().resource::<TouchHold>().visual.is_none());
        let actions: Vec<HirakuAction> = app
            .world_mut()
            .resource_mut::<Messages<HirakuActionInput>>()
            .drain()
            .map(|a| a.0)
            .collect();
        assert_eq!(actions, vec![HirakuAction::FastForwardHeld(false)]);
    }
}
