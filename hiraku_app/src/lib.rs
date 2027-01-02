use bevy::input::mouse::MouseScrollUnit;
use bevy::{
    asset::{AssetMetaCheck, AssetPlugin},
    camera::{ScalingMode, visibility::RenderLayers},
    picking::pointer::PointerId,
    prelude::*,
    sprite::{SpritePickingCamera, SpritePickingMode, SpritePickingSettings},
    window::WindowPlugin,
    winit::WinitSettings,
};
use hiraku_engine::input::{HirakuPointerId, HirakuScrollInput, HirakuScrollUnit};
use hiraku_engine::{
    HirakuCanvas, HirakuPluginGroup, RuntimeLaunchConfig, configure_runtime_app,
    input::{HirakuAction, HirakuActionInput, HirakuPointerInput, HirakuPointerPhase},
};

const PRESENTATION_LAYER: usize = 31;

mod display;
mod gamepad;
pub mod launcher;
pub(crate) mod logging;
mod mouse_shortcuts;
mod platform;
mod shortcuts;
pub mod text_input;
mod touch;
mod touch_capability;
mod window_identity;

pub use window_identity::{DecodedWindowIcon, launch_config_for_cli_path};

#[derive(Component)]
struct CanvasPresentation;

#[derive(Component)]
struct CanvasBackdrop;

#[derive(Component)]
struct PresentationCamera;

/// Presents the fixed-resolution canvas in the primary window and forwards picked
/// mouse input and ordered touchscreen contacts to the engine's pointer boundary.
pub struct HirakuPresentationPlugin;

/// Wakes reactive window runners for asynchronous GPU pipeline work. Embeddings
/// with their own presentation can install this without Hiraku's canvas sprite.
pub struct HirakuRenderWakePlugin;

impl Plugin for HirakuRenderWakePlugin {
    fn build(&self, app: &mut App) {
        platform::redraw::register(app);
    }
}

/// Default host exit handler for standalone single-game executables: translates
/// [`hiraku_engine::HirakuExit`] into [`AppExit::Success`] when the app is not
/// running under [`launcher::HirakuLauncherPlugin`].
///
/// Commercial hosts that build a custom launcher or run SDK shutdown hooks around
/// [`HirakuPresentationPlugin`] can omit this plugin and observe
/// [`hiraku_engine::HirakuExit`] directly.
pub struct HirakuStandaloneExitPlugin;

impl Plugin for HirakuStandaloneExitPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<hiraku_engine::HirakuExit>()
            .add_message::<AppExit>();
        #[cfg(target_os = "android")]
        app.add_systems(
            Last,
            forward_hiraku_exit_to_app_exit
                .after(hiraku_engine::runtime_control::RuntimeExitSystems)
                .before(android_exit)
                .run_if(not_in_launcher_mode),
        );
        #[cfg(not(target_os = "android"))]
        app.add_systems(
            Last,
            forward_hiraku_exit_to_app_exit
                .after(hiraku_engine::runtime_control::RuntimeExitSystems)
                .run_if(not_in_launcher_mode),
        );
    }
}

fn not_in_launcher_mode(stage: Option<Res<launcher::AppStage>>) -> bool {
    stage.is_none()
}

fn forward_hiraku_exit_to_app_exit(
    mut requests: MessageReader<hiraku_engine::HirakuExit>,
    mut exit: MessageWriter<AppExit>,
) {
    if requests.read().count() > 0 {
        exit.write(AppExit::Success);
    }
}

impl Plugin for HirakuPresentationPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<HirakuRenderWakePlugin>() {
            app.add_plugins(HirakuRenderWakePlugin);
        }
        platform::exit::register(app);
        app.insert_resource(SpritePickingSettings {
            require_markers: true,
            picking_mode: SpritePickingMode::BoundingBox,
        })
        .add_plugins(text_input::HirakuTextInputPlugin)
        .init_resource::<display::DisplayHostState>()
        .init_resource::<window_identity::WindowIconState>()
        .init_resource::<shortcuts::CanvasMouse>()
        .init_resource::<hiraku_engine::input::shortcut::ClickModifiers>()
        .add_systems(Last, window_identity::sync_window_icon)
        .add_systems(First, shortcuts::flush.in_set(hiraku_engine::input::HirakuHostInput).run_if(launcher::in_game))
        .add_systems(PreUpdate, shortcuts::collect.after(bevy::input::InputSystems)
            .before(bridge_host_actions).before(bevy::picking::PickingSystems::Hover).run_if(launcher::in_game))
        .add_systems(Last, (shortcuts::reconcile_outside_release, shortcuts::wake).chain().run_if(launcher::in_game))
        .add_systems(Update, present_hiraku_canvas.run_if(launcher::in_game))
        .add_systems(
            Last,
            display::pointer
                .run_if(launcher::in_game)
                .run_if(resource_exists::<hiraku_engine::UserSettings>),
        )
        .add_systems(
            PreUpdate,
            touch_capability::update
                .run_if(launcher::in_game)
                .run_if(resource_exists::<hiraku_engine::UserSettings>),
        )
        .add_systems(First, touch::forward.in_set(hiraku_engine::input::HirakuHostInput).run_if(launcher::in_game))
        .add_systems(PreUpdate, (bridge_host_actions, bridge_device_presses)
            .chain().in_set(hiraku_engine::input::HirakuHostInput)
            .after(bevy::input::InputSystems)
            .run_if(launcher::in_game))
        .add_systems(
            Update,
            display::apply_preferences
                .run_if(launcher::in_game)
                .run_if(resource_exists::<hiraku_engine::UserSettings>),
        );

        #[cfg(target_os = "android")]
        app.add_systems(Last, android_exit.after(hiraku_engine::runtime_control::RuntimeExitSystems));
    }
}

pub fn run_app(config: RuntimeLaunchConfig) -> AppExit {
    build_app(config).run()
}

pub fn run_launcher() -> AppExit {
    build_launcher_app().run()
}

pub fn build_launcher_app() -> App {
    let config = RuntimeLaunchConfig {
        defer_hdp_load: true,
        window_title: "Hiraku".to_string(),
        ..RuntimeLaunchConfig::default()
    };
    let mut app = build_app(config);
    app.insert_resource(launcher::AppStage::Launcher);
    app.add_plugins(launcher::HirakuLauncherPlugin);
    app
}

pub fn build_app(mut config: RuntimeLaunchConfig) -> App {
    let initial_icon = if config.defer_hdp_load {
        None
    } else {
        window_identity::resolve_and_apply_launch_identity(&mut config)
    };
    let asset_root = config.asset_root.clone();
    let window_title = config.window_title.clone();
    let mut app = App::new();

    configure_runtime_app(&mut app, config);
    app.add_plugins(
        DefaultPlugins
            .set(logging::log_plugin())
            .set(AssetPlugin {
                file_path: asset_root,
                meta_check: AssetMetaCheck::Never,
                ..default()
            })
            .set(WindowPlugin {
                close_when_requested: false,
                exit_condition: bevy::window::ExitCondition::DontExit,
                primary_window: Some(Window {
                    title: window_title,
                    present_mode: bevy::window::PresentMode::AutoVsync,
                    ..default()
                }),
                ..default()
            }),
    )
    .insert_resource(WinitSettings::desktop_app())
    .insert_resource(window_identity::WindowIconState::with_initial(initial_icon));
    app.add_plugins(HirakuPluginGroup);
    app.insert_resource(hiraku_engine::runtime_control::RuntimeExitPolicy::NotifyHost);
    app.add_plugins(HirakuPresentationPlugin);
    app.add_plugins(HirakuStandaloneExitPlugin);

    app
}

/// Tears down `hiraku_app`'s game presentation entities, resets game-only
/// pointer/display host state, and restores primary window defaults for the launcher.
pub(crate) fn teardown_presentation(world: &mut World) {
    let entities: Vec<Entity> = world
        .query_filtered::<Entity, Or<(
            With<CanvasPresentation>,
            With<CanvasBackdrop>,
            With<PresentationCamera>,
        )>>()
        .iter(world)
        .collect();
    for entity in entities {
        if let Ok(entity_mut) = world.get_entity_mut(entity) {
            entity_mut.despawn();
        }
    }
    if let Some(mut mouse) = world.get_resource_mut::<shortcuts::CanvasMouse>() {
        *mouse = shortcuts::CanvasMouse::default();
    }
    if let Some(mut clicked) =
        world.get_resource_mut::<hiraku_engine::input::shortcut::ClickModifiers>()
    {
        *clicked = hiraku_engine::input::shortcut::ClickModifiers::default();
    }
    display::reset_window_for_launcher(world);
}

fn bridge_host_actions(
    keys: Res<ButtonInput<KeyCode>>,
    mut actions: MessageWriter<HirakuActionInput>,
    focus: Res<hiraku_engine::input::HirakuTextFocus>,
    navigation: Option<Res<hiraku_engine::input::HirakuKeyboardFocus>>,
    pacing: Option<Res<hiraku_engine::FastForward>>,
    mut confirm: Local<gamepad::ConfirmOwners>,
    mut controller: gamepad::ControllerInput,
    windows: Query<&Window>,
    mut was_fast_forward_held: Local<bool>,
) {
    let interruptible = pacing.as_deref().is_some_and(hiraku_engine::FastForward::is_interruptible);
    let ctrl = [KeyCode::ControlLeft, KeyCode::ControlRight];
    let window_focused = windows.iter().any(|window| window.focused);
    let may_hold = focus.0.is_none() && window_focused;
    let (trigger_held, trigger_down) = controller.skip_trigger();
    if *was_fast_forward_held && (!may_hold || !(keys.any_pressed(ctrl) || trigger_held)) {
        actions.write(HirakuActionInput(HirakuAction::FastForwardHeld(false)));
        *was_fast_forward_held = false;
    }
    if !*was_fast_forward_held && may_hold && (keys.any_just_pressed(ctrl) || trigger_down) && (keys.any_pressed(ctrl) || trigger_held) {
        actions.write(HirakuActionInput(HirakuAction::FastForwardHeld(true)));
        *was_fast_forward_held = true;
    }
    use hiraku_engine::input::FocusCommand;
    let confirm_keys = [KeyCode::Enter, KeyCode::NumpadEnter, KeyCode::Space];
    if !may_hold || !keys.any_pressed(confirm_keys) { confirm.keyboard(false, &mut actions); }
    controller.route(window_focused, focus.0.is_some(), hiraku_engine::input::shortcut::Modifiers::from_keys(&keys), &mut confirm, &mut actions);
    let modified = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight,
        KeyCode::AltLeft, KeyCode::AltRight, KeyCode::SuperLeft, KeyCode::SuperRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    if navigation.is_some() && window_focused && !modified && keys.just_pressed(KeyCode::Tab) {
        actions.write(HirakuActionInput(HirakuAction::Focus(
            if shift { FocusCommand::Previous } else { FocusCommand::Next })));
        return;
    }
    if focus.0.is_some() {
        if interruptible && keys.get_just_pressed().next().is_some() {
            actions.write(HirakuActionInput(HirakuAction::InterruptFastForward));
        }
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        actions.write(HirakuActionInput(HirakuAction::Back));
        return;
    }
    if navigation.is_some() {
        if !may_hold { return; }
        let command = if !modified && !shift {
            [(KeyCode::ArrowLeft, FocusCommand::Left), (KeyCode::ArrowRight, FocusCommand::Right),
             (KeyCode::ArrowUp, FocusCommand::Up), (KeyCode::ArrowDown, FocusCommand::Down)]
                .into_iter().find_map(|(key, direction)| keys.just_pressed(key).then_some(direction))
                .or_else(|| keys.any_just_pressed(confirm_keys).then_some(FocusCommand::Confirm))
        } else { None };
        if let Some(command) = command {
            if command == FocusCommand::Confirm { confirm.keyboard(true, &mut actions); }
            else { actions.write(HirakuActionInput(HirakuAction::Focus(command))); }
            return;
        }
    }
    let mut mapped = false;
    if navigation.is_none() && keys.any_just_pressed([KeyCode::Enter, KeyCode::Space]) {
        actions.write(HirakuActionInput(HirakuAction::NextDialogue));
        mapped = true;
    }
    for (key, index) in [
        (KeyCode::Digit1, 0),
        (KeyCode::Digit2, 1),
        (KeyCode::Digit3, 2),
        (KeyCode::Digit4, 3),
        (KeyCode::Digit5, 4),
        (KeyCode::Digit6, 5),
        (KeyCode::Digit7, 6),
        (KeyCode::Digit8, 7),
        (KeyCode::Digit9, 8),
        (KeyCode::Numpad1, 0),
        (KeyCode::Numpad2, 1),
        (KeyCode::Numpad3, 2),
        (KeyCode::Numpad4, 3),
        (KeyCode::Numpad5, 4),
        (KeyCode::Numpad6, 5),
        (KeyCode::Numpad7, 6),
        (KeyCode::Numpad8, 7),
        (KeyCode::Numpad9, 8),
    ] {
        if keys.just_pressed(key) {
            actions.write(HirakuActionInput(HirakuAction::Choice(index)));
            mapped = true;
        }
    }
    if interruptible && !mapped && keys.get_just_pressed().any(|key| !ctrl.contains(key)) {
        actions.write(HirakuActionInput(HirakuAction::InterruptFastForward));
    }
}

fn bridge_device_presses(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    shortcuts: hiraku_engine::input::shortcut::ShortcutRouter,
    mut wheels: MessageReader<bevy::input::mouse::MouseWheel>,
    touches: Res<Touches>,
    gamepads: Query<&Gamepad>,
    navigation: Option<Res<hiraku_engine::input::HirakuGamepadNavigation>>,
    pacing: Option<Res<hiraku_engine::FastForward>>,
    mut actions: MessageWriter<HirakuActionInput>,
) {
    let scrolled = wheels.read().fold(false, |moved, wheel| moved || wheel.x != 0.0 || wheel.y != 0.0);
    if !pacing.as_deref().is_some_and(hiraku_engine::FastForward::is_interruptible) {
        return;
    }
    use hiraku_engine::input::shortcut::{Modifiers, ShortcutKey};
    // A bound secondary click decides on release whether to stop skip or hide
    // the printer. Interrupting on press would perform BOTH actions.
    let interrupted = buttons.get_just_pressed().any(|button| {
        let key = match button {
            MouseButton::Right => ShortcutKey::MouseRight,
            MouseButton::Middle => ShortcutKey::MouseMiddle,
            _ => return true,
        };
        let mods = keys.as_deref().map(Modifiers::from_keys).unwrap_or_default();
        shortcuts.target(key, mods).is_none()
    });
    if scrolled || interrupted || touches.any_just_pressed()
        || gamepads.iter().any(|pad| pad.get_just_pressed().any(|&button| {
            // Preserve the legacy physical-press interruption policy unless
            // this project explicitly assigned controller skip controls.
            if !navigation.as_ref().is_some_and(|nav| nav.right_trigger_skips) { return true; }
            if button == GamepadButton::RightTrigger2 { return false; }
            let mods = keys.as_deref().map(Modifiers::from_keys).unwrap_or_default();
            shortcuts.target(ShortcutKey::Gamepad(button), mods).is_none()
        }))
    {
        actions.write(HirakuActionInput(HirakuAction::InterruptFastForward));
    }
}

fn host_pointer_id(id: PointerId) -> Option<HirakuPointerId> {
    match id {
        PointerId::Mouse => Some(HirakuPointerId::Pointer(0)),
        PointerId::Touch(id) => Some(HirakuPointerId::Touch(id)),
        PointerId::Custom(_) => None,
    }
}

fn canvas_uv(
    hit: &bevy::picking::backend::HitData,
    transform: &GlobalTransform,
    size: Vec2,
) -> Option<Vec2> {
    let local = transform.affine().inverse().transform_point3(hit.position?);
    let uv = Vec2::new(local.x / size.x + 0.5, 0.5 - local.y / size.y);
    (uv.cmpge(Vec2::ZERO).all() && uv.cmple(Vec2::ONE).all()).then_some(uv)
}

fn forward_pointer(
    pointer_id: PointerId,
    target: Entity,
    hit: &bevy::picking::backend::HitData,
    phase: HirakuPointerPhase,
    targets: &Query<(&GlobalTransform, Option<&Sprite>), With<CanvasPresentation>>,
    canvas: &Option<Res<HirakuCanvas>>,
    output: &mut shortcuts::CanvasMouse,
) -> bool {
    // Physical touches are forwarded from ordered window events, not hit-test observations.
    if matches!(pointer_id, PointerId::Touch(_)) { return false; }
    let (Some(pointer), Some(canvas), Ok((transform, sprite))) = (
        host_pointer_id(pointer_id),
        canvas.as_ref(),
        targets.get(target),
    ) else {
        return false;
    };
    let sprite_size = sprite
        .and_then(|s| s.custom_size)
        .unwrap_or_else(|| canvas.logical_size().as_vec2());
    let Some(uv) = canvas_uv(hit, transform, sprite_size) else {
        return false;
    };
    output.write(HirakuPointerInput { pointer, uv, phase });
    true
}

fn forward_canvas_move(
    mut event: On<PointerMove>,
    targets: Query<(&GlobalTransform, Option<&Sprite>), With<CanvasPresentation>>,
    canvas: Option<Res<HirakuCanvas>>,
    mut output: ResMut<shortcuts::CanvasMouse>,
) {
    if forward_pointer(
        event.pointer.id,
        event.event_target(),
        &event.hit,
        HirakuPointerPhase::Move,
        &targets,
        &canvas,
        &mut output,
    ) {
        event.propagate(false);
    }
}

fn forward_canvas_press(
    mut event: On<PointerPress>,
    targets: Query<(&GlobalTransform, Option<&Sprite>), With<CanvasPresentation>>,
    canvas: Option<Res<HirakuCanvas>>,
    mut output: ResMut<shortcuts::CanvasMouse>,
) {
    if event.button == PointerButton::Primary
        && forward_pointer(
            event.pointer.id,
            event.event_target(),
            &event.hit,
            HirakuPointerPhase::Press,
            &targets,
            &canvas,
            &mut output,
        )
    {
        event.propagate(false);
    }
}

fn forward_canvas_release(
    mut event: On<PointerRelease>,
    targets: Query<(&GlobalTransform, Option<&Sprite>), With<CanvasPresentation>>,
    canvas: Option<Res<HirakuCanvas>>,
    mut output: ResMut<shortcuts::CanvasMouse>,
) {
    if event.button == PointerButton::Primary
        && forward_pointer(
            event.pointer.id,
            event.event_target(),
            &event.hit,
            HirakuPointerPhase::Release,
            &targets,
            &canvas,
            &mut output,
        )
    {
        event.propagate(false);
    }
}

fn forward_canvas_scroll(
    mut event: On<PointerScroll>,
    targets: Query<(&GlobalTransform, Option<&Sprite>), With<CanvasPresentation>>,
    canvas: Option<Res<HirakuCanvas>>,
    mut output: MessageWriter<HirakuScrollInput>,
    mut shortcuts: mouse_shortcuts::WheelShortcuts,
    mut commands: Commands,
) {
    let (Some(pointer), Some(canvas), Ok((transform, sprite))) = (
        host_pointer_id(event.pointer.id),
        canvas.as_ref(),
        targets.get(event.event_target()),
    ) else {
        return;
    };
    let sprite_size = sprite
        .and_then(|s| s.custom_size)
        .unwrap_or_else(|| canvas.logical_size().as_vec2());
    let Some(uv) = canvas_uv(&event.hit, transform, sprite_size) else {
        return;
    };
    if event.pointer.id == PointerId::Mouse && shortcuts.handle(&event, &mut commands) {
        event.propagate(false);
        return;
    }
    output.write(HirakuScrollInput {
        pointer,
        uv,
        delta: Vec2::new(event.x, event.y),
        unit: match event.unit {
            MouseScrollUnit::Line => HirakuScrollUnit::Line,
            MouseScrollUnit::Pixel => HirakuScrollUnit::Pixel,
        },
    });
    event.propagate(false);
}

fn forward_canvas_cancel(
    mut event: On<PointerCancel>,
    targets: Query<(&GlobalTransform, Option<&Sprite>), With<CanvasPresentation>>,
    canvas: Option<Res<HirakuCanvas>>,
    mut output: ResMut<shortcuts::CanvasMouse>,
) {
    if forward_pointer(
        event.pointer.id,
        event.event_target(),
        &event.hit,
        HirakuPointerPhase::Cancel,
        &targets,
        &canvas,
        &mut output,
    ) {
        event.propagate(false);
    }
}

fn forward_canvas_out(
    event: On<PointerOut>,
    canvas: Option<Res<HirakuCanvas>>,
    buttons: Option<Res<ButtonInput<MouseButton>>>,
    mut output: ResMut<shortcuts::CanvasMouse>,
) {
    if matches!(event.pointer.id, PointerId::Touch(_)) {
        return;
    }
    if buttons.is_some_and(|b| b.pressed(MouseButton::Left)) {
        return;
    }
    let (Some(pointer), Some(_canvas)) = (host_pointer_id(event.pointer.id), canvas.as_ref()) else {
        return;
    };
    output.write(HirakuPointerInput {
        pointer,
        uv: Vec2::splat(-1.0),
        phase: HirakuPointerPhase::Cancel,
    });
}


fn backdrop_transform(canvas_size: UVec2) -> Transform {
    let extent = canvas_size.as_vec2().max(Vec2::ONE) * 32.0;
    Transform::from_xyz(0.0, 0.0, -1.0).with_scale(Vec3::new(extent.x, extent.y, 1.0))
}

fn present_hiraku_canvas(
    mut commands: Commands,
    canvas: Option<Res<HirakuCanvas>>,
    mut presentation: Query<&mut Sprite, With<CanvasPresentation>>,
    mut backdrops: Query<&mut Transform, With<CanvasBackdrop>>,
    mut cameras: Query<&mut Projection, With<PresentationCamera>>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<ColorMaterial>>>,
    mut redraw: Option<MessageWriter<bevy::window::RequestRedraw>>,
) {
    let Some(canvas) = canvas else { return };
    let logical_size = canvas.logical_size();
    if !presentation.is_empty() {
        if canvas.is_changed() {
            if let Ok(mut sprite) = presentation.single_mut() {
                if sprite.image != canvas.image {
                    sprite.image = canvas.image.clone();
                }
                let desired_size = Some(logical_size.as_vec2());
                if sprite.custom_size != desired_size {
                    sprite.custom_size = desired_size;
                }
            }
            if let Ok(mut lens) = cameras.single_mut()
                && let Projection::Orthographic(ortho) = lens.as_mut()
            {
                ortho.scaling_mode = ScalingMode::AutoMin {
                    min_width: logical_size.x as f32,
                    min_height: logical_size.y as f32,
                };
            }
            if let Ok(mut transform) = backdrops.single_mut() {
                *transform = backdrop_transform(logical_size);
            }
            if let Some(redraw) = redraw.as_mut() {
                redraw.write(bevy::window::RequestRedraw);
            }
        }
        return;
    }
    let layer = RenderLayers::layer(PRESENTATION_LAYER);
    // Opaque full-viewport black backdrop in `Opaque2d` ensures every tile—including
    // letterbox/pillarbox regions—receives real fragment writes, avoiding Android TBDR
    // empty clear-pass tile residue alongside `Msaa::Off`.
    if let (Some(mut meshes), Some(mut materials)) = (meshes, materials) {
        commands.spawn((
            CanvasBackdrop,
            Mesh2d(meshes.add(Rectangle::new(1.0, 1.0))),
            MeshMaterial2d(materials.add(ColorMaterial {
                color: Color::BLACK,
                alpha_mode: bevy::sprite_render::AlphaMode2d::Opaque,
                ..default()
            })),
            backdrop_transform(logical_size),
            bevy::camera::visibility::NoFrustumCulling,
            Pickable::IGNORE,
            layer.clone(),
        ));
    }
    let surface = commands
        .spawn((
            CanvasPresentation,
            mouse_shortcuts::Captures::default(),
            Sprite {
                image: canvas.image.clone(),
                custom_size: Some(logical_size.as_vec2()),
                ..default()
            },
            Pickable::default(),
            layer.clone(),
        ))
        .id();
    commands
        .entity(surface)
        .observe(mouse_shortcuts::press)
        .observe(mouse_shortcuts::motion)
        .observe(mouse_shortcuts::release)
        .observe(mouse_shortcuts::leave)
        .observe(mouse_shortcuts::cancel)
        .observe(forward_canvas_move)
        .observe(forward_canvas_press)
        .observe(forward_canvas_release)
        .observe(forward_canvas_cancel)
        .observe(forward_canvas_out)
        .observe(forward_canvas_scroll);
    commands.spawn((
        PresentationCamera,
        SpritePickingCamera,
        Camera2d,
        Msaa::Off,
        Camera {
            order: 0,
            // Letterbox/pillarbox tiles must start from an explicit opaque
            // black clear rather than the shared default clear color.
            clear_color: ClearColorConfig::Custom(Color::BLACK),
            ..default()
        },
        Projection::Orthographic(OrthographicProjection {
            scaling_mode: ScalingMode::AutoMin {
                min_width: logical_size.x as f32,
                min_height: logical_size.y as f32,
            },
            ..OrthographicProjection::default_2d()
        }),
        layer,
    ));
    if let Some(redraw) = redraw.as_mut() {
        redraw.write(bevy::window::RequestRedraw);
    }
}

#[cfg(target_os = "android")]
fn android_exit(mut exit_reader: MessageReader<AppExit>) {
    if let Some(exit) = exit_reader.read().cloned()
        .reduce(|previous, next| if previous.is_error() { previous } else { next })
    {
        let code = match exit { AppExit::Success => 0, AppExit::Error(code) => i32::from(code.get()) };
        std::process::exit(code);
    }
}

#[cfg(target_os = "android")]
#[bevy_main]
pub fn main() {
    let mut app = build_launcher_app();

    app.insert_resource(bevy::winit::WinitSettings::mobile());

    app.run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_switch_confirm_sources_emit_one_press_and_one_release() {
        use bevy::input::{ButtonState, gamepad::GamepadButtonStateChangedEvent};
        use hiraku_engine::input::{FocusCommand, HirakuGamepadNavigation, HirakuTextFocus};
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>().init_resource::<HirakuTextFocus>()
            .insert_resource(HirakuGamepadNavigation { nintendo_confirm_east: true, left_trigger_confirms: true, ..default() })
            .add_message::<GamepadButtonStateChangedEvent>().add_message::<HirakuActionInput>()
            .add_systems(Update, bridge_host_actions);
        app.world_mut().spawn(Window { focused: true, ..default() });
        let pad = app.world_mut().spawn((Gamepad::default(), Name::new("Nintendo Switch Pro Controller"))).id();
        let mut reader = bevy::ecs::message::MessageCursor::<HirakuActionInput>::default();
        let mut send = |button, state| {
            app.world_mut().write_message(GamepadButtonStateChangedEvent::new(pad, button, state));
            app.update();
            reader.read(app.world().resource::<Messages<HirakuActionInput>>()).map(|e| e.0).collect::<Vec<_>>()
        };
        use ButtonState::{Pressed, Released};
        assert_eq!(send(GamepadButton::East, Pressed), [HirakuAction::Focus(FocusCommand::Confirm)]);
        assert!(send(GamepadButton::LeftTrigger2, Pressed).is_empty());
        assert!(send(GamepadButton::East, Released).is_empty());
        assert_eq!(send(GamepadButton::LeftTrigger2, Released), [HirakuAction::Focus(FocusCommand::Release)]);
        assert_eq!(send(GamepadButton::South, Pressed), [HirakuAction::Back]);
    }

    #[test]
    fn escape_forwards_only_back_and_leaves_text_cancel_to_the_editor() {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<hiraku_engine::input::HirakuTextFocus>()
            .add_message::<HirakuActionInput>()
            .add_systems(Update, bridge_host_actions);
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::Escape);
            keys.press(KeyCode::Enter);
        }
        app.update();
        let mut reader = bevy::ecs::message::MessageCursor::<HirakuActionInput>::default();
        let actions = reader.read(app.world().resource::<Messages<HirakuActionInput>>())
            .map(|event| event.0).collect::<Vec<_>>();
        assert_eq!(actions, vec![HirakuAction::Back]);
        let field = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<hiraku_engine::input::HirakuTextFocus>().0 = Some(field);
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.reset_all();
        keys.press(KeyCode::Escape);
        app.update();
        assert_eq!(
            reader.read(app.world().resource::<Messages<HirakuActionInput>>())
                .map(|event| event.0).collect::<Vec<_>>(),
            Vec::<HirakuAction>::new(),
        );
    }

    #[test]
    fn ctrl_hold_ignores_unmapped_keys_when_not_interruptible_and_does_not_rearm_on_focus_return() {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<hiraku_engine::input::HirakuTextFocus>()
            .init_resource::<hiraku_engine::FastForward>()
            .add_message::<HirakuActionInput>()
            .add_systems(PreUpdate, bridge_host_actions);
        let window = app.world_mut().spawn(Window { focused: true, ..default() }).id();
        let mut reader = bevy::ecs::message::MessageCursor::<HirakuActionInput>::default();
        let mut frame = |app: &mut App| {
            app.update();
            app.world_mut().resource_mut::<ButtonInput<KeyCode>>().clear();
            reader.read(app.world().resource::<Messages<HirakuActionInput>>())
                .map(|event| event.0).collect::<Vec<_>>()
        };
        app.world_mut().resource_mut::<ButtonInput<KeyCode>>().press(KeyCode::ControlLeft);
        assert_eq!(frame(&mut app), [HirakuAction::FastForwardHeld(true)]);
        app.world_mut().resource_mut::<ButtonInput<KeyCode>>().press(KeyCode::KeyQ);
        assert!(frame(&mut app).is_empty(), "unrelated keys do not emit InterruptFastForward outside latched skip");
        app.world_mut().resource_mut::<hiraku_engine::input::HirakuTextFocus>().0 = Some(window);
        assert_eq!(frame(&mut app), [HirakuAction::FastForwardHeld(false)]);
        app.world_mut().resource_mut::<hiraku_engine::input::HirakuTextFocus>().0 = None;
        assert!(frame(&mut app).is_empty());
        app.world_mut().resource_mut::<ButtonInput<KeyCode>>().release(KeyCode::ControlLeft);
        assert!(frame(&mut app).is_empty());
        app.world_mut().resource_mut::<ButtonInput<KeyCode>>().press(KeyCode::ControlRight);
        assert_eq!(frame(&mut app), [HirakuAction::FastForwardHeld(true)]);
    }

    #[test]
    fn device_presses_do_not_emit_interrupt_outside_latched_fast_forward() {
        let mut app = App::new();
        app.init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Touches>()
            .init_resource::<hiraku_engine::FastForward>()
            .add_message::<bevy::input::touch::TouchInput>()
            .add_message::<bevy::input::mouse::MouseWheel>()
            .add_message::<HirakuActionInput>()
            .add_systems(
                PreUpdate,
                (bevy::input::touch::touch_screen_input_system, bridge_device_presses).chain(),
            );
        let mut reader = bevy::ecs::message::MessageCursor::<HirakuActionInput>::default();
        app.world_mut().resource_mut::<ButtonInput<MouseButton>>().press(MouseButton::Left);
        app.world_mut().write_message(bevy::input::touch::TouchInput {
            phase: bevy::input::touch::TouchPhase::Started,
            position: Vec2::new(100.0, 100.0),
            window: Entity::PLACEHOLDER,
            force: None,
            id: 1,
        });
        app.update();
        assert!(app.world().resource::<Touches>().any_just_pressed());
        let emitted: Vec<_> = reader
            .read(app.world().resource::<Messages<HirakuActionInput>>())
            .map(|event| event.0)
            .collect();
        assert!(emitted.is_empty(), "expected no InterruptFastForward when not in latched skip, got {emitted:?}");
    }

    use bevy::{
        camera::NormalizedRenderTarget,
        picking::{backend::HitData, pointer::Location},
    };

    #[test]
    fn picking_does_not_duplicate_raw_window_touches() {
        let mut app = App::new();
        app.insert_resource(HirakuCanvas::new(
            Handle::default(),
            UVec2::new(800, 600),
        ))
        .init_resource::<shortcuts::CanvasMouse>();
        let surface = app
            .world_mut()
            .spawn((CanvasPresentation, GlobalTransform::IDENTITY))
            .observe(forward_canvas_move)
            .observe(forward_canvas_cancel)
            .id();
        let location = Location {
            target: NormalizedRenderTarget::None {
                width: 800,
                height: 600,
            },
            position: Vec2::ZERO,
        };
        let hit = HitData {
            camera: surface,
            depth: 0.0,
            position: Some(Vec3::new(200.0, 150.0, 0.0)),
            normal: None,
            extra: None,
        };
        for id in [0, u64::MAX] {
            app.world_mut().trigger(PointerMove {
                entity: surface,
                pointer: Pointer::new(PointerId::Touch(id), location.clone()),
                hit: hit.clone(),
                delta: Vec2::new(1.0, 2.0),
            });
            app.world_mut().trigger(PointerCancel {
                entity: surface,
                pointer: Pointer::new(PointerId::Touch(id), location.clone()),
                hit: hit.clone(),
            });
        }
        assert!(app.world().resource::<shortcuts::CanvasMouse>().is_empty());
    }

    #[test]
    fn canvas_scroll_observer_forwards_physical_input_but_not_virtual_input() {
        let mut app = App::new();
        app.insert_resource(HirakuCanvas::new(
            Handle::default(),
            UVec2::new(800, 600),
        ))
        .add_message::<HirakuScrollInput>();
        let surface = app
            .world_mut()
            .spawn((CanvasPresentation, GlobalTransform::IDENTITY))
            .observe(forward_canvas_scroll)
            .id();
        for pointer in [PointerId::Mouse, PointerId::Touch(3)] {
            app.world_mut().trigger(PointerScroll {
                entity: surface,
                pointer: Pointer::new(
                    pointer,
                    Location {
                        target: NormalizedRenderTarget::None {
                            width: 800,
                            height: 600,
                        },
                        position: Vec2::ZERO,
                    },
                ),
                unit: MouseScrollUnit::Line,
                x: 0.0,
                y: -2.0,
                hit: HitData {
                    camera: surface,
                    depth: 0.0,
                    position: Some(Vec3::ZERO),
                    normal: None,
                    extra: None,
                },
                phase: bevy::input::touch::TouchPhase::Moved,
            });
        }
        let forwarded = app
            .world_mut()
            .resource_mut::<Messages<HirakuScrollInput>>()
            .drain()
            .collect::<Vec<_>>();
        assert_eq!(forwarded.len(), 2);
        assert_eq!(forwarded[0].pointer, HirakuPointerId::Pointer(0));
        assert_eq!(forwarded[1].pointer, HirakuPointerId::Touch(3));
        for event in forwarded {
            assert_eq!(event.uv, Vec2::splat(0.5));
            assert_eq!(event.delta, Vec2::new(0.0, -2.0));
            assert_eq!(event.unit, HirakuScrollUnit::Line);
        }
        // Custom pointers belong to the embedded canvas and must not be
        // reflected back into the host-to-engine bridge.
        assert_eq!(host_pointer_id(PointerId::Custom(Default::default())), None);
    }

    #[test]
    fn presentation_camera_uses_msaa_off_and_opaque_black_backdrop() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<ColorMaterial>>()
            .insert_resource(HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1920, 1080),
            ))
            .add_systems(Update, present_hiraku_canvas);

        app.update();

        let (msaa, cam_layer, camera) = app
            .world_mut()
            .query_filtered::<(&Msaa, &RenderLayers, &Camera), With<PresentationCamera>>()
            .single(app.world())
            .expect("presentation camera");
        assert_eq!(*msaa, Msaa::Off);
        assert!(matches!(
            camera.clear_color,
            ClearColorConfig::Custom(color) if color == Color::BLACK
        ));
        assert_eq!(*cam_layer, RenderLayers::layer(PRESENTATION_LAYER));

        let (mat_handle, pickable, backdrop_layer, transform) = app
            .world_mut()
            .query_filtered::<(
                &MeshMaterial2d<ColorMaterial>,
                &Pickable,
                &RenderLayers,
                &Transform,
            ), With<CanvasBackdrop>>()
            .single(app.world())
            .expect("opaque black backdrop");
        let material = app
            .world()
            .resource::<Assets<ColorMaterial>>()
            .get(&mat_handle.0)
            .expect("backdrop material");
        assert_eq!(material.color, Color::BLACK);
        assert_eq!(material.alpha_mode, bevy::sprite_render::AlphaMode2d::Opaque);
        assert_eq!(*pickable, Pickable::IGNORE);
        assert_eq!(*backdrop_layer, RenderLayers::layer(PRESENTATION_LAYER));
        assert!(transform.translation.z < 0.0);
        assert!(transform.scale.x >= 1920.0 * 32.0);
        assert!(transform.scale.y >= 1080.0 * 32.0);
    }

    #[test]
    fn canvas_presentation_preserves_unmodulated_srgb_view_across_blend_spaces() {
        for space in hiraku_engine::BlendSpace::ALL {
            let mut app = App::new();
            app.init_resource::<Assets<Image>>()
                .init_resource::<Assets<Mesh>>()
                .init_resource::<Assets<ColorMaterial>>()
                .insert_resource(space)
                .add_systems(Update, present_hiraku_canvas);

            let canvas_image = app
                .world_mut()
                .resource_mut::<Assets<Image>>()
                .add(bevy::image::Image::new_target_texture(
                    1280,
                    720,
                    bevy::render::render_resource::TextureFormat::Rgba8Unorm,
                    Some(bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb),
                ));
            app.insert_resource(HirakuCanvas::new(
                canvas_image.clone(),
                UVec2::new(1280, 720),
            ));

            app.update();

            let img = app
                .world()
                .resource::<Assets<Image>>()
                .get(&canvas_image)
                .expect("canvas image");
            assert_eq!(
                img.texture_view_descriptor.as_ref().and_then(|v| v.format),
                Some(bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb),
                "HirakuCanvas view format must stay Rgba8UnormSrgb in {space:?} so PresentationCamera never double-gammas"
            );

            let (sprite, layer) = app
                .world_mut()
                .query_filtered::<(&Sprite, &RenderLayers), With<CanvasPresentation>>()
                .single(app.world())
                .expect("canvas presentation sprite");
            assert_eq!(sprite.image, canvas_image);
            assert_eq!(sprite.color, Color::WHITE);
            assert_eq!(*layer, RenderLayers::layer(PRESENTATION_LAYER));
        }
    }

    #[test]
    fn standalone_hiraku_exit_forwards_to_app_exit() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, HirakuStandaloneExitPlugin));

        app.world_mut().write_message(hiraku_engine::HirakuExit);
        app.update();

        let exits: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<AppExit>>()
            .drain()
            .collect();
        assert_eq!(exits, vec![AppExit::Success]);
    }

    #[test]
    fn presentation_plugin_leaves_hiraku_exit_to_custom_host_while_window_close_exits() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::window::WindowPlugin {
                close_when_requested: false,
                exit_condition: bevy::window::ExitCondition::DontExit,
                ..default()
            },
            bevy::input::InputPlugin,
            HirakuPresentationPlugin,
        ))
        .add_message::<hiraku_engine::HirakuExit>()
        .add_message::<HirakuPointerInput>()
        .add_message::<HirakuScrollInput>()
        .add_message::<HirakuActionInput>()
        .add_message::<hiraku_engine::input::HirakuTextInput>()
        .init_resource::<hiraku_engine::input::HirakuTextFocus>();

        // Custom commercial hosts omitting HirakuStandaloneExitPlugin must own HirakuExit.
        app.world_mut().write_message(hiraku_engine::HirakuExit);
        app.update();
        assert!(
            app.world().resource::<Messages<AppExit>>().is_empty(),
            "HirakuPresentationPlugin must not unilaterally emit AppExit on HirakuExit"
        );

        // OS window close must still emit AppExit::Success.
        let primary = app
            .world_mut()
            .query_filtered::<Entity, With<bevy::window::PrimaryWindow>>()
            .single(app.world())
            .expect("primary window");
        app.world_mut()
            .write_message(bevy::window::WindowCloseRequested { window: primary });
        app.update();
        let exits: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<AppExit>>()
            .drain()
            .collect();
        assert_eq!(exits, vec![AppExit::Success]);
    }

    #[test]
    fn presentation_is_gated_in_launcher_and_respawns_cleanly_after_teardown() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<ColorMaterial>>()
            .init_resource::<display::DisplayHostState>()
            .init_resource::<shortcuts::CanvasMouse>()
            .init_resource::<hiraku_engine::input::shortcut::ClickModifiers>()
            .insert_resource(launcher::AppStage::Launcher)
            .insert_resource(HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1280, 720),
            ))
            .add_systems(Update, present_hiraku_canvas.run_if(launcher::in_game));

        app.update();
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<PresentationCamera>>()
                .iter(app.world())
                .count(),
            0,
            "PresentationCamera must not spawn while in AppStage::Launcher"
        );

        app.insert_resource(launcher::AppStage::Game);
        app.update();
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<PresentationCamera>>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<CanvasPresentation>>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<CanvasBackdrop>>()
                .iter(app.world())
                .count(),
            1
        );

        teardown_presentation(app.world_mut());
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, Or<(
                    With<PresentationCamera>,
                    With<CanvasPresentation>,
                    With<CanvasBackdrop>,
                )>>()
                .iter(app.world())
                .count(),
            0
        );

        // Next game session re-spawns presentation cleanly.
        app.update();
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<PresentationCamera>>()
                .iter(app.world())
                .count(),
            1
        );
    }

    #[test]
    fn display_reset_restores_window_cursor_and_clears_cached_preferences() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::window::WindowPlugin {
                primary_window: Some(Window {
                    title: "Game Title".to_string(),
                    window_level: bevy::window::WindowLevel::AlwaysOnTop,
                    ime_enabled: true,
                    ..default()
                }),
                ..default()
            },
        ))
        .init_resource::<display::DisplayHostState>()
        .insert_resource(hiraku_engine::UserSettings {
            fullscreen: true,
            window_width: 1600,
            window_height: 900,
            ..default()
        })
        .add_systems(Update, display::apply_preferences);

        app.update();

        let primary = app
            .world_mut()
            .query_filtered::<Entity, With<bevy::window::PrimaryWindow>>()
            .single(app.world())
            .expect("primary window");
        if let Some(mut cursor) = app
            .world_mut()
            .get_mut::<bevy::window::CursorOptions>(primary)
        {
            cursor.visible = false;
        }

        display::reset_window_for_launcher(app.world_mut());

        let window = app.world().get::<Window>(primary).expect("primary window");
        assert_eq!(window.title, "Hiraku");
        assert_eq!(window.window_level, bevy::window::WindowLevel::Normal);
        assert!(!window.ime_enabled);
        if crate::platform::DISPLAY_PREFERENCES_AVAILABLE {
            assert_eq!(window.mode, bevy::window::WindowMode::Windowed);
        }
        if let Some(cursor) = app.world().get::<bevy::window::CursorOptions>(primary) {
            assert!(cursor.visible);
        }

        // Because DisplayHostState was cleared, re-running apply_preferences in a
        // second game session with the same fullscreen preference applies it again.
        app.update();
        if crate::platform::DISPLAY_PREFERENCES_AVAILABLE {
            let window = app.world().get::<Window>(primary).expect("primary window");
            assert_eq!(
                window.mode,
                bevy::window::WindowMode::BorderlessFullscreen(
                    bevy::window::MonitorSelection::Current
                )
            );
        }
    }

    #[test]
    fn presentation_sprite_uses_logical_custom_size_independent_of_render_scale() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<ColorMaterial>>()
            .insert_resource(HirakuCanvas::with_render_scale(
                Handle::default(),
                UVec2::new(1280, 720),
                2.0,
            ))
            .add_systems(Update, present_hiraku_canvas);

        app.update();

        let sprite = app
            .world_mut()
            .query_filtered::<&Sprite, With<CanvasPresentation>>()
            .single(app.world())
            .expect("canvas presentation sprite");
        assert_eq!(
            sprite.custom_size,
            Some(Vec2::new(1280.0, 720.0)),
            "presentation sprite must use logical_size even when physical render_size is 2560x1440"
        );

        let Projection::Orthographic(ortho) = app
            .world_mut()
            .query_filtered::<&Projection, With<PresentationCamera>>()
            .single(app.world())
            .expect("presentation camera")
        else {
            panic!("expected orthographic projection");
        };
        assert!(
            matches!(
                ortho.scaling_mode,
                ScalingMode::AutoMin { min_width, min_height }
                    if (min_width - 1280.0).abs() < 1e-6 && (min_height - 720.0).abs() < 1e-6
            ),
            "unexpected scaling_mode: {:?}",
            ortho.scaling_mode
        );

        // Switching to 4:3 (1280x960) at 0.5x (640x480) updates sprite custom_size & camera to logical 1280x960.
        *app.world_mut().resource_mut::<HirakuCanvas>() = HirakuCanvas::with_render_scale(
            Handle::default(),
            UVec2::new(1280, 960),
            0.5,
        );
        app.update();

        let sprite = app
            .world_mut()
            .query_filtered::<&Sprite, With<CanvasPresentation>>()
            .single(app.world())
            .expect("canvas presentation sprite");
        assert_eq!(sprite.custom_size, Some(Vec2::new(1280.0, 960.0)));
    }
}
