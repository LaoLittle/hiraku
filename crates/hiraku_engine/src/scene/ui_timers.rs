//! Mount-owned one-shot UI timers. Covered/pending modals pause, not expire.
use crate::ui::{OverlayUiState, ScreenUiState, UiCallback};
use bevy::prelude::*;

#[derive(Component)]
pub(crate) struct UiTimers(Vec<(Timer, UiCallback)>);

#[derive(Component)]
pub(crate) struct UiTimersPaused(pub(crate) bool);

#[derive(Component)]
pub(crate) struct UiUpdate(pub(crate) UiCallback);

#[derive(Component)]
pub(crate) struct UiAdvance(pub(crate) UiCallback);

#[derive(Component)]
pub(crate) struct UiBack(pub(crate) UiCallback);

pub(crate) fn actions(
    mut input: MessageReader<crate::input::HirakuActionInput>,
    screens: Res<ScreenUiState>,
    overlays: Res<OverlayUiState>,
    callbacks: Query<&UiAdvance>,
    back_callbacks: Query<&UiBack>,
    overlay_presentation: Query<(
        Option<&GlobalZIndex>,
        Option<&Node>,
        Option<&InheritedVisibility>,
    )>,
    focus: Option<Res<crate::input::HirakuTextFocus>>,
    mut output: MessageWriter<super::widgets::UiCallbackRequest>,
    mut redraw: crate::redraw::Redraw,
) {
    let mut requested = false;
    let mut back_requested = false;
    for event in input.read() {
        requested |= event.0 == crate::input::HirakuAction::NextDialogue;
        back_requested |= event.0 == crate::input::HirakuAction::Back;
    }
    if (!requested && !back_requested)
        || screens.is_transitioning()
        || screens.closing_root.is_some()
    {
        return;
    }
    let root = screens.active_root.or_else(|| {
        if !back_requested
            || !screens.stack.is_empty()
            || focus.as_ref().is_some_and(|f| f.0.is_some())
        {
            return None;
        }
        // Overlay names break equal-layer ties deterministically, including after restore.
        overlays
            .roots
            .iter()
            .filter_map(|(name, &root)| {
                if !back_callbacks.contains(root) {
                    return None;
                }
                let (layer, node, visible) = overlay_presentation.get(root).ok()?;
                if node.is_some_and(|node| node.display == Display::None)
                    || visible.is_some_and(|visible| !visible.get())
                {
                    return None;
                }
                Some(((layer.map_or(0, |layer| layer.0), name), root))
            })
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, root)| root)
    });
    let Some(root) = root else {
        return;
    };
    let callback = if back_requested {
        back_callbacks.get(root).ok().map(|callback| &callback.0)
    } else if focus.is_some_and(|focus| focus.0.is_some()) {
        None
    } else {
        callbacks.get(root).ok().map(|callback| &callback.0)
    };
    let Some(callback) = callback else { return };
    output.write(super::widgets::UiCallbackRequest {
        entity: root,
        root,
        callback: callback.clone(),
        arguments: Vec::new(),
        kind: super::widgets::UiCallbackKind::Input,
    });
    redraw.request();
}

#[derive(Component)]
pub(crate) struct UiPressCallback(pub(crate) UiCallback);

/// Picking owns pointer capture/cancellation. Observe its aggregate press state,
/// not clicks, so dragging out, cancelling a touch, or covering a modal releases
/// a held control. Keep transient state outside the recomposed node specification.
pub(crate) fn pressed_changes(
    screens: Res<ScreenUiState>,
    focus: Option<Res<super::focus::Selection>>,
    overlays: Res<OverlayUiState>,
    parents: Query<&ChildOf>,
    roots: Query<(), With<crate::ui::ScreenUiRoot>>,
    buttons: Query<(
        Entity,
        &bevy::picking::hover::PickingInteraction,
        &UiPressCallback,
        Option<&crate::ui::ScreenUiButton>,
        Option<&crate::ui::ScreenUiImageButton>,
    )>,
    mut previous: Local<std::collections::HashMap<Entity, (bool, bool)>>,
    mut output: MessageWriter<super::widgets::UiCallbackRequest>,
) {
    previous.retain(|entity, _| buttons.contains(*entity));
    for (entity, interaction, callback, button, image_button) in &buttons {
        let mut root = entity;
        while !roots.contains(root) {
            let Ok(parent) = parents.get(root) else { break };
            root = parent.parent();
        }
        let accepts_input = screens.accepts_input(root, &overlays);
        let permitted = accepts_input
            && button.is_none_or(|button| button.enabled)
            && image_button.is_none_or(|button| button.enabled);
        let physically_pressed = super::focus::interaction(focus.as_deref(), entity, *interaction)
            == bevy::picking::hover::PickingInteraction::Pressed;
        let (last, canceled_until_release) = previous.entry(entity).or_insert((false, false));
        if !physically_pressed { *canceled_until_release = false; }
        if !permitted && *last { *canceled_until_release = true; }
        // Uncovering a mount cannot turn its canceled pointer capture into a
        // new press. Picking must report a release before it can press again.
        let pressed = permitted && physically_pressed && !*canceled_until_release;
        if *last != pressed {
            *last = pressed;
            output.write(super::widgets::UiCallbackRequest {
                entity,
                root,
                callback: callback.0.clone(),
                arguments: vec![hiraku_script::Value::Bool(pressed)],
                kind: if pressed { super::widgets::UiCallbackKind::Input }
                    else { super::widgets::UiCallbackKind::Release },
            });
        }
    }
}

pub(crate) fn update(
    clock: UiClock,
    callbacks: Query<(Entity, &UiUpdate)>,
    mut output: MessageWriter<super::widgets::UiCallbackRequest>,
    mut redraw: crate::redraw::Redraw,
) {
    for (root, callback) in &callbacks {
        if clock.active_root(root) {
            redraw.request();
        }
        let delta = clock.delta(root);
        if !delta.is_zero() {
            let delta = hiraku_script::ScriptDuration::from_nanos(
                i64::try_from(delta.as_nanos()).expect("UI frame delta must fit Duration"),
            );
            output.write(super::widgets::UiCallbackRequest {
                entity: root,
                root,
                callback: callback.0.clone(),
                arguments: vec![hiraku_script::Value::Duration(delta)],
                kind: super::widgets::UiCallbackKind::Scheduled,
            });
        }
    }
}

/// UI animations and deadlines share the owning screen's pause policy. A modal
/// keeps its own clock running while screens beneath it remain frozen.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct UiClock<'w, 's> {
    time: Res<'w, Time>,
    screens: Option<Res<'w, ScreenUiState>>,
    overlays: Option<Res<'w, OverlayUiState>>,
    parents: Query<'w, 's, &'static ChildOf>,
    roots: Query<'w, 's, (), With<crate::ui::ScreenUiRoot>>,
    paused: Query<'w, 's, &'static UiTimersPaused>,
    dependencies: Option<Res<'w, crate::dependencies::ScriptDependencies>>,
    asset_server: Option<Res<'w, AssetServer>>,
    shaders: Option<Res<'w, Assets<Shader>>>,
    images: Option<Res<'w, Assets<Image>>>,
    image_dependencies: Query<'w, 's, &'static crate::render::ui_quad::UiImageAssets>,
    shader_dependencies: Query<'w, 's, &'static crate::render::ui_quad::UiShaderAssets>,
    track_dependencies: Query<'w, 's, &'static super::ui_tracks::UiTrackAssets>,
}

impl UiClock<'_, '_> {
    fn active_root(&self, root: Entity) -> bool {
        !self.paused.get(root).is_ok_and(|paused| paused.0)
            && match (&self.screens, &self.overlays) {
                (Some(screens), Some(overlays)) => screens.accepts_input(root, overlays),
                _ => true,
            }
    }

    pub(crate) fn delta(&self, mut entity: Entity) -> std::time::Duration {
        let (Some(screens), Some(overlays)) = (&self.screens, &self.overlays) else {
            return self.time.delta();
        };
        if self.dependencies.as_ref().is_some_and(|d| d.loading) {
            return std::time::Duration::ZERO;
        }
        loop {
            if self
                .track_dependencies
                .get(entity)
                .is_ok_and(|deps| deps.pending > 0)
            {
                return std::time::Duration::ZERO;
            }
            if let Ok(deps) = self.image_dependencies.get(entity) {
                // CPU-resident images count as ready (pre-existing policy); absent images
                // only settle on a genuine loader failure, never on a GPU-upload deadline
                // that would otherwise start while CPU loading is still underway.
                let image_ready_or_failed = |h: &Handle<Image>| {
                    if self.images.as_ref().is_some_and(|assets| assets.contains(h)) {
                        return true;
                    }
                    self.asset_server.as_ref().is_some_and(|server| {
                        matches!(
                            server.get_load_state(h.id()),
                            Some(bevy::asset::LoadState::Failed(_))
                        )
                    })
                };
                if !deps.0.iter().all(image_ready_or_failed) {
                    return std::time::Duration::ZERO;
                }
            }
            if let Ok(deps) = self.shader_dependencies.get(entity) {
                let shader_ready_or_failed = |h: &Handle<Shader>| {
                    if self.shaders.as_ref().is_some_and(|assets| assets.contains(h)) {
                        return true;
                    }
                    self.asset_server.as_ref().is_some_and(|server| {
                        matches!(
                            server.get_load_state(h.id()),
                            Some(bevy::asset::LoadState::Failed(_))
                        )
                    })
                };
                if !deps.0.iter().all(shader_ready_or_failed) {
                    return std::time::Duration::ZERO;
                }
            }
            if self.roots.contains(entity) || self.paused.contains(entity) {
                return if screens.accepts_input(entity, overlays)
                    && !self.paused.get(entity).is_ok_and(|p| p.0)
                {
                    self.time.delta()
                } else {
                    std::time::Duration::ZERO
                };
            }
            let Ok(parent) = self.parents.get(entity) else {
                return self.time.delta();
            };
            entity = parent.parent();
        }
    }
}

impl UiTimers {
    pub(super) fn new(timers: &[(hiraku_script::ScriptDuration, UiCallback)]) -> Self {
        Self(
            timers
                .iter()
                .map(|(duration, callback)| {
                    (
                        Timer::new(
                            std::time::Duration::from_nanos(
                                u64::try_from(duration.as_nanos()).expect("UI timers must be non-negative"),
                            ),
                            TimerMode::Once,
                        ),
                        callback.clone(),
                    )
                })
                .collect(),
        )
    }
}

pub(crate) fn tick(
    time: UiClock,
    screen: Res<ScreenUiState>,
    overlays: Res<OverlayUiState>,
    dependencies: Option<Res<crate::dependencies::ScriptDependencies>>,
    mut timers: Query<(Entity, &mut UiTimers, Option<&UiTimersPaused>)>,
    mut output: MessageWriter<super::widgets::UiCallbackRequest>,
    mut redraw: crate::redraw::Redraw,
) {
    if dependencies.is_some_and(|d| d.loading) {
        return;
    }
    for (root, mut timers, paused) in &mut timers {
        if paused.is_some_and(|paused| paused.0) {
            continue;
        }
        if !screen.accepts_input(root, &overlays) {
            continue;
        }
        timers.0.retain_mut(|(timer, callback)| {
            redraw.request();
            timer.tick(time.delta(root));
            if timer.is_finished() {
                output.write(super::widgets::UiCallbackRequest {
                    entity: root,
                    root,
                    callback: callback.clone(),
                    arguments: Vec::new(),
                    kind: super::widgets::UiCallbackKind::Scheduled,
                });
                false
            } else {
                true
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::StoredValue;
    use std::collections::BTreeMap;

    #[test]
    fn one_nanosecond_timer_is_not_rounded_to_zero() {
        let spec = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://exact_timer.hks",
            "box {}.after {}.time(0.000000001s)",
            crate::script::ui::UiContext::default(),
            &crate::texture::TextureCatalog::default(),
            &crate::glossary::TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        ).expect("exact UI timer");
        let mut timers = UiTimers::new(&spec.timers);
        let timer = &mut timers.0[0].0;
        assert_eq!(timer.duration(), std::time::Duration::from_nanos(1));
        timer.tick(std::time::Duration::ZERO);
        assert!(!timer.is_finished());
        timer.tick(std::time::Duration::from_nanos(1));
        assert!(timer.is_finished());
    }

    #[test]
    fn back_is_owned_by_the_top_modal_and_does_not_leak_through_transitions() {
        use crate::scene::widgets::UiCallbackRequest;
        use crate::input::{HirakuAction, HirakuActionInput};
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://alice.hks",
            "box {}.onBack { ui.close(()) }.onAdvance {}",
            crate::script::ui::UiContext::default(),
            &crate::texture::TextureCatalog::default(),
            &crate::glossary::TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect("back handler");
        let mut app = App::new();
        app.init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .add_message::<HirakuActionInput>()
            .add_message::<UiCallbackRequest>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, actions);
        let callback = screen.on_back.expect("back callback");
        let covered = app.world_mut().spawn(UiBack(callback.clone())).id();
        let top = app
            .world_mut()
            .spawn((
                UiBack(callback),
                UiAdvance(screen.on_advance.expect("advance")),
            ))
            .id();
        app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(top);
        let mut reader = bevy::ecs::message::MessageCursor::<UiCallbackRequest>::default();
        for action in [
            HirakuAction::Back,
            HirakuAction::Back,
            HirakuAction::NextDialogue,
        ] {
            app.world_mut().write_message(HirakuActionInput(action));
        }
        app.update();
        let requests = reader
            .read(app.world().resource::<Messages<UiCallbackRequest>>())
            .collect::<Vec<_>>();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].root, top);
        app.world_mut().resource_mut::<ScreenUiState>().closing_root = Some(top);
        app.world_mut()
            .write_message(HirakuActionInput(HirakuAction::Back));
        app.update();
        assert_eq!(
            reader
                .read(app.world().resource::<Messages<UiCallbackRequest>>())
                .count(),
            0
        );
        {
            let mut screens = app.world_mut().resource_mut::<ScreenUiState>();
            screens.closing_root = None;
            screens.active_root = Some(covered);
        }
        app.update();
        assert_eq!(
            reader
                .read(app.world().resource::<Messages<UiCallbackRequest>>())
                .count(),
            0
        );
        let unhandled = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(unhandled);
        app.world_mut()
            .write_message(HirakuActionInput(HirakuAction::Back));
        app.update();
        assert_eq!(
            reader
                .read(app.world().resource::<Messages<UiCallbackRequest>>())
                .count(),
            0
        );
        app.world_mut().resource_mut::<ScreenUiState>().pending_root =
            Some(crate::ui::PendingScreenRoot {
                entity: top,
                previous: None,
                wait_images: Vec::new(),
                ready_frames_remaining: 1,
                done: None,
            });
        app.world_mut()
            .write_message(HirakuActionInput(HirakuAction::Back));
        app.update();
        {
            let mut screens = app.world_mut().resource_mut::<ScreenUiState>();
            screens.pending_root = None;
            screens.active_root = Some(covered);
        }
        app.update();
        assert_eq!(
            reader
                .read(app.world().resource::<Messages<UiCallbackRequest>>())
                .count(),
            0
        );
    }

    #[test]
    fn pending_tracks_pause_the_mount_clock_until_attached() {
        #[derive(Resource, Default)]
        struct Elapsed(std::time::Duration);
        #[derive(Resource)]
        struct Root(Entity);
        fn sample(clock: UiClock, root: Res<Root>, mut elapsed: ResMut<Elapsed>) {
            elapsed.0 += clock.delta(root.0);
        }
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .init_resource::<Elapsed>()
            .add_systems(Update, sample);
        let root = app
            .world_mut()
            .spawn((
                crate::ui::ScreenUiRoot,
                crate::scene::ui_tracks::UiTrackAssets {
                    handles: vec![],
                    pending: 1,
                },
            ))
            .id();
        app.insert_resource(Root(root));
        app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);
        let delta = std::time::Duration::from_millis(16);
        app.world_mut().resource_mut::<Time>().advance_by(delta);
        app.update();
        assert_eq!(
            app.world().resource::<Elapsed>().0,
            std::time::Duration::ZERO
        );
        app.world_mut()
            .get_mut::<crate::scene::ui_tracks::UiTrackAssets>(root)
            .expect("track barrier")
            .pending = 0;
        app.update();
        assert_eq!(app.world().resource::<Elapsed>().0, delta);
    }

    fn callback_fixture() -> (UiCallback, UiCallback) {
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://alice.hks",
            r#"                box { button { text("Alice") }.onPressedChange { pressed: Bool -> } }
                    .onUpdate { delta: Duration -> }
            "#,
            crate::script::ui::UiContext::default(),
            &crate::texture::TextureCatalog::default(),
            &crate::glossary::TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect("callback screen");
        let crate::ui::ScreenNode::Button(button) = &screen.root_children()[0] else {
            panic!("button")
        };
        (
            *button.layout.on_pressed_change.clone().expect("press"),
            screen.on_update.expect("update"),
        )
    }

    #[test]
    fn frame_callbacks_use_mount_clock_and_request_redraw() {
        let (_, callback) = callback_fixture();
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .add_message::<crate::scene::widgets::UiCallbackRequest>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, update);
        let root = app
            .world_mut()
            .spawn((
                crate::ui::ScreenUiRoot,
                UiUpdate(callback),
                UiTimersPaused(false),
            ))
            .id();
        app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
        for (paused, expected) in [(false, 1), (true, 0), (false, 1)] {
            app.world_mut()
                .entity_mut(root)
                .insert(UiTimersPaused(paused));
            app.update();
            let messages: Vec<_> = app
                .world_mut()
                .resource_mut::<Messages<crate::scene::widgets::UiCallbackRequest>>()
                .drain()
                .collect();
            assert_eq!(messages.len(), expected);
            if expected != 0 {
                assert_eq!(messages[0].arguments, [hiraku_script::Value::Duration(
                    hiraku_script::ScriptDuration::from_nanos(100_000_000),
                )]);
            }
            assert_eq!(
                app.world_mut()
                    .resource_mut::<Messages<bevy::window::RequestRedraw>>()
                    .drain()
                    .count(),
                expected
            );
        }
        app.world_mut().resource_mut::<ScreenUiState>().active_root = None;
        app.update();
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<crate::scene::widgets::UiCallbackRequest>>()
                .drain()
                .count(),
            0
        );
    }

    #[test]
    fn timers_pause_under_modals_fire_once_and_die_with_the_mount() {
        let spec = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://timer.hks",
            r#"                @:context(modal: Modal<Unit, String>)
                global fn main() -> UiNode {
                    box { column { text("Alice") }.align(.center).justify(.center).rotation(15) }
                        .after { modal.closer.close("bob") }.time(1s)
                }
            "#,
            crate::script::ui::UiContext::default(),
            &crate::texture::TextureCatalog::default(),
            &crate::glossary::TermCatalog::default(),
            &[],
        )
        .expect("timer closure compiles without executing");
        assert_eq!(spec.timers.len(), 1);
        let crate::ui::ScreenNode::Column(column) = &spec.root_children()[0] else {
            panic!("column node")
        };
        assert_eq!(column.layout.rotation, 15.0);
        assert_eq!(column.layout.justify, Some(crate::ui::Justify::Center));
        assert_eq!(column.layout.align, Some(crate::ui::Align::Center));
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .add_message::<crate::scene::widgets::UiCallbackRequest>()
            .add_systems(Update, tick);
        let root = app.world_mut().spawn(UiTimers::new(&spec.timers)).id();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(600));
        app.update(); // Not the active screen: no elapsed time.
        assert_eq!(
            app.world().get::<UiTimers>(root).expect("timer").0[0]
                .0
                .elapsed_secs(),
            0.0
        );
        app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);
        app.update();
        assert!(
            !app.world()
                .get::<UiTimers>(root)
                .expect("timer")
                .0
                .is_empty()
        );
        app.world_mut()
            .entity_mut(root)
            .insert(UiTimersPaused(true));
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(
            app.world().get::<UiTimers>(root).expect("paused timer").0[0]
                .0
                .elapsed_secs(),
            0.6
        );
        app.world_mut()
            .entity_mut(root)
            .insert(UiTimersPaused(false));
        app.update();
        let mut cursor = bevy::ecs::message::MessageCursor::<
            crate::scene::widgets::UiCallbackRequest,
        >::default();
        assert_eq!(
            cursor
                .read(
                    app.world()
                        .resource::<Messages<crate::scene::widgets::UiCallbackRequest>>()
                )
                .count(),
            1
        );
        app.update();
        assert_eq!(
            cursor
                .read(
                    app.world()
                        .resource::<Messages<crate::scene::widgets::UiCallbackRequest>>()
                )
                .count(),
            0
        );
        app.world_mut().despawn(root);
        app.update();
    }
}
